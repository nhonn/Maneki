//! The host's look at Linear, about once a minute and soon after a thread's turn: first the threads' issues, then what
//! routines wait for.

use super::{account, api, events, sync_since};
use crate::analytics::errors::host_error;
use crate::hub::Hub;
use crate::market::vault;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const EVERY: Duration = Duration::from_mins(1);
/// The least time between two looks: a burst of turns is one look.
const LEAST: Duration = Duration::from_secs(5);

pub async fn run(hub: Arc<Hub>) {
    loop {
        let _ = tokio::time::timeout(EVERY, hub.linear.wake.notified()).await;
        tokio::time::sleep(LEAST).await;
        if hub.routines.stopping() {
            return;
        }
        if account(&hub.store).is_none() || !open(&hub).await {
            continue;
        }
        for (what, looked) in
            [("threads' issues", crate::chat::work::issue::look(&hub).await), ("events", events::look(&hub).await)]
        {
            // What Linear refused is in `linearStatus`, and was reported as it began.
            let Err(error) = looked else { continue };
            if error.is::<api::Failed>() {
                tracing::debug!(what, error = format!("{error:#}"), "couldn't read Linear");
            } else {
                host_error!(&hub, "a look at Linear failed", error: &error, what);
            }
        }
    }
}

/// Whether the key can be read. A closed vault is asked to open once, and only for what the user turned on (a routine
/// that waits for Linear, issues that follow their threads): nothing else brings up a keychain prompt unasked.
async fn open(hub: &Arc<Hub>) -> bool {
    if vault::is_open(&hub.store) {
        return true;
    }
    let wanted = sync_since(&hub.store).is_some() || hub.routines.wait_for("linear");
    wanted && !hub.linear.asked_vault.swap(true, Ordering::Relaxed) && vault::unlock(hub.clone()).await.is_ok()
}
