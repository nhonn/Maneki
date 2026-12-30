//! What this computer can do, and why not: `capabilities` in the screen state, one entry for bots using the computer
//! and one for people viewing it. Reasons are an enum, so each client words them in its own language. `computerUse`
//! beside it stays the live answer a bot's call gets.

use super::Screen;
use super::computer::{self, Backend};
use crate::LockExt;
use crate::hub::Hub;
use codync_screen_protocol::{PROTOCOL, PortalGrant, Status};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{Receiver, error::RecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    ComputerUse,
    RemoteScreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Full,
    Partial,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "a helper's problems are Linux's"))]
pub enum Reason {
    /// Nothing is drawn here: no desktop session.
    NoDisplay,
    /// The system's permissions, or the desktop's sharing dialog, aren't granted yet.
    NeedsSetup,
    /// A Wayland desktop without the portals.
    NoPortal,
    /// The desktop keeps no approval: someone there approves again after each restart.
    AsksAfterRestart,
    /// No accessibility service: saved logins can't be typed.
    NoAccessibility,
    /// cua-driver isn't installed beside the host.
    DriverMissing,
    RemoteScreenOff,
    HelperNotRunning,
    /// The helper speaks another version's protocol.
    HelperOutdated,
    HelperMissing,
    /// A `GStreamer` library or plugin is missing (`detail`).
    GstreamerMissing,
    /// This system's C library is older than the helper needs (`detail`).
    SystemTooOld,
    NotOnWindows,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Capability {
    pub feature: Feature,
    pub level: Level,
    /// What bots act through.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// The package or version `reason` is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Why the helper can't run on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Problem {
    pub(super) reason: Reason,
    pub(super) detail: Option<String>,
}

impl From<Reason> for Problem {
    fn from(reason: Reason) -> Self {
        Self { reason, detail: None }
    }
}

/// What works, with a gap or without, or why nothing does.
type Answer = Result<Option<Reason>, Problem>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Mac,
    Windows,
    Linux,
}

#[cfg(target_os = "macos")]
const OS: Os = Os::Mac;
#[cfg(windows)]
const OS: Os = Os::Windows;
#[cfg(target_os = "linux")]
const OS: Os = Os::Linux;

enum Helper {
    Broken(Problem),
    Stopped,
    Connected(Status),
}

/// What the answers follow from.
struct Facts {
    os: Os,
    display: bool,
    /// Remote screen's switch.
    enabled: bool,
    /// Linux: the host keeps the helper running, for viewers or bots.
    wanted: bool,
    /// Bots act through the driver (else the helper's portal input).
    driver: bool,
    driver_installed: bool,
    accessibility: bool,
    helper: Helper,
    /// What a picture still needs where the helper runs: it starts without its streaming plugins.
    viewing: Option<Problem>,
}

impl Facts {
    /// What the helper lets anyone do now.
    fn helper(&self) -> Result<&Status, Problem> {
        match &self.helper {
            Helper::Broken(problem) => Err(problem.clone()),
            Helper::Stopped => Err(Reason::HelperNotRunning.into()),
            Helper::Connected(status) if status.protocol != PROTOCOL => Err(Reason::HelperOutdated.into()),
            Helper::Connected(status) if status.portal == Some(PortalGrant::Missing) => Err(Reason::NoPortal.into()),
            Helper::Connected(status) if status.portal == Some(PortalGrant::Reopening) => {
                Err(Reason::HelperNotRunning.into())
            }
            Helper::Connected(status) if !status.capture => Err(Reason::NeedsSetup.into()),
            Helper::Connected(status) => Ok(status),
        }
    }

    fn computer_use(&self) -> Answer {
        if !self.display {
            return Err(Reason::NoDisplay.into());
        }
        let typing = (!self.accessibility).then_some(Reason::NoAccessibility);
        if self.os != Os::Mac && self.driver {
            return match self.os {
                _ if !self.driver_installed => Err(Reason::DriverMissing.into()),
                Os::Windows => Ok(None),
                _ => Ok(typing),
            };
        }
        if self.os == Os::Mac && !self.enabled {
            return Err(Reason::RemoteScreenOff.into());
        }
        // No bot may use the computer, so nothing runs to ask: turning one on finds out.
        if self.os == Os::Linux && !self.wanted && matches!(self.helper, Helper::Stopped) {
            return Ok(None);
        }
        let status = self.helper()?;
        if !status.input {
            return Err(Reason::NeedsSetup.into());
        }
        Ok((status.portal == Some(PortalGrant::Forgotten)).then_some(Reason::AsksAfterRestart).or(typing))
    }

