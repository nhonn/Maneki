//! The host's port answers from the moment it is bound. Until the API is ready (store, bots, network), `/health` gets
//! `503` and `{"starting": true}`, so a client tells a host that is still starting from one that doesn't answer (#813: a
//! computer with many bots took longer than the desktop app waited). Every other request waits for the API, so a call
//! made across a restart is answered late, never refused. That can't be left to the callers: an agent an update left
//! running still calls through the earlier version's `maneki-host mcp`.
//!
//! Bringing a large database up to date can outlast the 30 s in which an updater of 2.64.3 or older wants the new host's
//! version from `/health`, or it puts the old one back. So a host still at it [`HELD`] after it came up answers with it, and
//! `starting` beside it. Up to then a failed upgrade ends the host while the updater can still go back.

use super::http::is_loopback;
use axum::Router;
use axum::extract::{ConnectInfo, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::SetOnce;
use tower::ServiceExt;

/// The router served from the start; `ready` hands it the API, for the requests that waited and every later one.
#[derive(Clone, Default)]
pub struct Startup(Arc<SetOnce<Router>>, Arc<OnceLock<Upgrade>>);

/// How long a host that upgrades is up before `/health` answers for it: half of what those updaters wait.
const HELD: Duration = Duration::from_secs(15);

/// This run of the host, `process` in a `starting` answer: the updater tells a host that is slow from one that ends on the
/// way and is started again (`update::install::runs`).
static PROCESS: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().to_string());

/// The database is being brought up to date.
struct Upgrade {
    since: Instant,
    computer: String,
}

impl Startup {
    /// What the listener serves: the API, once it is ready.
    pub fn router(&self) -> Router {
        let gate = self.clone();
        Router::new().fallback(move |request: Request| gate.clone().answer(request))
    }

    /// The API is ready: every request goes to `api`, those that waited for it too.
    pub fn ready(&self, api: Router) {
        if self.0.set(api).is_err() {
            tracing::warn!("the host's API was made ready twice");
        }
    }

    /// This host, on computer `computer` and up since `since`, brings the database of the one before up to date.
    pub fn upgrading(&self, computer: String, since: Instant) {
        let _ = self.1.set(Upgrade { since, computer });
    }

    /// What an updater reads of a host whose upgrade takes long. The desktop app (`?app=true`) waits for `starting`.
    fn long_upgrade(&self, request: &Request) -> Option<Value> {
        let upgrade = self.1.get().filter(|upgrade| upgrade.since.elapsed() >= HELD)?;
        if request.uri().query().is_some_and(|query| query.contains("app=true")) {
            return None;
        }
        let mut health = json!({
            "ok": true, "starting": true, "process": *PROCESS,
            "computerId": upgrade.computer, "version": env!("CARGO_PKG_VERSION"),
        });
        let peer = request.extensions().get::<ConnectInfo<SocketAddr>>();
        if peer.is_some_and(|ConnectInfo(peer)| is_loopback(peer.ip())) {
            health["binaryHash"] = json!(crate::service::binary_identity().map(|(_, hash)| hash));
        }
        Some(health)
    }

    async fn answer(self, request: Request) -> Response {
        if !self.0.initialized() && request.uri().path() == "/health" {
            if let Some(health) = self.long_upgrade(&request) {
                return axum::Json(health).into_response();
            }
            return (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({ "starting": true, "process": *PROCESS })))
                .into_response();
        }
        // A caller that hangs up meanwhile drops this: what it asked for is never done behind its back.
        let api = self.0.wait().await.clone();
        let Ok(response) = api.oneshot(request).await;
        response
    }
}
