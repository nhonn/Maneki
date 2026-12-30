//! oh-my-pi 18.14.0 creates its settings database (`~/.omp/agent/agent.db`) as each `omp acp` process starts, before
//! `initialize`, by check-then-create: two of them starting at once where it never ran, and one exits ("table settings
//! already exists"). Until that database is there, its starts take turns: each holds [`turn`] from before its spawn
//! until its session request is answered ([`Acp::until_session`](super::Acp::until_session)).

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use tokio::sync::{Mutex, OwnedMutexGuard};

const OMP: &str = "omp";

/// `backend`'s turn to start, when it needs one: wait for it before spawning the agent.
pub async fn turn(backend: &str) -> Option<OwnedMutexGuard<()>> {
    static TURN: LazyLock<Arc<Mutex<()>>> = LazyLock::new(Arc::default);
    if backend != OMP {
        return None;
    }
    turn_until(&omp_database()?, &TURN).await
}

/// A turn of `turns` while `db` isn't there yet.
async fn turn_until(db: &Path, turns: &Arc<Mutex<()>>) -> Option<OwnedMutexGuard<()>> {
    if tokio::fs::try_exists(db).await.unwrap_or(true) {
        return None;
    }
    Some(turns.clone().lock_owned().await)
}

/// Whether `backend`'s agent quit losing that race, from the stderr it left.
pub(crate) fn lost_race(backend: &str, stderr_tail: &str) -> bool {
    backend == OMP && stderr_tail.contains("table settings already exists")
}

/// Where oh-my-pi keeps its settings database: `PI_CODING_AGENT_DIR`, else `~/.omp/agent`.
fn omp_database() -> Option<PathBuf> {
    let dir = std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from);
    Some(dir.or_else(|| dirs::home_dir().map(|home| home.join(".omp").join("agent")))?.join("agent.db"))
}
