//! Running a tool to its end: its output drained, a hung one killed, a cancelled one stopped at once.

use std::io::{Read, Write as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);

/// Set once whoever started some work no longer wants it.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Sleeps `time`, or until cancelled.
    pub fn sleep(&self, time: Duration) {
        let until = Instant::now() + time;
        while !self.is_cancelled() && Instant::now() < until {
            sleep(POLL.min(until.saturating_duration_since(Instant::now())));
        }
    }
}

/// What a tool printed; `status` is `None` when it couldn't start, hung or was cancelled.
pub struct Output {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn succeeded(&self) -> bool {
        self.status == Some(0)
    }

    /// The last thing it said, for showing next to an error.
    pub fn last_line(&self) -> String {
        last_line(&self.stderr)
    }
}

pub fn last_line(text: &str) -> String {
    text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned()
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<String> {
    spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe
            && let Err(error) = pipe.read_to_end(&mut bytes)
        {
            eprintln!("could not read a tool's output: {error}");
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs `program` with an argument list (never a shell string) for at most `timeout`.
pub fn run(program: &Path, args: &[String], input: Option<&str>, timeout: Duration, cancel: &Cancel) -> Output {
    let child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => return Output { status: None, stdout: String::new(), stderr: error.to_string() },
    };
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take())
        && let Err(error) = stdin.write_all(input.as_bytes())
    {
        // It may exit before reading everything; its status says how it went.
        eprintln!("a tool stopped reading its input: {error}");
    }
    let status = wait(&mut child, timeout, cancel);
    if status.is_none() {
        // A grandchild can hold the pipes open past the kill, so what it printed isn't waited for.
        return Output { status: None, stdout: String::new(), stderr: String::new() };
    }
    Output { status, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() }
}

fn wait(child: &mut Child, timeout: Duration, cancel: &Cancel) -> Option<i32> {
    let until = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            // Ended by a signal: no code of its own.
            Ok(Some(status)) => return Some(status.code().unwrap_or(1)),
            Ok(None) if Instant::now() < until && !cancel.is_cancelled() => sleep(POLL),
            Ok(None) | Err(_) => {
                stop(child);
                return None;
            }
        }
    }
}

/// Kills a child and collects it.
pub fn stop(child: &mut Child) {
    if let Err(error) = child.kill().and_then(|()| child.wait().map(drop)) {
        eprintln!("could not stop a tool: {error}");
    }
}
