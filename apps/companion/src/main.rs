//! Codync's companion to the web app: the parts a browser can't do. It installs, starts and updates the Codync host
//! here and on computers reached over SSH, opens them in the browser, and is where a new browser is approved. It
//! never serves a page nor hands a host's token to one: browsers come in over the encrypted relay like any device.

mod computers;
mod environment;
mod events;
mod host;
mod local;
mod process;
mod ssh;
mod theme;
mod window;

#[cfg(not(unix))]
compile_error!("the companion runs on macOS and Linux; on Windows use the Codync desktop app");

use anyhow::{Context as _, Result, anyhow, bail};
use eframe::egui;
use std::fs::{File, TryLockError};

/// Held for as long as the app runs: a second copy would end this one's tunnels as leftovers.
fn only_copy() -> Result<File> {
    let dir = environment::data_dir();
    ssh::profile::private_dir(&dir)?;
    let file = File::create(dir.join("companion.lock")).context("open the lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("{} is already open.", environment::NAME),
        Err(TryLockError::Error(error)) => Err(error).context("lock the lock file"),
    }
}

fn main() -> Result<()> {
    let _lock = only_copy()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(environment::APP_ID)
            .with_inner_size([620.0, 680.0])
            .with_min_inner_size([420.0, 360.0]),
        ..Default::default()
    };
    let start = |cc: &eframe::CreationContext| {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let computers = computers::Computers::start(move || ctx.request_repaint())?;
        Ok(Box::new(window::Window::new(computers)) as Box<dyn eframe::App>)
    };
    eframe::run_native(environment::NAME, options, Box::new(start)).map_err(|e| anyhow!("{e}"))
}
