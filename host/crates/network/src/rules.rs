//! Who on the other computers may write to this computer's agents. The receiving computer checks
//! its own rules before it takes a letter, so none depends on the sender's goodwill: the first rule
//! that matches decides, and with no rules every member may write (the default). A rule allows,
//! denies, or lets the letter in under a ceiling (`auto`, `ask`): the app that takes it lets the
//! agent act for it no more freely than that.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Matches any computer or agent.
pub const ANY: &str = "*";
/// Enough for any one person's computers, and few enough to check on every letter.
pub const MAX_RULES: usize = 100;

/// What a sender may have an agent here do, the most trusted first (so the greater is the stricter).
/// `Auto` and `Ask` are ceilings on how the agent works on the letter, never a way to work more
/// freely than it is set to. Only an agent the app runs can be held to one, so a letter under a
/// ceiling to any other agent is refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// Taken as the agent is set to work.
    #[default]
    Allow,
    /// Taken; the agent does by itself only what it judges safe and asks its user about the rest.
    Auto,
    /// Taken; the agent asks its user before every change and command.
    Ask,
    Deny,
}

impl Access {
    /// The level as a rule spells it.
    pub fn word(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    /// Whether the agent has to be held to a ceiling for a letter at this level.
    pub fn is_ceiling(self) -> bool {
        matches!(self, Self::Auto | Self::Ask)
    }

    #[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if takes a reference")]
    pub(crate) fn is_allow(&self) -> bool {
        *self == Self::Allow
    }
}

/// `deny *@server → *`: letters from `from_agent` on `from_computer` to `to_agent` here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    /// A computer in the network, or `*`.
    pub from_computer: String,
    /// An agent on that computer, or `*`.
    pub from_agent: String,
    /// One of this computer's agents, or `*`.
    pub to_agent: String,
    pub access: Access,
}

impl Rule {
    /// `from` is `agent@computer`, either side `*`, or `*` alone for anyone.
    pub fn new(access: Access, from: &str, to: &str) -> Result<Self> {
        let (from_agent, from_computer) = match from.trim() {
            ANY => (ANY, ANY),
            from => from.rsplit_once('@').ok_or_else(|| anyhow::anyhow!("from is agent@computer, or *"))?,
        };
        let rule = Self {
            from_computer: from_computer.trim().into(),
            from_agent: from_agent.trim().into(),
            to_agent: to.trim().into(),
            access,
        };
        rule.check()?;
        Ok(rule)
    }

    fn check(&self) -> Result<()> {
        // An agent's address name is up to 40 characters of any script, as long as a letter carries.
        let parts = [
            (&self.from_computer, 64),
            (&self.from_agent, crate::wire::MAX_ADDRESS),
            (&self.to_agent, crate::wire::MAX_ADDRESS),
        ];
        for (part, max) in parts {
            if part.is_empty() || part.len() > max || part.contains(char::is_whitespace) {
                bail!("each part of a rule is a name or *, without spaces");
            }
        }
        Ok(())
    }

    fn matches(&self, computer: &str, agent: &str, to: &str) -> bool {
        let fits = |pattern: &str, name: &str| pattern == ANY || pattern.eq_ignore_ascii_case(name);
        fits(&self.from_computer, computer) && fits(&self.from_agent, agent) && fits(&self.to_agent, to)
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}@{} → {}", self.access.word(), self.from_agent, self.from_computer, self.to_agent)
    }
}

impl FromStr for Access {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "allow" => Ok(Self::Allow),
            "auto" => Ok(Self::Auto),
            "ask" => Ok(Self::Ask),
            "deny" => Ok(Self::Deny),
            _ => bail!("a rule is allow, auto, ask or deny"),
        }
    }
}

/// Checks a whole list before it replaces the old one.
pub fn check_all(rules: &[Rule]) -> Result<()> {
    if rules.len() > MAX_RULES {
        bail!("at most {MAX_RULES} rules");
    }
    rules.iter().try_for_each(Rule::check)
}

/// How `agent` on `computer` may write to `to` here: the first rule that matches decides, and
/// without one `default` does.
pub fn access(rules: &[Rule], default: Access, computer: &str, agent: &str, to: &str) -> Access {
    rules.iter().find(|r| r.matches(computer, agent, to)).map_or(default, |r| r.access)
}

/// Whether a rule lets someone write to `to` by name (`allow`, never `*`): what an agent that
/// is offered only when the user opens it, a coding agent's session, needs.
pub fn opens(rules: &[Rule], to: &str) -> bool {
    rules.iter().any(|r| r.access == Access::Allow && r.to_agent.eq_ignore_ascii_case(to))
}

/// How `agent` on `computer` may write to a session's mailbox `to`: like [`access`], but a `*`
/// allow doesn't let it in (only one that names `to` does), while a `*` deny or ceiling still
/// applies, and with no rule it is denied.
pub fn mailbox_access(rules: &[Rule], computer: &str, agent: &str, to: &str) -> Access {
    rules
        .iter()
        .find(|r| r.matches(computer, agent, to) && (r.access != Access::Allow || r.to_agent != ANY))
        .map_or(Access::Deny, |r| r.access)
}
