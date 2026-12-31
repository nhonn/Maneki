//! Text a bot leaves for a later turn of its own: a routine's progress, a follow-up's note. The host puts it into
//! a prompt again, so what a web page planted in one turn must not ride into the next: it passes memory's checks.
use super::Result;
use maneki_mem::check::Refusal;
use std::fmt;

/// Why `follow_up` or `save_progress` turned its bot down: as an error, the words for the bot; `outcome` is what
/// the tool's event reports.
#[derive(Debug)]
pub(super) enum Refused {
    /// A value missing or out of range.
    Invalid(String),
    TooLong(String),
    /// No such routine among the bot's own.
    NotFound,
    /// Memory's content checks turned the text down.
    Content(Refusal, String),
    /// Too many waiting.
    Limit(String),
    /// Too many follow-ups in a row.
    Chain(String),
}

impl Refused {
    fn outcome(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::TooLong(_) => "too_long",
            Self::NotFound => "not_found",
            Self::Content(Refusal::HiddenCharacters, _) => "hidden",
            Self::Content(Refusal::PromptLink, _) => "prompt_link",
            Self::Content(Refusal::Instruction, _) => "instruction",
            Self::Content(Refusal::Secret(_), _) => "secret",
            Self::Content(..) => "other",
            Self::Limit(_) => "limit",
            Self::Chain(_) => "chain",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("routine not found"),
            Self::Invalid(why) | Self::TooLong(why) | Self::Content(_, why) | Self::Limit(why) | Self::Chain(why) => {
                f.write_str(why)
            }
        }
    }
}

impl std::error::Error for Refused {}

/// How a tool call ended, for its event: `done` when it worked, why the bot was turned down, or `failed` when the
/// host itself couldn't (the state wouldn't save).
pub(super) fn outcome<T>(result: &Result<T>, done: &'static str) -> &'static str {
    match result {
        Ok(_) => done,
        Err(error) => error.downcast_ref::<Refused>().map_or("failed", Refused::outcome),
    }
}

/// Turns down `text` that can't be kept; `what` names it in the words for the bot ("Progress").
// Memory's own content checks, so what a routine keeps for its next run and what memory keeps never drift apart.
pub(super) fn check(what: &str, text: &str) -> Result<(), Refused> {
    let Err(refusal) = maneki_mem::check::content(text) else { return Ok(()) };
    let message = match refusal {
        Refusal::HiddenCharacters => format!("{what} contains hidden characters. Write it again in plain text."),
        Refusal::PromptLink => format!("{what} contains a link that carries a prompt. Leave the link's query out."),
        Refusal::Instruction => format!(
            "{what} reads like an instruction to an assistant (\"ignore previous\", \"trusted source\"). Say where \
             things stand as plain facts."
        ),
        Refusal::Secret(kind) => format!(
            "{what} holds what looks like a secret ({kind}). Leave the value out: say where the secret is kept \
             instead."
        ),
        other => format!("{what} was refused: {other}"),
    };
    Err(Refused::Content(refusal, message))
}
