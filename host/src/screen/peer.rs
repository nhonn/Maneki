//! Who may be on the other end of `screen.sock`. The helper there sees the screen, types (the
//! logins `type_login` types included) and on macOS acts with Codync Screen's Screen Recording and
//! Accessibility grants, so the host talks only to the helper Codync ships: on macOS a peer whose
//! code signature is Codync's team's Codync Screen (read from the kernel's audit token, so a
//! reused pid can't pass), on Linux the `maneki-screen` this host started. The helpers check the
//! host the same way (`apps/screen-macos/PeerIdentity.swift`, `apps/screen-linux/src/peer.rs`).

use maneki_screen_protocol::Refusal;

/// The Apple team that signs every Codync build, development builds included (`DEVELOPMENT_TEAM`
/// in `apps/project.yml`).
#[cfg(target_os = "macos")]
const TEAM_ID: &str = "7FUM8A8H72";

/// The code requirement Codync Screen meets: Apple's chain, Codync's team, this environment's
/// bundle identifier (`CODYNC_SCREEN_BUNDLE_ID` in `apps/project.yml`).
#[cfg(target_os = "macos")]
fn screen_requirement(environment: crate::environment::Environment) -> String {
    let identifier = match environment {
        crate::environment::Environment::Main => "com.pokai.Codync.screen",
        crate::environment::Environment::Dev => "com.pokai.Codync.dev.screen",
    };
    format!(r#"anchor apple generic and certificate leaf[subject.OU] = "{TEAM_ID}" and identifier "{identifier}""#)
}

/// Whether the connected `stream` is Codync Screen.
#[cfg(target_os = "macos")]
pub(super) fn check_helper(stream: &tokio::net::UnixStream, _spawned: Option<u32>) -> Result<(), Refusal> {
    use std::os::fd::AsRawFd;
    signed_as(stream.as_raw_fd(), &screen_requirement(crate::environment::Environment::current()))
}

/// Whether the connected `stream` is the `maneki-screen` this host started (`spawned`), run by this user.
#[cfg(target_os = "linux")]
pub(super) fn check_helper(stream: &tokio::net::UnixStream, spawned: Option<u32>) -> Result<(), Refusal> {
    let cred = stream.peer_cred().map_err(|_| Refusal::Unidentified)?;
    let pid = cred.pid().and_then(|p| u32::try_from(p).ok()).ok_or(Refusal::Unidentified)?;
    // SAFETY: geteuid has no preconditions and can't fail.
    let me = unsafe { libc::geteuid() };
    if cred.uid() == me && spawned == Some(pid) { Ok(()) } else { Err(Refusal::NotOurs) }
}

/// Whether the process on the other end of `fd` meets the code `requirement`, identified by its
/// audit token (pid and pid version), not by a pid another process could take over.
#[cfg(target_os = "macos")]
fn signed_as(fd: std::os::fd::RawFd, requirement: &str) -> Result<(), Refusal> {
    use core_foundation::base::TCFType;
    use core_foundation::data::CFData;
    use security_framework::os::macos::code_signing::{Flags, GuestAttributes, SecCode, SecRequirement};

    let mut token = [0u8; 32];
    let mut len = libc::socklen_t::try_from(token.len()).expect("32 fits in socklen_t");
    // SAFETY: `token` is a writable buffer of `len` bytes, as LOCAL_PEERTOKEN's audit_token_t needs.
    let read = unsafe {
        libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &raw mut len)
    };
    if read != 0 || len as usize != token.len() {
        return Err(Refusal::Unidentified);
    }
    let token = CFData::from_buffer(&token);
    let mut attributes = GuestAttributes::new();
    attributes.set_audit_token(token.as_concrete_TypeRef());
    let code = SecCode::copy_guest_with_attribues(None, &attributes, Flags::NONE).map_err(|_| Refusal::Unidentified)?;
    let requirement: SecRequirement = requirement.parse().map_err(|_| Refusal::WrongSignature)?;
    code.check_validity(Flags::NONE, &requirement).map_err(|_| Refusal::WrongSignature)
}

/// A sandbox can put another helper on the socket: development builds started with `CODYNC_SCREEN_HELPER_UNVERIFIED=1` take any helper. Production never does.
pub(super) fn unverified_allowed() -> bool {
    crate::environment::Environment::current() == crate::environment::Environment::Dev
        && std::env::var_os("CODYNC_SCREEN_HELPER_UNVERIFIED").is_some_and(|v| v == "1")
}
