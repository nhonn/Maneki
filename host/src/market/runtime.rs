//! Whether a local connector's command can run on this computer: a registry package needs its runtime (`docker`,
//! `npx`, `uvx`, `dnx`), a custom connector its own program. Install options say what's missing, sessions leave such
//! a connector out, and both use the search `codync-host mcp local` starts it with.

use serde::Serialize;

/// The command named `command` isn't on this computer: neither found on the search path, nor (an absolute path) a
/// file there. A relative path is judged where it runs, the bot's folder, so it's left to `codync-host mcp local`.
pub fn missing(command: &str) -> bool {
    if command.contains('/') || (cfg!(windows) && command.contains('\\')) {
        let path = std::path::Path::new(command);
        return path.is_absolute() && !path.is_file();
    }
    !codync_agent::shell::program(command).is_absolute()
}

/// The runtime a connector's command is: the registry runtimes, anything else `custom` (in analytics: a custom
/// command could name a private path). Its lowercase name is the command for the registry ones.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Docker,
    Npx,
    Uvx,
    Dnx,
    Custom,
}

impl Runtime {
    const REGISTRY: [Self; 4] = [Self::Docker, Self::Npx, Self::Uvx, Self::Dnx];

    /// The registry runtime that runs a package of `registry_type` (the MCP Registry's `registryType`).
    pub fn for_package(registry_type: &str) -> Option<Self> {
        match registry_type {
            "npm" => Some(Self::Npx),
            "pypi" => Some(Self::Uvx),
            "oci" => Some(Self::Docker),
            "nuget" => Some(Self::Dnx),
            _ => None,
        }
    }

    /// The command that starts it (`custom` has none of its own).
    pub const fn command(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Npx => "npx",
            Self::Uvx => "uvx",
            Self::Dnx => "dnx",
            Self::Custom => "",
        }
    }

    pub fn of(command: &str) -> Self {
        Self::REGISTRY.into_iter().find(|r| r.command() == command).unwrap_or(Self::Custom)
    }
}