    fn remote_screen(&self) -> Answer {
        if self.os == Os::Windows {
            return Err(Reason::NotOnWindows.into());
        }
        if !self.display {
            return Err(Reason::NoDisplay.into());
        }
        // Switched off, nothing runs to ask: only what is known to be broken counts.
        if !self.enabled && matches!(self.helper, Helper::Stopped) {
            return Ok(None);
        }
        let status = self.helper()?;
        if let Some(problem) = &self.viewing {
            return Err(problem.clone());
        }
        // Without input people can look and not control.
        Ok((!status.input).then_some(Reason::NeedsSetup))
    }

    fn capabilities(&self) -> [Capability; 2] {
        let backend = if self.driver { "driver" } else { "portal" };
        [
            capability(Feature::ComputerUse, Some(backend), self.computer_use()),
            capability(Feature::RemoteScreen, None, self.remote_screen()),
        ]
    }
}

fn capability(feature: Feature, backend: Option<&'static str>, answer: Answer) -> Capability {
    let (level, reason, detail) = match answer {
        Ok(None) => (Level::Full, None, None),
        Ok(gap) => (Level::Partial, gap, None),
        Err(problem) => (Level::Unsupported, Some(problem.reason), problem.detail),
    };
    Capability { feature, level, backend, reason, detail }
}

impl Screen {
    /// What this computer can do now: bots using it, people viewing it.
    pub fn capabilities(&self) -> [Capability; 2] {
        let status = self.status.locked().clone();
        // Connected with nothing said yet: as good as not running.
        let connected = self.link.locked().is_some() && status.protocol != 0;
        #[cfg(target_os = "linux")]
        let (problem, accessibility) = {
            let health = self.health.locked();
            (health.problem.clone(), health.accessibility)
        };
        #[cfg(not(target_os = "linux"))]
        let (problem, accessibility) = (None, true);
        let (helper, viewing) = match problem {
            _ if connected => (Helper::Connected(status), problem),
            Some(problem) => (Helper::Broken(problem), None),
            None => (Helper::Stopped, None),
        };
        Facts {
            os: OS,
            display: cfg!(windows) || super::helper::graphical_session(),
            enabled: self.enabled(),
            #[cfg(target_os = "linux")]
            wanted: self.wanted.load(std::sync::atomic::Ordering::Relaxed),
            #[cfg(not(target_os = "linux"))]
            wanted: true,
            driver: matches!(computer::backend(), Backend::Driver),
            // macOS: the driver is Codync Screen's.
            #[cfg(target_os = "macos")]
            driver_installed: true,
            #[cfg(not(target_os = "macos"))]
            driver_installed: codync_computer::cua::executable().is_some(),
            accessibility,
            helper,
            viewing,
        }
        .capabilities()
    }
}

/// How long a capability has to stay the same to be reported: a helper connecting passes through several.
const SETTLED: Duration = Duration::from_secs(30);

/// Reports each capability once it settled at something else (`computer_capability`).
pub async fn watch(hub: Arc<Hub>) {
    let mut events = hub.screen.events.subscribe();
    let current = || hub.screen.capabilities();
    let mut reported: Option<[Capability; 2]> = None;
    while let Some(now) = settled(&mut events, SETTLED, current).await {
        for (i, capability) in now.iter().enumerate() {
            if reported.as_ref().is_none_or(|before| before[i] != *capability) {
                crate::analytics::computer_capability(&hub, capability);
            }
        }
        if !changed(&mut events, current, &now).await {
            return;
        }
        reported = Some(now);
    }
}

/// The capabilities once they stayed the same for `settled`; none when the host stops.
async fn settled<T: PartialEq>(events: &mut Receiver<Value>, settled: Duration, current: impl Fn() -> T) -> Option<T> {
    loop {
        let now = current();
        match tokio::time::timeout(settled, changed(events, &current, &now)).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(_) => return Some(now),
        }
    }
}

/// Waits until a change of the screen's state makes them something else than `now`; false when the host stops.
async fn changed<T: PartialEq>(events: &mut Receiver<Value>, current: impl Fn() -> T, now: &T) -> bool {
    loop {
        match events.recv().await {
            Ok(event) if event["type"] != "screen" => {}
            Ok(_) | Err(RecvError::Lagged(_)) => {
                if current() != *now {
                    return true;
                }
            }
            Err(RecvError::Closed) => return false,
        }
    }
}
