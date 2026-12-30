//! The registry build's (`antigravity-acp`) `/usage` report.

use super::LIMITS;
use crate::usage::Window;

/// The quota part of the ACP server's `/usage` report: `### Quota Limits` up to agy 1.5.29, `### Quota` since (1.5.32),
/// up to the next heading. `None`: it has no numbers this time, or its format changed. A plan with no limits at all,
/// or a login with no plan quota (an API key), is an empty reading.
pub(super) fn parse_report(text: &str) -> Option<Vec<Window>> {
    let (_, quota) = text.split_once("### Quota")?;
    let limits = quota.split_once("\n### ").map_or(quota, |(limits, _)| limits);
    let mut group = "";
    let mut windows = Vec::new();
    for line in limits.lines() {
        if let Some(name) = line.strip_prefix("- **").and_then(|rest| rest.strip_suffix("**")) {
            group = name;
        } else if let Some(window) = report_window(group, line) {
            windows.push(window);
        }
    }
    let none_to_report =
        ["Not applicable", "No quota limits", "quota is not available"].iter().any(|text| limits.contains(text));
    (!windows.is_empty() || none_to_report).then_some(windows)
}

/// `  - **Weekly Limit Remaining:** 42% remaining (resets Nov 06, 2026, 05:21 UTC)`.
fn report_window(group: &str, line: &str) -> Option<Window> {
    let (bucket, reading) = line.trim_start().strip_prefix("- **")?.split_once(":** ")?;
    let (left, reset) = reading.split_once("% remaining")?;
    let used = (100.0 - left.trim().parse::<f64>().ok()?).clamp(0.0, 100.0);
    let (id, label) = report_names(group, bucket);
    Some(Window::new(id, label, used, report_reset(reset)))
}

fn report_names(group: &str, bucket: &str) -> (String, String) {
    let span = if bucket.contains("Five Hour") {
        "5h"
    } else if bucket.contains("Weekly") {
        "7d"
    } else {
        bucket.trim_end_matches(" Limit Remaining")
    };
    if let Some(limit) = LIMITS.iter().find(|limit| group.contains(limit.group) && span == limit.span) {
        return (limit.id.to_owned(), limit.label.to_owned());
    }
    // A group Google adds later still gets its row.
    let label = format!("{} {span}", group.trim_end_matches(" Models").trim_end_matches(" models"));
    (crate::usage::slug(&label), label)
}

fn report_reset(text: &str) -> Option<i64> {
    let at = text.trim().strip_prefix("(resets ")?.strip_suffix(')')?;
    let parsed = chrono::NaiveDateTime::parse_from_str(at, "%b %d, %Y, %H:%M UTC").ok()?;
    Some(parsed.and_utc().timestamp_millis())
}
