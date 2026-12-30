//! What typing goes into: the window with the keyboard, then the text field inside it. The X server (`x11.rs`) and the
//! accessibility bus (`bus.rs`) are asked elsewhere; what their answers amount to is decided here, so what is refused is
//! tested without either.

use super::process::Process;
use super::tree::{Kind, Node};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use std::fmt;

/// The most controls of a window looked at for the focused ones. A long page has ten thousand.
const MAX_NODES: usize = 20_000;

/// How many of them are looked at together: one by one, a long page takes most of a minute.
const AT_ONCE: usize = 32;

/// The error of a window in front that shows none of its controls: its app isn't on the accessibility bus, or is a
/// browser that keeps its page off it.
#[derive(Debug)]
pub struct NotShown;

impl fmt::Display for NotShown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "the window in front doesn't show its controls to accessibility; a Chromium browser does when started with \
             --force-renderer-accessibility and ACCESSIBILITY_ENABLED=1, Firefox with GNOME_ACCESSIBILITY=1",
        )
    }
}

impl std::error::Error for NotShown {}

/// Where the keyboard's keys go.
pub(super) enum Keyboard {
    /// Only the apps know: a Wayland session, or an X server that doesn't say whose window it is.
    Unknown,
    /// To no window.
    Nowhere,
    To(Front),
}

/// The window with the keyboard, as the X server has it.
pub(super) struct Front {
    pub window: u32,
    /// The one that made it, if the X server knows: not when it runs on another computer.
    pub process: Option<Process>,
    pub title: String,
}

/// An app on the accessibility bus.
pub(super) trait App {
    type Node;
    /// The one connected to the bus, as the bus has it.
    async fn process(&self) -> Option<Process>;
    async fn name(&self) -> String;
    async fn windows(&self) -> Vec<Window<Self::Node>>;
}

/// A window as its app describes it.
pub(super) struct Window<N> {
    pub title: String,
    /// Its app calls it active.
    pub active: bool,
    pub node: N,
}

impl Keyboard {
    /// Refuses once another window has the keyboard in `later`: a large page takes seconds to read.
    pub(super) fn unmoved(&self, later: &Self) -> Result<()> {
        ensure!(self.window() == later.window(), "another window took the keyboard while the field was being read");
        Ok(())
    }

    fn window(&self) -> Option<u32> {
        match self {
            Self::To(front) => Some(front.window),
            Self::Unknown | Self::Nowhere => None,
        }
    }
}

/// The window with the keyboard and its app's name. When the X server says which one that is, only the app that made it
/// counts: another may call its own window active too, as a window manager does. Otherwise it's the first window an app
/// calls active.
pub(super) async fn window<A: App>(apps: Vec<A>, keyboard: &Keyboard) -> Result<(String, A::Node)> {
    let front = match keyboard {
        Keyboard::To(front) => front,
        Keyboard::Nowhere => bail!("no window has the keyboard"),
        Keyboard::Unknown => return called_active(apps).await,
    };
    let mut own = Vec::new();
    for app in apps {
        if let (Some(front), Some(process)) = (&front.process, app.process().await)
            && process.same_app(front)
        {
            let name = app.name().await;
            own.extend(app.windows().await.into_iter().map(|window| (name.clone(), window)));
        }
    }
    ensure!(!own.is_empty(), NotShown);
    // The app tells its own windows apart: the one it calls active. Chromium learns that only as a window is activated, so
    // it may call none active; then it must have one titled window, and that title be the one in front.
    let told = own.iter().any(|(_, window)| window.active);
    own.retain(|(_, window)| if told { window.active } else { !window.title.is_empty() });
    match <[_; 1]>::try_from(own) {
        Ok([(app, window)]) if told || front.titles(&window.title) => Ok((app, window.node)),
        _ => bail!("can't tell which window of the app in front ({:?}) has the keyboard", front.title),
    }
}

impl Front {
    /// Whether `name`, what an app calls one of its windows, can be this one's: the title, or more than it (a browser
    /// adds that the window is a private one, or whose profile it is).
    fn titles(&self, name: &str) -> bool {
        !self.title.is_empty() && name.starts_with(&self.title)
    }
}

async fn called_active<A: App>(apps: Vec<A>) -> Result<(String, A::Node)> {
    for app in apps {
        if let Some(window) = app.windows().await.into_iter().find(|window| window.active) {
            return Ok((app.name().await, window.node));
        }
    }
    bail!("no window is active, or its app doesn't expose accessibility")
}

/// The text field of `window` that typing goes into, and which kind it is: the only one marked focused. A browser marks
/// one control in each page and toolbar it draws, and leaves a page's mark while its address bar or a dialog has the
/// keyboard, so the whole window is looked at and two marked fields refuse.
pub(super) async fn field<N: Node>(window: N) -> Result<(Kind, N)> {
    let mut focused = None;
    let mut seen = 0;
    let mut level = vec![window];
    while !level.is_empty() {
        seen += level.len();
        ensure!(seen <= MAX_NODES, "the window has too many controls to find the focused one");
        let mut looks = stream::iter(level.into_iter().map(look)).buffer_unordered(AT_ONCE);
        let mut below = Vec::new();
        while let Some(look) = looks.next().await {
            match look? {
                Look::Field(kind, control) => {
                    ensure!(
                        focused.is_none(),
                        "more than one text field is marked focused; click the sign-in field again"
                    );
                    focused = Some((kind, control));
                }
                Look::Other(children) => below.extend(children),
            }
        }
        level = below;
    }
    ensure!(focused.is_some() || seen > 1, NotShown);
    focused
        .context("no text field has focus; click the sign-in field, and close a menu or list open over it with Escape")
}

/// What a control is to the search for the focused field.
enum Look<N> {
    /// A text field marked focused. What it's made of isn't looked at: an editable combo box has a field of its own.
    Field(Kind, N),
    /// Any other, and what it holds.
    Other(Vec<N>),
}

async fn look<N: Node>(control: N) -> Result<Look<N>> {
    if control.focused().await {
        let kind = control.kind().await.context("the focused control doesn't say what it is")?;
        if matches!(kind, Kind::Password | Kind::Text) {
            return Ok(Look::Field(kind, control));
        }
    }
    Ok(Look::Other(control.children().await))
}
