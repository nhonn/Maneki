//! How the focused field is read from the active window's accessibility tree, apart from AT-SPI itself (`bus.rs`
//! implements [`Node`] over it), so what it refuses is tested against a fake tree.

use super::focus;
use crate::FocusedField;
use anyhow::{Context, Result, anyhow, bail};
use std::future::Future;
use std::time::Duration;

/// How far up from the field its page is looked for. The deepest sign-in pages (Instagram's) nest it some 30 deep.
const MAX_DEPTH: usize = 200;

/// What a focused control is, as far as signing in cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Password,
    /// Any other control that takes typed text.
    Text,
    Other,
}

/// One control of the accessibility tree.
pub(super) trait Node: Sized {
    /// Marked as focused by its app, which may be more than one control of a window.
    async fn focused(&self) -> bool;
    /// `None` when the app doesn't say.
    async fn kind(&self) -> Option<Kind>;
    async fn children(&self) -> Vec<Self>;
    /// The control around it, `None` for the one at the top. Fails when that can't be read.
    async fn parent(&self) -> Result<Option<Self>>;
    /// The address of the web page this control is, `None` when it's no page. Fails when that can't be read, and for a
    /// page that doesn't say its address.
    async fn page(&self) -> Result<Option<String>>;
}

/// The focused text field of `window`, `app`'s active window: whether it's a password field, and the
/// web page it sits in. No such field, or a page that can't be told, fails.
pub(super) async fn field_in<N: Node>(app: String, window: N) -> Result<FocusedField> {
    let (kind, control) = focus::field(window).await?;
    let page = page_around(control).await.context("can't tell which web page the focused field is in")?;
    Ok(FocusedField { app, pid: None, pages: page.into_iter().collect(), secure: kind == Kind::Password })
}

/// `read`, failing too when the app doesn't answer within `limit`.
pub(super) async fn within(limit: Duration, read: impl Future<Output = Result<FocusedField>>) -> Result<FocusedField> {
    let read = tokio::time::timeout(limit, read)
        .await
        .unwrap_or_else(|_| Err(anyhow!("the app in front didn't answer in time")));
    read.context("Couldn't read the focused field")
}

/// The address of the nearest web page around `control`, `None` when it sits in none. Every control on the way up is
/// asked, whatever its role, and one that can't be read fails: passing over a page would name the one around it.
async fn page_around<N: Node>(mut control: N) -> Result<Option<String>> {
    for _ in 0..MAX_DEPTH {
        if let Some(address) = control.page().await? {
            return Ok(Some(address));
        }
        let Some(parent) = control.parent().await? else { return Ok(None) };
        control = parent;
    }
    bail!("it sits too deep in its window")
}
