//! Which mode a session works in for its bot: the one choice the bot's own turns (`Actor::sync_mode`) and its side
//! questions (`chat::oneshot`) both make, so a side question is never freer than the bot's chat.

use super::turbo_allowed_under;
use crate::chat::team::ceiling_of;
use crate::store::BotConfig;
use codync_agent::modes::{Mode, Modes, Switch, switch};
use codync_network::Access;

/// Where a session works, as [`pick`] says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pick<'a> {
    /// Its process carries Turbo's launch flag and may: there is no ACP mode to switch to.
    Turbo,
    /// Its process carries Turbo's flag, but the bot's setup or a ceiling no longer allows it: a permission boundary, so
    /// it must take no prompt.
    TurboRefused,
    /// A ceiling holds it: in this mode, no freer than the ceiling or the bot's own.
    Under(&'a Mode),
    /// A ceiling holds it and the agent has no mode careful enough: it doesn't work.
    NoneCareful,
    /// No ceiling: the bot's own mode, as [`switch`] says. `turbo_unflagged`: the bot wants Turbo and its process lacks
    /// the flag (no official CLI carries it), so that is the agent's stand-in for it, never freer.
    Own { switch: Switch<'a>, turbo_unflagged: bool },
}

/// The mode a session listing `modes` (none: the agent lists none) works in for `cfg`'s bot under ceiling `access`, in a
/// process started with Turbo's launch flag (`flagged`, `Conn::turbo`) or not. Turbo is never an ACP mode, and a plan
/// thread never inherits it from its bot; under a ceiling it names none of the agent's modes, so the session works in the
/// one it opened in, or where that is freer than the ceiling in the freest that isn't.
pub(crate) fn pick<'a>(cfg: &BotConfig, access: Access, flagged: bool, modes: Option<&'a Modes>) -> Pick<'a> {
    let wanted = cfg.mode.as_deref();
    let turbo = codync_agent::turbo::is_mode(&cfg.backend, wanted);
    let wants_flag = turbo && !cfg.plan;
    if wants_flag && flagged {
        return if turbo_allowed_under(cfg, access) { Pick::Turbo } else { Pick::TurboRefused };
    }
    let Some(ceiling) = ceiling_of(access) else {
        return Pick::Own { switch: switch(modes, wanted), turbo_unflagged: wants_flag };
    };
    modes.and_then(|m| m.under(wanted.filter(|_| !turbo), ceiling)).map_or(Pick::NoneCareful, Pick::Under)
}
