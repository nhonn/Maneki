//! Terminals: installing an agent's CLI or signing in to it runs in a real PTY on
//! this computer, streamed to the clients that attach to it; the host picks the
//! command (from `backends::HARNESSES`) and clients only type. An install keeps
//! running when its client leaves ([`setups`]). A bot's own terminal is the user's
//! login shell in the bot's folder.

pub mod setups;

use crate::LockExt;
use crate::api::devices::Caller;
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use maneki_agent::backends;
use portable_pty::{Child, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use setups::Finished;
use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

/// Output kept for a client that (re)attaches mid-run.
const SCROLLBACK: usize = 256 * 1024;
/// A finished terminal stays readable this long.
const LINGER: Duration = Duration::from_mins(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    Install,
    /// Codync's Node.js, for agents that run on it (one terminal for every agent).
    Node,
    Login,
    /// A bot's own shell, in its folder (`shell`); never asked for by name.
    #[serde(skip)]
    Shell,
}

/// How a sign-in is finished.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LoginMode {
    /// From any device, with a code where the agent has one.
    #[default]
    Device,
    /// In this computer's browser. Only a client drawn on this computer's own screen asks for it: an app on an SSH
    /// tunnel also calls as `Caller::Local`, so the host can't tell.
    Browser,
}

impl LoginMode {
    /// What `agentSetup`'s `body` asks for: a phone can't finish in this computer's browser, and a client that
    /// doesn't say gets the sign-in any device can finish.
    pub fn asked(caller: &Caller, body: &Value) -> Self {
        match caller {
            Caller::Local if body["loginMode"] == "browser" => Self::Browser,
            _ => Self::Device,
        }
    }

    pub async fn command(self, backend: &str) -> Result<String> {
        match self {
            Self::Device => backends::login_command(backend).await,
            Self::Browser => backends::browser_login_command(backend).await,
        }
    }
}

enum Input {
    Data(Vec<u8>),
    Resize(u16, u16),
    Kill,
}

struct Output {
    scrollback: Vec<u8>,
    exit: Option<i32>,
    printed_at: Instant,
    /// It stopped at a question ([`setups::waits_for_input`]) and nothing came since.
    waiting: bool,
}

/// What a terminal is for: an agent (a bot, for its shell), the step, the account login profile a sign-in is for, how
/// it's finished (a phone can't take over a browser sign-in), and the app's tab a shell is drawn in.
#[derive(PartialEq, Eq)]
struct Key {
    agent: String,
    step: Step,
    profile: Option<String>,
    mode: LoginMode,
    tab: Option<String>,
}

pub struct Term {
    key: Key,
    started: Instant,
    /// The command it runs, as shown to the user.
    banner: Option<String>,
    input: mpsc::UnboundedSender<Input>,
    output: Mutex<Output>,
    /// `{"type":"output","data":<base64>}` and `{"type":"exit","code":n}`.
    events: broadcast::Sender<Value>,
}

impl Term {
    /// The scrollback so far plus a live feed, taken atomically so nothing is lost or doubled.
    pub fn attach(&self) -> (Vec<Value>, broadcast::Receiver<Value>) {
        let out = self.output.locked();
        let rx = self.events.subscribe();
        let mut head = vec![];
        if !out.scrollback.is_empty() {
            head.push(json!({"type": "output", "data": B64.encode(&out.scrollback)}));
        }
        if let Some(code) = out.exit {
            head.push(json!({"type": "exit", "code": code}));
        }
        (head, rx)
    }

    /// Adds `bytes` to the output; answers whether that ended a wait for input.
    fn push(&self, bytes: &[u8]) -> bool {
        let mut out = self.output.locked();
        out.printed_at = Instant::now();
        let answered = std::mem::take(&mut out.waiting);
        out.scrollback.extend_from_slice(bytes);
        if out.scrollback.len() > SCROLLBACK {
            let cut = out.scrollback.len() - SCROLLBACK;
            out.scrollback.drain(..cut);
        }
        let _ = self.events.send(json!({"type": "output", "data": B64.encode(bytes)}));
        answered
    }

    /// Notes that the output has stopped at a question; answers whether that is new.
    fn check_waiting(&self, now: Instant) -> bool {
        let mut out = self.output.locked();
        if out.exit.is_some() || out.waiting || !setups::waits_for_input(&out.scrollback, out.printed_at, now) {
            return false;
        }
        out.waiting = true;
        true
    }

