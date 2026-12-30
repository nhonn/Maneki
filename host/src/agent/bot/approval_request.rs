//! What an approval card shows of the request it asks about: all of it, each thing once. The user answers on what the
//! card says, so nothing is left out unless it is past [`tool_input::MAX_CARD`], and then the card says how much.

use super::request_summary;
use super::script_call::{self, Scripts};
use super::tool_entry::{calls, merge_tool_content};
use super::tool_input;
use super::updates::permission_card;
use maneki_agent::acp::Permission;
use maneki_agent::events::{ToolCall, ToolContent};
use maneki_agent::mcp_names::Renamed;
use maneki_network::Access;
use serde_json::{Map, Value, json};

/// The approval card of a request that is on no entry of the bot's own (a side agent's, `chat::side`), which runs
/// `scripts`: its data, and whether some of the request didn't fit.
pub(crate) fn card(permission: &Permission, title: &str, cwd: &str, held: Access, scripts: &Scripts) -> (Value, bool) {
    let action = permission.script.as_ref().and_then(|call| call.action.as_deref());
    let asked = script_call::asked(permission.clone(), &Renamed::new());
    let mut card = permission_card(&asked, action.unwrap_or(title), cwd, held);
    let cut = complete(&mut card, &asked.tool, None);
    let in_script = script_call::complete(&mut card, &asked, scripts, None);
    request_summary::write(&mut card);
    (card, cut || in_script.is_some_and(|(_, cut)| cut))
}

/// Completes `card` with the request of `tool`: its own text (`detail`), each file's change (`diffs`) and its whole
/// `arguments` without what another part already says (its `input` stays a step's, which older apps read). What the
/// agent left out of the request comes from the entry of the `running` call. Whether some of it didn't fit.
pub(super) fn complete(card: &mut Value, tool: &ToolCall, running: Option<&Value>) -> bool {
    if calls(card, "chat", Some("report_conclusion")) {
        return false;
    }
    let mut shown = json!({"output": "", "diffs": []});
    let mut cut = merge_tool_content(&mut shown, tool.content.as_deref(), tool_input::MAX_CARD);
    let from_entry = |key: &str| running.map(|entry| &entry[key]);
    if shown["diffs"].as_array().is_none_or(Vec::is_empty)
        && let Some(diffs) = from_entry("diffs").filter(|diffs| diffs.is_array())
    {
        shown["diffs"] = diffs.clone();
    }
    let (input, input_cut) = match &tool.input {
        Some(input) => tool_input::whole(input),
        None => (from_entry("input").filter(|input| !input.is_null()).cloned(), false),
    };
    cut |= input_cut;
    let text = Text::of(shown["output"].as_str().unwrap_or_default());
    // Older phone apps read a labeled call's `input` and any other's `detail`: what both say stays where they read it.
    let labeled = card["tool"].is_object() && card["input"].is_object();
    let repeated = labeled && input.as_ref().is_some_and(|input| text.repeats(input));
    card["detail"] = if repeated { "".into() } else { text.shown() };
    let mut input = input.map(|input| without_shown(input, card["command"].as_str(), tool, &shown["diffs"]));
    if let Some(Value::Object(input)) = input.as_mut().filter(|_| !labeled) {
        input.retain(|name, value| !text.says(name, value));
    }
    card["diffs"] = shown["diffs"].take();
    // Set also with nothing more to say, so the apps don't fall back to `input`.
    card["arguments"] = match input {
        Some(input) if input.is_object() => input,
        Some(input) => json!({"input": input}),
        None => json!({}),
    };
    cut
}

/// The arguments that say more than the command and the changes on the card.
fn without_shown(input: Value, command: Option<&str>, tool: &ToolCall, diffs: &Value) -> Value {
    let Value::Object(mut map) = input else { return input };
    let shown = |value: &str| {
        command == Some(value)
            || diffs.as_array().into_iter().flatten().any(|d| d["path"] == value)
            || tool.content.iter().flatten().any(|item| {
                matches!(item, ToolContent::Diff { old_text, new_text, .. } if value == old_text || value == new_text)
            })
    };
    map.retain(|_, value| match value {
        Value::String(text) => !shown(text),
        // A command as its words (`Permission::parse` joins them).
        Value::Array(words) => {
            !words.iter().map(Value::as_str).collect::<Option<Vec<_>>>().is_some_and(|words| shown(&words.join(" ")))
        }
        _ => true,
    });
    Value::Object(map)
}

/// A request's own text, beside its arguments.
struct Text<'a> {
    whole: &'a str,
    /// Without the Markdown fence some agents put around it.
    bare: &'a str,
    /// The arguments it is the JSON of, as a card keeps them.
    arguments: Option<Map<String, Value>>,
}

impl<'a> Text<'a> {
    fn of(whole: &'a str) -> Self {
        let text = whole.trim();
        let bare = text
            .strip_prefix("```")
            .and_then(|rest| rest.strip_suffix("```"))
            .and_then(|rest| rest.split_once('\n'))
            .map_or(text, |(_, body)| body.trim());
        let arguments = match serde_json::from_str(bare).ok().and_then(|value| tool_input::whole(&value).0) {
            Some(Value::Object(map)) => Some(map),
            _ => None,
        };
        Self { whole, bare, arguments }
    }

    /// What a card shows of it: arguments as [`tool_input`] keeps them, anything else as the agent wrote it.
    fn shown(&self) -> Value {
        match &self.arguments {
            Some(map)
                if serde_json::from_str::<Value>(self.bare).ok().as_ref().and_then(Value::as_object) != Some(map) =>
            {
                format!("{:#}", Value::Object(map.clone())).into()
            }
            _ => self.whole.into(),
        }
    }

    /// Whether `value` is all it says.
    fn is(&self, value: &Value) -> bool {
        !self.bare.is_empty() && value == self.bare
    }

    /// Whether it says the argument `name`: in its JSON, or as all it says.
    fn says(&self, name: &str, value: &Value) -> bool {
        self.is(value) || self.arguments.as_ref().is_some_and(|map| map.get(name) == Some(value))
    }

    /// Whether it says nothing that `input` doesn't.
    fn repeats(&self, input: &Value) -> bool {
        input.as_object().is_some_and(|input| input.values().any(|value| self.is(value)))
            || self.arguments.as_ref().is_some_and(|map| map.iter().all(|(name, value)| input.get(name) == Some(value)))
    }
}
