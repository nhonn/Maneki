//! Validated schedules. Calendar schedules retain their IANA time zone across restarts.
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, FixedTimeRule};
use croner::{Cron, CronError};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// This computer's IANA time zone (routines run on the host's clock in it): `TZ`, else the system's, else UTC.
pub fn local_zone() -> String {
    let valid = |z: &str| Tz::from_str(z).is_ok();
    if let Ok(tz) = std::env::var("TZ")
        && valid(tz.trim_start_matches(':'))
    {
        return tz.trim_start_matches(':').to_owned();
    }
    iana_time_zone::get_timezone().ok().filter(|z| valid(z)).unwrap_or_else(|| "UTC".into())
}

/// `at` (Unix milliseconds) on this computer's clock, with its zone: what a bot tells the user.
pub(super) fn local_time(at: i64) -> Option<String> {
    let zone = Tz::from_str(&local_zone()).ok()?;
    Some(DateTime::from_timestamp_millis(at)?.with_timezone(&zone).format("%Y-%m-%d %H:%M (%Z)").to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Trigger {
    Interval {
        seconds: i64,
    },
    Once {
        at: i64,
    },
    Cron {
        expression: String,
        time_zone: String,
    },
    Webhook,
    Event {
        source: String,
        event: String,
        #[serde(default)]
        filters: std::collections::BTreeMap<String, String>,
    },
}

impl Trigger {
    pub fn validate(&self, now: i64) -> Result<()> {
        match self {
            Self::Interval { seconds } if !(1..=31_536_000).contains(seconds) => {
                bail!("An interval is from 1 second to 365 days.")
            }
            Self::Once { at } if *at <= now => bail!("Choose a time in the future."),
            Self::Cron { expression, time_zone } => {
                if expression.split_whitespace().count() != 5 {
                    bail!("A cron expression has five fields.");
                }
                parse_cron(expression).map_err(|e| anyhow!("This isn't a valid cron expression: {e:#}"))?;
                time_zone.parse::<Tz>().map_err(|_| anyhow!("No time zone matches “{time_zone}”."))?;
                self.next(now)?.context("This schedule never runs.")?;
            }
            Self::Event { source, event, filters } => {
                if !["slack", "github", "origin", "microsoftTeams", "linear", "sentry", "pagerduty", "email"]
                    .contains(&source.as_str())
                {
                    bail!("unsupported event source");
                }
                if event.is_empty()
                    || event.len() > 200
                    || filters.len() > 20
                    || filters.iter().any(|(k, v)| k.is_empty() || k.len() > 200 || v.len() > 4000)
                {
                    bail!("invalid event filter");
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn next(&self, after: i64) -> Result<Option<i64>> {
        Ok(match self {
            Self::Interval { seconds } => Some(
                after
                    .checked_add(seconds.checked_mul(1000).context("interval overflow")?)
                    .context("schedule overflow")?,
            ),
            Self::Once { at } => (*at > after).then_some(*at),
            Self::Cron { expression, time_zone } => {
                let zone = time_zone.parse::<Tz>().context("invalid time zone")?;
                let date = DateTime::<Utc>::from_timestamp_millis(after)
                    .context("invalid schedule timestamp")?
                    .with_timezone(&zone);
                Some(parse_cron(expression)?.find_next_occurrence(&date, false)?.timestamp_millis())
            }
            Self::Webhook | Self::Event { .. } => None,
        })
    }

    /// Skip missed intervals without moving the original cadence forward on each tick.
    pub fn advance(&self, due: i64, now: i64) -> Result<Option<i64>> {
        if let Self::Interval { seconds } = self {
            let step = seconds.checked_mul(1000).filter(|v| *v > 0).context("invalid interval")?;
            let elapsed = now.checked_sub(due).context("schedule overflow")?.max(0);
            let count = elapsed.checked_div(step).and_then(|n| n.checked_add(1)).context("schedule overflow")?;
            return Ok(Some(
                due.checked_add(count.checked_mul(step).context("schedule overflow")?).context("schedule overflow")?,
            ));
        }
        self.next(now)
    }

    pub fn description(&self) -> String {
        match self {
            Self::Interval { seconds } if seconds % 86400 == 0 => format!("Every {} days", seconds / 86400),
            Self::Interval { seconds } if seconds % 3600 == 0 => format!("Every {} hours", seconds / 3600),
            Self::Interval { seconds } if seconds % 60 == 0 => format!("Every {} minutes", seconds / 60),
            Self::Interval { seconds } => format!("Every {seconds} seconds"),
            Self::Once { at } => DateTime::from_timestamp_millis(*at)
                .map_or_else(|| "Once".into(), |d| format!("Once at {}", d.to_rfc3339())),
            Self::Cron { expression, time_zone } => {
                let phrase = calendar_phrase(expression).unwrap_or_else(|| {
                    parse_cron(expression)
                        .map_or_else(|_| expression.clone(), |cron| cron.describe().trim_end_matches('.').to_owned())
                });
                format!("{phrase} · {time_zone}")
            }
            Self::Webhook => "When a webhook fires".into(),
            Self::Event { source, event, filters } if source == "linear" => {
                let what = match event.as_str() {
                    "issue.created" => "New Linear issue",
                    "issue.assigned" if filters.get("assignedToMe").is_some_and(|me| me == "true") => {
                        "Linear issue assigned to me"
                    }
                    "issue.assigned" => "Linear issue assigned",
                    "issue.status" => "Linear issue changes status",
                    "issue.labeled" => "Label added to a Linear issue",
                    "comment.created" => "New comment in Linear",
                    "*" => "Anything in Linear",
                    other => return format!("Linear · {other}"),
                };
                let about = filters.iter().filter(|(key, _)| *key != "assignedToMe").map(|(_, value)| value.as_str());
                std::iter::once(what).chain(about).collect::<Vec<_>>().join(" · ")
            }
            Self::Event { source, event, .. } => format!("{source} · {event}"),
        }
    }

    /// Whether it waits for events of `source`.
    pub fn is_of(&self, source: &str) -> bool {
        matches!(self, Self::Event { source: of, .. } if of == source)
    }

    pub fn matches(&self, payload: &serde_json::Value) -> bool {
        let Self::Event { source, event, filters } = self else { return false };
        payload["source"].as_str() == Some(source)
            && (event == "*" || payload["event"].as_str() == Some(event))
            && filters.iter().all(|(key, value)| {
                if key == "messageContains" {
                    payload["text"].as_str().is_some_and(|text| text.contains(value))
                } else {
                    payload[key].as_str() == Some(value)
                }
            })
    }

    /// Why a stored schedule no longer runs, for analytics (`routine_schedule_unreadable`): what croner says of its
    /// cron, else `time_zone`; `None` while it still has a next time or never had one (webhooks, events, a past once).
    pub fn unreadable(&self, now: i64) -> Option<&'static str> {
        let Self::Cron { expression, time_zone } = self else { return None };
        if time_zone.parse::<Tz>().is_err() {
            return Some("time_zone");
        }
        let error = match parse_cron(expression) {
            Ok(_) => self.next(now).err()?.downcast::<CronError>().ok(),
            Err(error) => Some(error),
        };
        Some(match error {
            Some(CronError::IllegalCharacters(_)) => "illegal_characters",
            Some(CronError::ComponentError(_)) => "component",
            Some(CronError::TimeSearchLimitExceeded) => "no_occurrence",
            _ => "other",
        })
    }
}

/// A five-field cron as Codync saved it under croner 3: a step from one number (`5/15`) runs to the field's end, an
/// empty list entry (`1,,2`) is skipped, and a list or range of times (`0 9,18 * * *`) runs once in a repeated
/// (fall-back) hour like a single time. Croner 5 rejects the first two and runs a list in both passes by default.
fn parse_cron(expression: &str) -> Result<Cron, CronError> {
    let fields = expression
        .split_whitespace()
        .map(|field| field.split(',').filter(|entry| !entry.is_empty()).collect::<Vec<_>>().join(","))
        .collect::<Vec<_>>()
        .join(" ");
    CronParser::builder().sloppy_ranges(true).fixed_time_rule(FixedTimeRule::NoWildcard).build().parse(&fields)
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The editor's calendar styles in fixed sentences the clients' catalogs translate
/// (`Every day at 09:00, 18:00`, `Every Monday at 09:00`). Anything else stays on croner's sentence.
fn calendar_phrase(expression: &str) -> Option<String> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [minute, hour, day, "*", weekday] = fields.as_slice() else { return None };
    let minute = minute.parse::<u8>().ok().filter(|minute| *minute <= 59)?;
    if [*hour, *day, *weekday] == ["*"; 3] {
        return Some(format!("Every hour at minute {minute}"));
    }
    let times = hour
        .split(',')
        .map(|hour| hour.parse::<u8>().ok().filter(|hour| *hour <= 23).map(|hour| format!("{hour:02}:{minute:02}")))
        .collect::<Option<Vec<_>>>()?
        .join(", ");
    match (*day, *weekday) {
        ("*", "*") => Some(format!("Every day at {times}")),
        ("*", "1-5") => Some(format!("Every weekday at {times}")),
        ("*", weekday) => Some(format!("Every {} at {times}", WEEKDAYS.get(weekday.parse::<usize>().ok()?)?)),
        (day, "*") => {
            let day = day.parse::<u8>().ok().filter(|day| (1..=31).contains(day))?;
            Some(format!("Every month on day {day} at {times}"))
        }
        _ => None,
    }
}
