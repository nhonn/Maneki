//! What an ACP client sends, in Codex's terms: a prompt's content blocks as `UserInput`, and its MCP servers as the
//! `mcp_servers` entries of Codex's config.

use serde_json::{Map, Value, json};

/// ACP content blocks as Codex's `UserInput` items.
pub fn user_input(prompt: &Value) -> Value {
    Value::Array(prompt.as_array().into_iter().flatten().filter_map(item).collect())
}

fn item(b: &Value) -> Option<Value> {
    let text = |text: String| json!({"type": "text", "text": text, "text_elements": []});
    match b["type"].as_str()? {
        "text" => Some(text(b["text"].as_str()?.to_owned())),
        "image" => {
            let (mime, data) = (b["mimeType"].as_str()?, b["data"].as_str()?);
            Some(json!({"type": "image", "url": format!("data:{mime};base64,{data}")}))
        }
        "resource" => {
            let resource = &b["resource"];
            let uri = resource["uri"].as_str().unwrap_or_default();
            // interface-text-ok: the prompt, as Codex takes a file in it
            Some(text(format!("<context ref=\"{uri}\">\n{}\n</context>", resource["text"].as_str()?)))
        }
        "resource_link" => {
            let uri = b["uri"].as_str()?;
            Some(text(format!("[@{}]({uri})", b["name"].as_str().unwrap_or(uri))))
        }
        _ => None,
    }
}

/// Whether the prompt is Codex's `/compact`, which compacts the thread instead of running a turn.
pub fn is_compact(prompt: &Value) -> bool {
    let blocks = prompt.as_array().map_or(&[][..], Vec::as_slice);
    matches!(blocks, [only] if only["type"] == "text" && only["text"].as_str().is_some_and(|t| t.trim() == "/compact"))
}

/// ACP's `mcpServers` as Codex's config entries, by name.
pub fn mcp_servers(servers: &Value) -> Vec<(String, Value)> {
    servers
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|server| {
            let name = server["name"].as_str()?.to_owned();
            let config = match server["type"].as_str() {
                Some("http" | "sse") => json!({"url": server["url"], "http_headers": pairs(&server["headers"])}),
                _ => json!({"command": server["command"], "args": server["args"], "env": pairs(&server["env"])}),
            };
            Some((name, config))
        })
        .collect()
}

/// ACP's `[{name, value}]` as an object.
fn pairs(list: &Value) -> Value {
    let pairs = list.as_array().into_iter().flatten();
    let map: Map<String, Value> =
        pairs.filter_map(|p| Some((p["name"].as_str()?.to_owned(), p["value"].clone()))).collect();
    Value::Object(map)
}