    fn finish(&self, code: i32) {
        self.output.locked().exit = Some(code);
        let _ = self.events.send(json!({"type": "exit", "code": code}));
    }
}

pub struct Terms {
    open: Mutex<HashMap<String, Arc<Term>>>,
    /// The hub's event stream, for `agentSetups`.
    events: broadcast::Sender<Value>,
    /// Each install as it ends.
    finished: broadcast::Sender<Finished>,
}

impl Default for Terms {
    fn default() -> Self {
        Self::new(broadcast::channel(16).0)
    }
}

impl Terms {
    pub fn new(events: broadcast::Sender<Value>) -> Self {
        Self { open: Mutex::default(), events, finished: broadcast::channel(16).0 }
    }

    fn locked_open(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Term>>> {
        self.open.locked()
    }

    /// A setup still running: a bot's shell stays open as long as its tab does, and holds nothing up.
    pub fn busy(&self) -> bool {
        self.locked_open().values().any(|term| term.key.step != Step::Shell && term.output.locked().exit.is_none())
    }

    pub fn get(&self, id: &str) -> Option<Arc<Term>> {
        self.locked_open().get(id).cloned()
    }

    /// Whether a sign-in to login profile `id` is open.
    pub fn signing_in(&self, id: &str) -> bool {
        let open = |term: &Arc<Term>| term.key.profile.as_deref() == Some(id) && term.output.locked().exit.is_none();
        self.locked_open().values().any(open)
    }

    /// Runs `command`, which signs `backend`'s account login profile `id` in, or returns the one already running.
    pub fn sign_in_account(
        self: &Arc<Self>,
        backend: &str,
        id: &str,
        mode: LoginMode,
        command: &str,
        (cols, rows): (u16, u16),
    ) -> Result<String> {
        self.spawn(
            Key { agent: backend.to_owned(), step: Step::Login, profile: Some(id.to_owned()), mode, tab: None },
            command_line(command),
            Some(command),
            home(),
            cols,
            rows,
        )
    }

    /// The user's login shell in bot `bot`'s folder `cwd` for the app's tab `tab` (a bot can have several), or the one
    /// already open for it.
    pub fn shell(self: &Arc<Self>, bot: &str, tab: Option<&str>, cwd: &Path, cols: u16, rows: u16) -> Result<String> {
        if !cwd.is_dir() {
            bail!("{} is not a folder on this computer", cwd.display());
        }
        self.spawn(
            Key {
                agent: bot.to_owned(),
                step: Step::Shell,
                profile: None,
                mode: LoginMode::default(),
                tab: tab.map(str::to_owned),
            },
            login_shell(),
            None,
            cwd.to_owned(),
            cols,
            rows,
        )
    }

    /// Starts `step` for `backend` (a sign-in `method` the agent advertised, or
    /// Codync's own command for it, finished as `mode` says), or returns the one already running.
    pub async fn start(
        self: &Arc<Self>,
        backend: &str,
        step: Step,
        method: Option<&str>,
        mode: LoginMode,
        (cols, rows): (u16, u16),
    ) -> Result<String> {
        let h = backends::harness(backend);
        let name = h.map_or(backend, |h| h.name);
        let command = match step {
            Step::Node => {
                format!("{} node", maneki_agent::shell::quote(&crate::service::current_exe()?.to_string_lossy()))
            }
            Step::Install if maneki_agent::real_agents::refused() => {
                return Err(maneki_agent::real_agents::refuse(backend, "install").await);
            }
            Step::Install => {
                let h = h.ok_or_else(|| anyhow!("Codync downloads {name} by itself"))?;
                h.install.and_then(backends::Install::command).ok_or_else(|| anyhow!("{}", h.setup))?
            }
            // Some CLIs (codex) delete the current credentials the moment a new sign-in starts.
            Step::Login if backends::signed_in(backend) == Some(true) => bail!("{name} is already signed in."),
            Step::Login => match method {
                Some(m) => crate::agent::auth::terminal_command(backend, m)
                    .ok_or_else(|| anyhow!("That sign-in option is gone. Check {name} again."))?,
                None => mode.command(backend).await?,
            },
            Step::Shell => bail!("a shell opens from its bot"),
        };
        let key = Key { agent: backend.to_owned(), step, profile: None, mode, tab: None };
        self.spawn(key, command_line(&command), Some(&command), home(), cols, rows)
    }

    /// Runs `builder` in `cwd` on a new PTY, its `banner` (the command) shown first, or returns the open terminal for
    /// `key`.
    fn spawn(
        self: &Arc<Self>,
        key: Key,
        mut builder: CommandBuilder,
        banner: Option<&str>,
        cwd: PathBuf,
        cols: u16,
        rows: u16,
    ) -> Result<String> {
        let mut map = self.locked_open();
        // One at a time: a second ask, from this client or another, gets the one already running.
        if let Some((id, _)) = map.iter().find(|(_, t)| t.key == key && t.output.locked().exit.is_none()) {
            return Ok(id.clone());
        }
        // Trying again takes the place of the run that ended.
        map.retain(|_, t| t.key != key);
        let PtyPair { master, slave } = native_pty_system().openpty(size(cols, rows))?;
        builder.env("TERM", "xterm-256color");
        builder.env("COLORTERM", "truecolor");
        builder.cwd(cwd);
        let child = slave.spawn_command(builder)?;
        // Only the child may hold the terminal side, or the output never ends.
        drop(slave);
        let (tx, rx) = mpsc::unbounded_channel();
        let term = Arc::new(Term {
            key,
            started: Instant::now(),
            banner: banner.map(str::to_owned),
            input: tx,
            output: Mutex::new(Output { scrollback: vec![], exit: None, printed_at: Instant::now(), waiting: false }),
            events: broadcast::channel(256).0,
        });
        if let Some(command) = banner {
            term.push(format!("\x1b[2m$ {command}\x1b[0m\r\n").as_bytes());
        }
        let id = uuid::Uuid::new_v4().to_string();
        map.insert(id.clone(), term.clone());
        tracing::info!(backend = term.key.agent, step = ?term.key.step, term = %id, "setup terminal started");
        let setup = term.is_setup();
        tokio::spawn(run(self.clone(), id.clone(), term, master, child, rx));
        drop(map);
        if setup {
            self.emit_setups();
        }
        Ok(id)
    }

    pub fn write(&self, id: &str, data: &str) -> Result<()> {
        let bytes = B64.decode(data)?;
        self.send(id, Input::Data(bytes))
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        self.send(id, Input::Resize(cols, rows))
    }

    /// Ends terminal `id`: an install only when the user stops it, never because a client left.
    pub fn close(&self, id: &str) {
        let removed = self.locked_open().remove(id);
        if let Some(t) = removed {
            let _ = t.input.send(Input::Kill);
            if t.is_setup() {
                self.emit_setups();
            }
        }
    }

    /// Ends the shells drawn in the app's tab `tab`, one for each bot it was shown for.
    pub fn close_shells(&self, tab: &str) {
        self.locked_open().retain(|_, t| {
            let shell = t.key.step == Step::Shell && t.key.tab.as_deref() == Some(tab);
            if shell {
                let _ = t.input.send(Input::Kill);
            }
            !shell
        });
    }

    fn send(&self, id: &str, input: Input) -> Result<()> {
        let t = self.get(id).ok_or_else(|| anyhow!("that terminal is gone"))?;
        // Input after exit has nowhere to go; not an error for the typist.
        let _ = t.input.send(input);
        Ok(())
    }
}

/// Windows' pseudo console asks where the cursor is (`ESC[6n`) before the program starts,
/// and waits for the answer. The host answers it (the line under the `$ command` header) and
/// keeps the question from clients, which would answer it a second time into the program.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[2;1R";

/// `chunk` without its cursor query, if it has one.
fn without_cursor_query(chunk: &[u8]) -> Option<Vec<u8>> {
    let at = chunk.windows(CURSOR_QUERY.len()).position(|w| w == CURSOR_QUERY)?;
    Some([&chunk[..at], &chunk[at + CURSOR_QUERY.len()..]].concat())
}

/// `command` as the platform's shell runs one line.
fn command_line(command: &str) -> CommandBuilder {
    let shell = maneki_agent::shell::line(command);
    let mut builder = CommandBuilder::new(shell.program);
    builder.args(&shell.args);
    for (k, v) in &shell.env {
        if v.is_empty() { builder.env_remove(k) } else { builder.env(k, v) }
    }
    builder
}

/// The user's own interactive shell: `$SHELL` as a login shell on Unix, PowerShell on Windows.
fn login_shell() -> CommandBuilder {
    if cfg!(windows) {
        let mut builder = CommandBuilder::new("powershell.exe");
        builder.arg("-NoLogo");
        return builder;
    }
    let fallback = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" };
    let mut builder =
        CommandBuilder::new(std::env::var("SHELL").ok().filter(|s| !s.is_empty()).as_deref().unwrap_or(fallback));
    builder.arg("-l");
    builder
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| "/".into())
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { rows: rows.max(4), cols: cols.max(20), pixel_width: 0, pixel_height: 0 }
}

