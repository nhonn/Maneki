//! A project's Claude Code hooks (`.claude/settings.json`) for a session that starts in another folder. Claude Code
//! runs a hook from the folder its session started in and names that folder in `CLAUDE_PROJECT_DIR`, whatever the
//! environment or the settings say, so a hook that runs the project's own script finds nothing there.
//! [`in_project`] gives the settings with each command run in the project instead, as in a session started there.

use serde_json::{Map, Value, json};
use std::path::Path;

/// What Claude Code replaces with the starting folder in a hook that runs without a shell.
const PLACEHOLDER: &str = "${CLAUDE_PROJECT_DIR}";

/// The shell a hook's command is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
    /// `sh`, or Git Bash on Windows.
    Sh,
    PowerShell,
}

/// `settings` (a Claude Code settings file) with every command hook run in `project`: `CLAUDE_PROJECT_DIR` is the
/// project, and a hook that starts in the session's starting folder starts in the project. None when no hook needs
/// it, or the file isn't one Claude Code reads. Hooks of other types (a prompt, a request) name no folder and stay.
///
/// On Windows a hook with `args` gets the project's path in them but keeps the starting folder: there is no shell to
/// change it.
pub fn in_project(settings: &str, project: &Path) -> Option<String> {
    let project = project.to_str()?;
    let mut settings: Value = serde_json::from_str(settings).ok()?;
    let mut found = false;
    for group in settings.get_mut("hooks")?.as_object_mut()?.values_mut().filter_map(Value::as_array_mut).flatten() {
        for hook in group.get_mut("hooks").and_then(Value::as_array_mut).into_iter().flatten() {
            found |= hook["type"] == "command" && run_in(hook, project).is_some();
        }
    }
    found.then(|| serde_json::to_string_pretty(&settings).ok())?
}

/// The `hooks` of `settings`, none when it has none. An error when it isn't a JSON object.
pub fn hooks(settings: &[u8]) -> serde_json::Result<Option<Value>> {
    Ok(serde_json::from_slice::<Map<String, Value>>(settings)?.remove("hooks"))
}

/// `settings` with `hooks` in place of its own (none: without them). None when it isn't a JSON object.
pub fn with_hooks(settings: &[u8], hooks: Option<Value>) -> Option<String> {
    let mut settings: Value = serde_json::from_slice(settings).ok()?;
    let map = settings.as_object_mut()?;
    match hooks {
        Some(hooks) => drop(map.insert("hooks".to_owned(), hooks)),
        None => drop(map.remove("hooks")),
    }
    serde_json::to_string_pretty(&settings).ok()
}

/// Rewrites one command hook to run in `project`. None for a hook without a command, left as it is.
fn run_in(hook: &mut Value, project: &str) -> Option<()> {
    let command = hook["command"].as_str()?.to_owned();
    if let Some(args) = hook["args"].as_array() {
        let filled = |text: &str| text.replace(PLACEHOLDER, project);
        let args: Vec<Value> =
            args.iter().map(|arg| arg.as_str().map_or_else(|| arg.clone(), |a| filled(a).into())).collect();
        let command = filled(&command);
        if cfg!(windows) {
            hook["command"] = command.into();
            hook["args"] = args.into();
        } else {
            let script = format!("{} exec \"$@\"", enter(Shell::Sh, project));
            let mut run = vec![json!("-c"), script.into(), json!("sh"), command.into()];
            run.extend(args);
            hook["command"] = json!("/bin/sh");
            hook["args"] = run.into();
        }
        return Some(());
    }
    let shell = match hook["shell"].as_str() {
        Some("powershell") => Shell::PowerShell,
        Some(_) => Shell::Sh,
        None => default_shell(),
    };
    if cfg!(windows) && hook["shell"].is_null() {
        // Said outright: the words before the command are this shell's.
        hook["shell"] = json!(if shell == Shell::Sh { "bash" } else { "powershell" });
    }
    hook["command"] = format!("{} {command}", enter(shell, project)).into();
    Some(())
}

/// What goes before a command so it runs in `project`. A session that moved to another folder keeps running its hooks
/// there, as Claude Code does; only the starting folder stands for the project.
fn enter(shell: Shell, project: &str) -> String {
    match shell {
        Shell::Sh => {
            // Git Bash reads `C:/code/app` as cmd's programs do.
            let project = if cfg!(windows) { project.replace('\\', "/") } else { project.to_owned() };
            let project = format!("'{}'", project.replace('\'', "'\\''"));
            format!(
                "if [ . -ef \"$CLAUDE_PROJECT_DIR\" ]; then cd {project} || exit 1; fi; export CLAUDE_PROJECT_DIR={project};"
            )
        }
        Shell::PowerShell => {
            let project = format!("'{}'", project.replace('\'', "''"));
            format!(
                "if ((Get-Location).Path -eq (Resolve-Path -LiteralPath $env:CLAUDE_PROJECT_DIR).Path) {{ Set-Location -LiteralPath {project} }}; $env:CLAUDE_PROJECT_DIR = {project};"
            )
        }
    }
}

/// The shell Claude Code runs a hook in that names none: `sh`; on Windows Git Bash, or PowerShell without it.
fn default_shell() -> Shell {
    if cfg!(windows) && !has_git_bash() { Shell::PowerShell } else { Shell::Sh }
}

/// Whether Claude Code finds Git Bash: at `CLAUDE_CODE_GIT_BASH_PATH`, beside the `git` on the search path, or where
/// Git for Windows installs itself.
fn has_git_bash() -> bool {
    let set = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(std::path::PathBuf::from);
    let beside = crate::backends::which("git")
        .and_then(|git| git.parent().and_then(Path::parent).map(|root| root.join("bin").join("bash.exe")));
    let installed = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| Path::new(&dir).join("Git").join("bin").join("bash.exe"));
    set.into_iter().chain(beside).chain(installed).any(|bash| bash.is_file())
}
