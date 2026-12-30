//! Which app a process is. The X server names the process that made the window in front, the accessibility bus the
//! process behind each app's connection.

/// A process, and the running Flatpak app it's in.
pub(super) struct Process {
    pub pid: u32,
    pub flatpak: Option<String>,
}

impl Process {
    /// `None` for 0, what the kernel says of a process it can't tell. Reads a file of the process's own root.
    pub(super) fn of(pid: u32) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let info = std::fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info")).ok();
        Some(Self { pid, flatpak: info.as_deref().and_then(instance) })
    }

    /// Whether both are the same running app. Flatpak puts a proxy between its apps and the accessibility bus, which
    /// then knows the proxy's process instead; both are in the app's sandbox.
    pub(super) fn same_app(&self, other: &Self) -> bool {
        self.pid == other.pid || (self.flatpak.is_some() && self.flatpak == other.flatpak)
    }
}

/// The running app a sandbox belongs to, as its `.flatpak-info` says.
fn instance(info: &str) -> Option<String> {
    info.lines().find_map(|line| line.strip_prefix("instance-id=")).map(str::to_owned)
}
