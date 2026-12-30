//! Where a memory file is kept: a bot's own layer, or one that several bots share.
//!
//! Everywhere in the crate a layer is an `Option<&str>`: a bot's id, or a shared one's key. The shared layer that was
//! always there has none (`None`); any other has a key that no bot's id can be ([`Shared::group`]).

/// Before the id of the group whose shared layer it is.
const GROUP: &str = "org:";

/// The layer a bot shares with others: the one of the bots in no named group, or a group's. Bots of two groups never
/// see each other's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shared(Option<String>);

impl Shared {
    /// The layer that was always there.
    pub const fn first() -> Self {
        Self(None)
    }

    /// The one the bots of group `id` share.
    pub fn group(id: &str) -> Self {
        Self(Some(format!("{GROUP}{id}")))
    }

    /// The key its files are kept under.
    pub fn key(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

/// Whether bots share `layer`.
pub fn is_shared(layer: Option<&str>) -> bool {
    layer.is_none_or(|key| key.starts_with(GROUP))
}

/// The group whose shared layer `key` is; none for a bot's own.
pub fn group_of(key: &str) -> Option<&str> {
    key.strip_prefix(GROUP)
}
