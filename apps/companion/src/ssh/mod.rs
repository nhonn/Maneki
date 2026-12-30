//! Computers over SSH: profiles, host key checks and one OpenSSH tunnel per connected computer. ssh is the system's
//! own, always started with an argument list, never through a shell here.

pub mod attach;
mod command;
mod parse;
pub mod profile;
pub mod tools;

pub use command::{INSTALL_LIMIT, install_output};
pub use parse::Info;
