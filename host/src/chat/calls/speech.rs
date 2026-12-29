//! Text as a voice says it.

use super::{CallLine, Speaker};

/// Text as speech can carry it: code blocks and links named, not read, markdown marks dropped, capped.
pub(super) fn spoken(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if !in_code {
                out.push_str(" (code) ");
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let words: Vec<String> = line
            .split_whitespace()
            .map(|w| {
                if w.starts_with("http://") || w.starts_with("https://") {
                    "(link)".to_owned()
                } else {
                    // Inline code and emphasis can span words ("`cargo test`."): their marks go wherever they are.
                    w.replace(['`', '*'], "").trim_matches(['#', '>', '_']).to_owned()
                }
            })
            .filter(|w| !w.is_empty())
            .collect();
        out.push_str(&words.join(" "));
        out.push(' ');
    }
    codync_agent::acp::truncate(out.split_whitespace().collect::<Vec<_>>().join(" ").as_str(), max)
}

/// The call's lines, newest last, as many of the newest as fit `cap` characters.
pub(super) fn call_so_far(lines: &[CallLine], cap: usize) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    for line in lines.iter().rev() {
        let who = match line.from {
            Speaker::User => "User",
            Speaker::Voice => "You",
        };
        let text = format!("{who}: {}", spoken(&line.text, 400));
        used += text.chars().count() + 1;
        if used > cap {
            break;
        }
        kept.push(text);
    }
    kept.reverse();
    kept.join("\n")
}