async fn run(
    terms: Arc<Terms>,
    id: String,
    term: Arc<Term>,
    master: Box<dyn MasterPty + Send>,
    mut child: Box<dyn Child + Send + Sync>,
    mut rx: mpsc::UnboundedReceiver<Input>,
) {
    let mut killer = child.clone_killer();
    let streams = master.try_clone_reader().and_then(|reader| Ok((reader, master.take_writer()?)));
    let (mut reader, mut writer) = match streams {
        Ok(streams) => streams,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "setup terminal has no streams");
            let _ = killer.kill();
            term.finish(-1);
            return;
        }
    };
    let mut pump = {
        let term = term.clone();
        let terms = terms.clone();
        tokio::task::spawn_blocking(move || {
            let mut buf = vec![0u8; 16 * 1024];
            let mut answered = !cfg!(windows);
            // EOF or an error once the child and its children are gone.
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let answered_wait = match without_cursor_query(&buf[..n]).filter(|_| !answered) {
                    Some(rest) => {
                        answered = true;
                        let _ = term.input.send(Input::Data(CURSOR_REPLY.to_vec()));
                        term.push(&rest)
                    }
                    None => term.push(&buf[..n]),
                };
                if answered_wait && term.is_setup() {
                    terms.emit_setups();
                }
            }
        })
    };
    let mut wait = tokio::task::spawn_blocking(move || child.wait());
    // An install that stopped at a question is told to the apps, so someone comes to answer it.
    let mut look = tokio::time::interval(Duration::from_secs(1));
    let status = loop {
        tokio::select! {
            status = &mut wait => break status,
            _ = look.tick(), if term.is_setup() => {
                if term.check_waiting(Instant::now()) {
                    tracing::info!(term = %id, "setup terminal waits for input");
                    terms.emit_setups();
                }
            }
            input = rx.recv() => match input {
                // Keystrokes are small; a PTY takes them without blocking.
                Some(Input::Data(bytes)) => {
                    if let Err(error) = writer.write_all(&bytes) {
                        tracing::info!(error = format!("{error:#}"), "setup terminal write failed");
                    }
                }
                Some(Input::Resize(cols, rows)) => {
                    let _ = master.resize(size(cols, rows));
                }
                Some(Input::Kill) | None => {
                    let _ = killer.kill();
                }
            },
        }
    };
    // Let the last output drain; a background grandchild can hold the PTY open forever, and
    // Windows' pseudo console keeps it open until the master side closes.
    let _ = tokio::time::timeout(Duration::from_secs(1), &mut pump).await;
    drop((writer, master));
    let code = match status {
        Ok(Ok(status)) => i32::try_from(status.exit_code()).unwrap_or(-1),
        _ => -1,
    };
    tracing::info!(term = %id, code, "setup terminal finished");
    // A finished sign-in is believed again, over the prompt that login (the login profile's, or the agent's own)
    // refused before.
    if term.key.step == Step::Login && code == 0 {
        backends::clear_prompt_refused(term.key.profile.as_deref().unwrap_or(&term.key.agent));
    }
    // `close` took it off the list: the user stopped it.
    let stopped = terms.get(&id).is_none();
    term.finish(code);
    if term.key.step != Step::Shell {
        terms.setup_ended(&term, code, stopped);
    }
    tokio::time::sleep(LINGER).await;
    // Unless a new run of the same step took its place already.
    let ended = terms.locked_open().remove(&id).is_some();
    if ended && term.is_setup() {
        terms.emit_setups();
    }
}
