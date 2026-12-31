//! Step 22: the pages of two sides run in rounds (`store::rounds`, docs/features/conversations.md#rounds). A host before
//! kept a request on its message, whose turn it was in memory, and a page of its own for each level a pair was held to.
//! In one transaction, once that host stopped (`Store::take_over`):
//!
//! - every message of a page that was held as a whole keeps that level by itself, and a pair's pages become one, so what
//!   is read there later is read no more freely than before ([`hold_messages`], [`merge`]);
//! - what was under way goes on or ends as a restart leaves it ([`go_on`]): a request that hadn't started is asked again,
//!   one whose turn or work is still there waits for it, any other ends and whoever asked hears so;
//! - what a side had handed on is in a round, and still reaches its home;
//! - a report nobody has read yet says when it was made ([`date_reports`]);
//! - the side rows and keys that rounds replace go ([`drop_old`]). Messages from before have no round.

use super::super::bots::drop_kept;
use super::super::entries::{ENTRY_COLS, row_entry};
use super::super::rounds::records::of_round;
use super::super::rounds::{
    Back, Cause, Change, Concluded, ForHome, Lead, Levels, Place, Question, Reason, Reported, Round, RoundState,
    Running, Said, SideState, State, UnderWay, Via,
};
use super::super::{Entry, EntryKind, INTERRUPTED, Lane, group_chat_member, is_side_id, next_rev, now_ms};
use super::into_homes::thread_of;
use super::into_records::{Conclusion, WAITING, waits};
use crate::access::{Level, stricter};
use crate::chat::team::conclusion::outward;
use crate::chat::team::{RequestStatus, query_prompt};
use crate::chat::uploads;
use crate::chat::work::level::{FIELD, stamp};
use crate::chat::work::names::{FROM, Signed};
use anyhow::Result;
use maneki_network::Access;
use rusqlite::{Connection, OptionalExtension, Params, Transaction, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// Where an answer waited for whoever asked, by its question's message.
const RELAYING: &str = "reply.relaying.";
/// How far what others had told a side's session is held, by its fork.
const OTHERS: &str = "conversation.others.";

/// A side's chat for a page.
fn fork_of(page: &str, member: &str) -> String {
    crate::chat::group::chats::id(page, member)
}

/// The two columns of each row `sql` picks.
pub(super) fn pairs(c: &Connection, sql: &str, with: impl Params) -> Result<Vec<(String, String)>> {
    let mut st = c.prepare(sql)?;
    Ok(st.query_map(with, |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

/// The kv rows whose key starts with `prefix`.
fn kept(c: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    pairs(c, "SELECT k, v FROM kv WHERE substr(k, 1, length(?1)) = ?1 ORDER BY k", [prefix])
}

fn kept_at(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT v FROM kv WHERE k = ?1", [key], |r| r.get(0)).optional()?)
}

/// The setup of row `id`, when it is there.
fn setup(c: &Connection, id: &str) -> Result<Option<Value>> {
    let row = "SELECT config FROM bots WHERE id = ?1 AND deleted = 0 AND json_valid(config)";
    let config: Option<String> = c.query_row(row, [id], |r| r.get(0)).optional()?;
    Ok(config.map(|text| serde_json::from_str(&text)).transpose()?)
}

fn level(word: Option<&str>) -> Access {
    // A word this host doesn't know is Ask.
    word.map_or(Access::Allow, |word| Level::parse(word).map_or(Access::Ask, Level::ceiling))
}

/// A page as the host before kept it.
struct Page {
    id: String,
    members: Vec<String>,
    /// The other side when it isn't one of this computer's.
    peer: Option<Peer>,
    /// The level the page was held to as a whole.
    floor: Option<Access>,
    made: i64,
    /// A side of it is in a turn its agent's shim runs on with.
    speaks: bool,
    /// How far what others had told each side is held, by member, also in an exchange that is over.
    told: BTreeMap<String, Access>,
    /// How far the exchange that goes on there is held by what no message of it says ([`unsaid`]).
    unsaid: Access,
}

struct Peer {
    id: String,
    name: String,
    /// The network and the cloud assistant it is reached through: another one's page is another page.
    through: Value,
}

impl Page {
    fn is_peer(&self, id: &str) -> bool {
        self.peer.as_ref().is_some_and(|peer| peer.id == id)
    }

    /// Whether `request` on `entry` came from an agent elsewhere, whose wait for it ended with the last host. An app's
    /// thread here asks on the app's page with a bot, and waits here.
    fn asked_elsewhere(&self, entry: &Entry, request: &Request) -> bool {
        self.is_peer(&request.from) && entry.data[FROM].is_null() && !request.relaying
    }
}

fn pages(c: &Connection) -> Result<Vec<Page>> {
    let rows = pairs(
        c,
        "SELECT id, config FROM bots WHERE deleted = 0 AND json_valid(config)
           AND json_type(config, '$.conversation') = 'object' ORDER BY rowid",
        [],
    )?;
    let page = |(id, config): (String, String)| {
        let config: Value = serde_json::from_str(&config)?;
        let talk = &config["conversation"];
        let word = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let peer = talk["peer"].as_object().map(|peer| {
            let rule = peer.get("rule").unwrap_or(&Value::Null);
            Peer {
                id: word(&talk["peer"]["id"]),
                name: word(&talk["peer"]["name"]),
                through: json!([rule["network"], rule["cloud"]]),
            }
        });
        let mut members: Vec<String> = serde_json::from_value(config["members"].clone()).unwrap_or_default();
        members.sort();
        let speaking = speaking(c, &id, &members)?;
        let speaks = !speaking.is_empty();
        let floor = talk["floor"].as_str().map(|word| level(Some(word)));
        let told = |member: &String| {
            let told = kept_at(c, &format!("{OTHERS}{}", fork_of(&id, member)))?;
            Ok((member.clone(), level(told.as_deref())))
        };
        let told = members.iter().map(told).collect::<Result<BTreeMap<_, _>>>()?;
        let unsaid = unsaid(c, &id, &told, &speaking)?;
        Ok(Page {
            id,
            members,
            peer,
            made: config["createdAt"].as_i64().unwrap_or_default(),
            speaks,
            told,
            // Its messages say its floor from now on ([`hold_messages`]). A turn that runs on may be on none of them.
            unsaid: floor.filter(|_| speaks).map_or(unsaid, |floor| stricter(unsaid, floor)),
            floor,
        })
    };
    rows.into_iter().map(page).collect()
}

/// The strictest of what others had told those who talk on page `id` in the exchange that goes on there: its sides'
/// sessions, in earlier turns of theirs (`told`), and whoever asked something there. A session starts over with each
/// exchange, and one ends at the page's boundary, but a side that is still in a turn has the one it began that with.
fn unsaid(
    c: &Connection,
    id: &str,
    told: &BTreeMap<String, Access>,
    speaking: &BTreeMap<String, Speaking>,
) -> Result<Access> {
    let ended = kept_at(c, &format!("conversation.boundary.{id}"))?;
    let mut held = Access::Allow;
    for (member, told) in told {
        let started = kept_at(c, &format!("conversation.started.{}", fork_of(id, member)))?;
        if started == ended || speaking.contains_key(member) {
            held = stricter(held, *told);
        }
    }
    let since: i64 = ended.and_then(|seq| seq.parse().ok()).unwrap_or_default();
    let asked = pairs(
        c,
        "SELECT id, json_extract(data, '$.request.others') FROM entries
           WHERE bot_id = ?1 AND seq > ?2 AND json_valid(data) AND json_type(data, '$.request.others') = 'text'",
        params![id, since],
    )?;
    Ok(asked.iter().map(|(_, word)| level(Some(word))).fold(held, stricter))
}

/// Moves every page of two sides of the database to rounds. Answers the pages that went into others with all their files,
/// whose own folders can go once this is written.
pub(super) fn migrate(tx: &Transaction<'_>) -> Result<Vec<String>> {
    let before = pages(tx)?;
    let all: HashSet<String> = before.iter().map(|page| page.id.clone()).collect();
    for page in &before {
        hold_messages(tx, page)?;
    }
    let (kept, moved) = merge(tx, before)?;
    let mut speaking = HashSet::new();
    for page in kept {
        speaking.extend(go_on(tx, &page)?);
    }
    // A thread's question to its bot was in the last host's memory alone.
    tx.execute(
        "UPDATE entries SET data = json_set(data, '$.conversation.status', 'failed')
           WHERE kind = 'notice' AND json_valid(data) AND json_extract(data, '$.conversation.lead') = 'asked'
             AND json_extract(data, '$.conversation.status') IN ('queued', 'sent')",
        [],
    )?;
    drop_old(tx, &all, &speaking)?;
    date_reports(tx)?;
    tx.execute("INSERT INTO kv(k, v) VALUES('schema', '22') ON CONFLICT(k) DO UPDATE SET v = '22'", [])?;
    Ok(moved)
}

/// Each message of `page` says by itself how far it is held: as far as the page was as a whole, and what was asked also
/// as far as what others had told whoever asked it. So does what a turn that runs on has said so far, which it may end
/// with. The user's own words hold nothing.
fn hold_messages(c: &Connection, page: &Page) -> Result<()> {
    let floor = page.floor.unwrap_or_default();
    let said = pairs(
        c,
        "SELECT id, data FROM entries WHERE bot_id = ?1 AND kind <> 'user' AND json_valid(data)
           AND (kind = 'agent' OR json_extract(data, '$.final') = 1 OR json_type(data, '$.exchange') = 'text')
           AND (?2 OR json_type(data, '$.request.others') = 'text')",
        params![page.id, floor.is_ceiling()],
    )?;
    for (id, data) in said {
        let mut data: Value = serde_json::from_str(&data)?;
        let levels = [level(data[FIELD].as_str()), level(data["request"]["others"].as_str())];
        stamp(&mut data, levels.into_iter().fold(floor, stricter));
        c.execute("UPDATE entries SET data = ?2 WHERE id = ?1", [&id, &data.to_string()])?;
    }
    if page.floor.is_some() {
        c.execute("UPDATE bots SET config = json_remove(config, '$.conversation.floor') WHERE id = ?1", [&page.id])?;
    }
    Ok(())
}

/// One page for each set of participants takes the others in: one a side still speaks on, since its agent's shim knows
/// that side by its page, else the one that wasn't held as a whole, else the oldest. Answers the pages left, and those
/// that went into them with all their files.
fn merge(c: &Connection, pages: Vec<Page>) -> Result<(Vec<Page>, Vec<String>)> {
    let mut sets: Vec<Vec<Page>> = Vec::new();
    let of = |page: &Page| (page.members.clone(), page.peer.as_ref().map(|p| (p.id.clone(), p.through.clone())));
    for page in pages {
        match sets.iter_mut().find(|set| of(&set[0]) == of(&page)) {
            Some(set) => set.push(page),
            None => sets.push(vec![page]),
        }
    }
    let (mut kept, mut moved) = (Vec::new(), Vec::new());
    for mut set in sets {
        set.sort_by_key(|page| (!page.speaks, page.floor.is_some(), page.made));
        let mut main = set.remove(0);
        for other in set {
            main.unsaid = stricter(main.unsaid, other.unsaid);
            for (member, told) in other.told {
                // A turn that runs on takes over nothing that was kept for its side's session on another page.
                drop_kept(c, &fork_of(&other.id, &member))?;
                main.told.entry(member).and_modify(|held| *held = stricter(*held, told)).or_insert(told);
            }
            if bring_files(c, &other.id, &main.id)? {
                moved.push(other.id.clone());
            }
            move_into(c, &other.id, &main.id)?;
        }
        kept.push(main);
    }
    Ok((kept, moved))
}

/// Copies the files sent on page `from` to page `to`, whose folder they are looked for in from now on. False when one
/// couldn't be: it may be gone already, which keeps no host from starting.
fn bring_files(c: &Connection, from: &str, to: &str) -> Result<bool> {
    let sent = pairs(
        c,
        "SELECT id, json_extract(data, '$.attachments') FROM entries
           WHERE bot_id = ?1 AND json_valid(data) AND json_type(data, '$.attachments') = 'array'",
        [from],
    )?;
    let (old, new) = (uploads::data_root(from), uploads::data_root(to));
    let mut all = true;
    for (entry, files) in sent {
        for file in serde_json::from_str::<Vec<Value>>(&files)? {
            if let Err(error) = uploads::copy(&old, &new, &file) {
                all = false;
                let error = format!("{error:#}");
                tracing::warn!(entry, error, "couldn't bring a sent file to the page its message is on now");
            }
        }
    }
    Ok(all)
}

/// Everything on page `from` goes to page `to`, in the order it was said, and all that led to the one leads to the
/// other.
fn move_into(c: &Connection, from: &str, to: &str) -> Result<()> {
    let turns = {
        let sql = "SELECT bot_id, turn FROM entries WHERE bot_id IN (?1, ?2) GROUP BY bot_id, turn ORDER BY MIN(seq)";
        let mut st = c.prepare(sql)?;
        let rows = st.query_map([from, to], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    // Both counted their turns from 1: one count for all of them, below zero until each has its number.
    for ((page, turn), n) in turns.iter().zip(1_i64..) {
        c.execute("UPDATE entries SET turn = -?3 WHERE bot_id = ?1 AND turn = ?2", params![page, turn, n])?;
    }
    renumber_running(c, to, &turns)?;
    c.execute("UPDATE entries SET bot_id = ?2, turn = -turn WHERE bot_id IN (?1, ?2)", [from, to])?;
    // Its id, a UUID, stands for nothing else: capsules, conclusions, copies of tasks and what leads to them, the boxes
    // and the follow-ups.
    for (table, column) in [("entries", "data"), ("kv", "v"), ("thread_archive", "data")] {
        let named = format!("UPDATE {table} SET {column} = replace({column}, ?1, ?2) WHERE instr({column}, ?1) > 0");
        c.execute(&named, [from, to])?;
    }
    // A side may have something ready on both.
    c.execute(
        "UPDATE kv SET k = replace(k, ?1, ?2) || '#' || rowid WHERE k GLOB 'conversation.ready.*' AND instr(k, ?1) > 0",
        [from, to],
    )?;
    for (table, column) in [("entries", "id"), ("kv", "k")] {
        let named =
            format!("UPDATE OR IGNORE {table} SET {column} = replace({column}, ?1, ?2) WHERE instr({column}, ?1) > 0");
        c.execute(&named, [from, to])?;
    }
    // Its topic, where the other has one.
    c.execute("DELETE FROM kv WHERE instr(k, ?1) > 0", [from])?;
    c.execute(
        "UPDATE bots SET read_rev = MAX(read_rev, (SELECT read_rev FROM bots WHERE id = ?1)),
           config = CASE WHEN json_type(config, '$.conversation.origin') IS NULL
             THEN json_patch(config, (SELECT json_object('conversation',
                 json_object('origin', json_extract(config, '$.conversation.origin'))) FROM bots WHERE id = ?1))
             ELSE config END
           WHERE id = ?2",
        [from, to],
    )?;
    c.execute("UPDATE bots SET deleted = 1, session_id = NULL, rev = ?2 WHERE id = ?1", params![from, next_rev(c)?])?;
    Ok(())
}

/// A turn of `page`'s that runs on in its agent's shim goes on under the number it has among `turns` now, the next one
/// where nothing was said in it yet.
fn renumber_running(c: &Connection, page: &str, turns: &[(String, i64)]) -> Result<()> {
    let rows = "SELECT key, value FROM durable
                  WHERE kind = 'actor' AND substr(key, 1, length(?1)) = ?1 AND json_valid(value)";
    for (chat, text) in pairs(c, rows, [fork_of(page, "")])? {
        let mut kept: Value = serde_json::from_str(&text)?;
        let Some(turn) = kept["turn"].as_i64() else { continue };
        let before = turns.iter().position(|(of, n)| of == page && *n == turn).unwrap_or(turns.len());
        kept["turn"] = json!(before + 1);
        c.execute("UPDATE durable SET value = ?2 WHERE kind = 'actor' AND key = ?1", [&chat, &kept.to_string()])?;
    }
    Ok(())
}

/// A request as the host before kept it on its message (`data.request`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: String,
    from: String,
    to: String,
    status: RequestStatus,
    #[serde(default)]
    hops: u8,
    /// The page it was asked from.
    #[serde(default)]
    origin: Option<String>,
    #[serde(default)]
    links: Vec<String>,
    /// Whoever asked hasn't heard how it ended.
    #[serde(default)]
    relaying: bool,
    #[serde(default)]
    detail: Option<String>,
    /// How far its outcome is held, and what others had said on the way to it, until whoever asked has heard it.
    #[serde(default)]
    held: Access,
    #[serde(default)]
    held_others: Access,
    /// The routine run that asked, from a host before 2.64.3.
    #[serde(default)]
    run: Option<String>,
}

/// The requests of `page` nobody heard the end of, with their messages, oldest first.
fn left(c: &Connection, page: &Page) -> Result<Vec<(Entry, Request)>> {
    let sql = format!(
        "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind = 'agent' AND json_valid(data)
           AND (json_extract(data, '$.request.status') IN ('queued', 'sent')
                OR json_extract(data, '$.request.relaying') = 1) ORDER BY seq"
    );
    let entries = c.prepare(&sql)?.query_map([&page.id], row_entry)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let read = |entry: Entry| {
        let request = serde_json::from_value(entry.data["request"].clone());
        let request = request.inspect_err(|error| {
            tracing::warn!(entry = entry.id, error = format!("{error:#}"), "a request doesn't read");
        });
        Some((entry, request.ok()?))
    };
    Ok(entries.into_iter().filter_map(read).collect())
}

/// The turn a side was in, which its agent's shim runs on with (the `actor` row of a host before,
/// `agent::shim::kept`).
#[derive(Deserialize)]
struct Speaking {
    delivery: Delivery,
    hops: u8,
    shown: i64,
    /// What held it: the words it read, those and its page together, and this computer's own row.
    read: Level,
    carried: Level,
    row: Level,
    started: i64,
    /// The answer it reads, for the chat that asked when the turn hands on nothing.
    #[serde(default)]
    fallback: Option<String>,
}

/// What that turn answers (the request's id), or what it reads the answer to (its message).
#[derive(Deserialize)]
enum Delivery {
    Request(String),
    Reply(String),
}

/// The turns of `page`'s sides, by member.
fn speaking(c: &Connection, page: &str, members: &[String]) -> Result<BTreeMap<String, Speaking>> {
    let mut sides = BTreeMap::new();
    for member in members {
        let row = "SELECT value FROM durable WHERE kind = 'actor' AND version = 6 AND key = ?1";
        let row: Option<String> = c.query_row(row, [fork_of(page, member)], |r| r.get(0)).optional()?;
        let kept = row.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let side = kept.and_then(|kept| serde_json::from_value(kept["side"].clone()).ok());
        if let Some(side) = side {
            sides.insert(member.clone(), side);
        }
    }
    Ok(sides)
}

/// Where `member` stands in its page's round `n`, and what it had handed on when the page wasn't quiet yet or in the
/// turn it is still in (`turn`).
fn side(c: &Connection, page: &Page, member: &str, turn: Option<&Speaking>, n: i64) -> Result<(SideState, Vec<Said>)> {
    let fork = fork_of(&page.id, member);
    let word = |of: &Value| of.as_str().map(str::to_owned);
    // Its home hears words at `held`. The page keeps them at the level of others' words in them, `read` and what others
    // had told it before.
    let said = |text: &Value, topic: &Value, (held, read), hops| {
        let said = Said::of(word(text).unwrap_or_default(), held, hops)?;
        Some(Said { topic: word(topic), stamp: stricter(read, page.unsaid), ..said })
    };
    let (mut side, mut handed) = (SideState::default(), Vec::new());
    let about = of_round(&page.id, n);
    let ready = format!("conversation.ready.{fork}");
    // Its own, and those of the pages that went into this one ([`move_into`]).
    let own = |key: &str| key.strip_prefix(&ready).is_some_and(|rest| rest.is_empty() || rest.starts_with('#'));
    for (_, text) in kept(c, &ready)?.iter().filter(|(key, _)| own(key)) {
        let Ok(ready) = serde_json::from_str::<Value>(text) else { continue };
        let hops = ready["hops"].as_u64().and_then(|hops| u8::try_from(hops).ok()).unwrap_or_default();
        let held = level(ready["held"].as_str());
        let words = said(&ready["text"][0], &ready["topic"], (held, held), hops);
        let report =
            word(&ready["title"]).map(|title| Reported { task: String::new(), title, failed: ready["failed"] == true });
        // Else a report's own words, or an answer's, stand in.
        match (words, &report) {
            (Some(words), _) if ready["text"][1] == true => handed.push(words),
            (Some(words), Some(report)) => side.owe_report(n, about.clone(), words, report.clone()),
            (Some(words), None) => side.owe(n, about.clone(), &[], words),
            (None, _) => {}
        }
        side.reported = report.or(side.reported);
    }
    if let Some(turn) = turn {
        let held = stricter(turn.carried.ceiling(), turn.row.ceiling());
        let draft = kept_at(c, &format!("conversation.draft.{fork}"))?;
        let draft = draft.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(draft) = draft.filter(|draft| draft["started"] == turn.started) {
            let of = &draft["submission"];
            if let Some(words) = said(&of["text"], &of["topic"], (held, turn.read.ceiling()), turn.hops) {
                handed.push(words);
            }
        }
        let (why, question) = match &turn.delivery {
            Delivery::Request(id) => (Cause::Question, Some(id.clone())),
            Delivery::Reply(asked) => {
                if asked_at_home(c, asked)?
                    && let Some(answer) = turn.fallback.clone().and_then(|text| Said::of(text, held, turn.hops))
                {
                    side.owe(n, about.clone(), &[], answer);
                }
                (Cause::Answers, None)
            }
        };
        // Its session knows what it was asked, not what the page is: its next turn says that.
        (side.turns, side.read) = (1, turn.shown);
        side.own_row = turn.row.ceiling().is_ceiling();
        side.turn = Some(Running::of(why, question, turn.hops));
    }
    Ok((side, handed))
}

/// Whether the request on message `asked` came from its asker's own chat, not from another page.
fn asked_at_home(c: &Connection, asked: &str) -> Result<bool> {
    let origin =
        "SELECT json_extract(data, '$.request.origin') IS NULL FROM entries WHERE id = ?1 AND json_valid(data)";
    Ok(c.query_row(origin, [asked], |r| r.get(0)).optional()?.unwrap_or_default())
}

/// Puts what `page` had under way in a round, for the host that starts now to go on with (`chat::rounds::restore`), and
/// what waits for a home in the record of one that is over. Answers the forks that are still in a turn.
fn go_on(tx: &Transaction<'_>, page: &Page) -> Result<Vec<String>> {
    let mut c = Change::on(tx);
    let last = c.last_seq(&page.id)?;
    record_waiting(&mut c, tx, page, last)?;

    let (elsewhere, asked): (Vec<_>, Vec<_>) =
        left(tx, page)?.into_iter().partition(|(entry, request)| page.asked_elsewhere(entry, request));
    for (entry, request) in &elsewhere {
        nobody_waits(&mut c, page, entry, request)?;
    }
    let speaking = speaking(tx, &page.id, &page.members)?;
    let n = c.newest_round(&page.id)?.map_or(1, |record| record.n + 1);
    let (mut sides, mut handed) = (BTreeMap::new(), Vec::new());
    for member in &page.members {
        let (side, said) = side(tx, page, member, speaking.get(member), n)?;
        let title = side.reported.as_ref().map(|report| report.title.clone());
        handed.extend(said.into_iter().map(|said| (member, title.clone(), said)));
        if side != SideState::default() {
            sides.insert(member.clone(), side);
        }
    }
    if asked.is_empty() && sides.is_empty() && handed.is_empty() {
        return Ok(vec![]);
    }
    let since = asked.first().map_or(last, |(entry, _)| entry.seq - 1);
    let opener = asked
        .first()
        .map(|(_, request)| &request.from)
        .or_else(|| sides.keys().next())
        .or_else(|| handed.first().map(|(member, ..)| *member));
    let held = pairs(
        tx,
        "SELECT id, COALESCE(json_extract(data, '$.level'), 'allow') FROM entries
           WHERE bot_id = ?1 AND seq > ?2 AND kind <> 'user' AND json_valid(data)",
        params![page.id, since],
    )?;
    let held = held.iter().map(|(_, word)| level(Some(word))).chain(speaking.values().map(|turn| turn.read.ceiling()));
    // The host before didn't keep whose words held a page: they all count as others'.
    let levels = Levels::of_others(held.fold(page.unsaid, stricter));
    let (mut round, _) = c.join(&page.id, opener.map_or("", String::as_str), &levels)?;
    // The host before gave whoever the user wrote to their turns. Only a side in a turn has what came in since to read.
    for member in &page.members {
        let side = sides.entry(member.clone()).or_default();
        if side.turn.is_none() {
            side.read = last;
        }
    }
    (round.since, round.sides) = (since, sides);
    for (member, title, said) in handed {
        waits(tx, &page.id, member, round.n, title.as_deref(), &said)?;
        round.conclusions.push(Concluded { by: member.clone(), text: said.text, level: said.stamp });
    }
    c.save_round(&round)?;
    // The newest first: work its recipient handed out since is for that one, and an older one waits for none of it.
    for (entry, request) in asked.iter().rev() {
        let mut question = question(tx, page, round.n, entry, request)?;
        // Its asker's turn runs on with the answer.
        question.heard =
            speaking.values().any(|turn| matches!(&turn.delivery, Delivery::Reply(brings) if *brings == entry.id));
        if question.waits() {
            let goes_on = if question.begun {
                let runs =
                    round.side(&question.recipient).turn.is_some_and(|t| t.question.as_ref() == Some(&question.id));
                let works = give_work(tx, page, &question)?;
                question.under_way = (works && !runs).then(UnderWay::default);
                runs || works
            } else {
                // A letter is gone with the host that waited for it, and so is the session a sibling thread answers from.
                question.via != Via::ToThread && !page.is_peer(&question.recipient)
            };
            if goes_on {
                // Whoever works on it had been told that, and may repeat it in a later round too.
                question.asked.join(&Levels::of_others(page.unsaid));
            } else {
                interrupted(&mut c, &mut question)?;
            }
        }
        c.save(&question)?;
        // The next step has them.
        let links = json!(request.links).to_string();
        let kept = "UPDATE questions SET data = json_set(data, '$.links', json(?2)) WHERE id = ?1";
        tx.execute(kept, [&question.id, &links])?;
    }
    Ok(speaking.keys().map(|member| fork_of(&page.id, member)).collect())
}

/// What `page` concluded and its homes haven't read is in the record of a round, the page's first.
fn record_waiting(c: &mut Change<'_>, tx: &Transaction<'_>, page: &Page, last: i64) -> Result<()> {
    let read = |(key, text): (String, String)| {
        let fork = key.strip_prefix(WAITING)?.split_once('#')?.0;
        let conclusion: Conclusion = serde_json::from_str(&text).ok()?;
        let by = group_chat_member(fork)?.to_owned();
        // It may repeat what others had told that side.
        let level = stricter(conclusion.level, page.told.get(&by).copied().unwrap_or_default());
        Some((conclusion.topic, Concluded { by, text: conclusion.text, level }))
    };
    let waiting = kept(tx, &format!("{WAITING}{}", fork_of(&page.id, "")))?;
    let (topics, conclusions): (Vec<_>, Vec<_>) = waiting.into_iter().filter_map(read).unzip();
    let Some(first) = conclusions.first() else { return Ok(()) };
    c.save_round(&Round {
        page: page.id.clone(),
        n: 1,
        opener: first.by.clone(),
        state: RoundState::Settled,
        levels: Levels::of_others(conclusions.iter().map(|c| c.level).fold(Access::Allow, stricter)),
        since: last,
        // Theirs, not the page's: that may be of a talk held further than they are.
        topic: topics.into_iter().flatten().next(),
        conclusions,
        work: None,
        divider: None,
        sides: BTreeMap::new(),
        panels: Vec::new(),
        spoke: None,
        replies: 0,
        limited: false,
    })
}

/// `request`, which nobody here waits for, ended with the last host: its message and capsules say so.
fn nobody_waits(c: &mut Change<'_>, page: &Page, entry: &Entry, request: &Request) -> Result<()> {
    let failed = json!(RequestStatus::Failed);
    c.edit(&entry.id, |data| {
        data["request"] = json!({
            "id": request.id, "from": request.from, "to": request.to, "status": failed, "detail": INTERRUPTED,
        });
        true
    })?;
    for link in &request.links {
        c.edit(link, |data| {
            data["conversation"]["status"] = failed.clone();
            true
        })?;
    }
    why_not(c, &page.id)
}

/// `question` ended with the last host, and whoever asked hears so from this one.
fn interrupted(c: &mut Change<'_>, question: &mut Question) -> Result<()> {
    question.state = State::Failed;
    question.reason = Some(Reason::Restart);
    question.detail = Some(INTERRUPTED.to_owned());
    question.ended_at = Some(now_ms());
    question.lead = None;
    why_not(c, &question.page)
}

/// The page says why no answer comes.
fn why_not(c: &mut Change<'_>, page: &str) -> Result<()> {
    let line = json!({"text": INTERRUPTED, "style": "error"});
    c.add(&Lane::main(page), EntryKind::Notice, c.max_turn(page)?, &line).map(drop)
}

/// `request` on `entry` as a question of round `n` of `page`.
fn question(c: &Connection, page: &Page, n: i64, entry: &Entry, request: &Request) -> Result<Question> {
    let asker = asker(c, entry, request)?;
    let (from, to) = (setup(c, &request.from)?, setup(c, &request.to)?);
    let name = |setup: Option<&Value>, id: &str| setup.and_then(|s| s["name"].as_str()).unwrap_or(id).to_owned();
    // What whoever asked calls it, as the capsule there does: a thread by its task.
    let mut called = None;
    for link in &request.links {
        let capsule: Option<String> = c
            .query_row(
                "SELECT json_extract(data, '$.conversation.name') FROM entries
               WHERE id = ?1 AND json_valid(data) AND json_extract(data, '$.conversation.incoming') IS NOT 1",
                [link],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        called = called.or(capsule);
    }
    let text = entry.data["text"].as_str().unwrap_or_default();
    // A bot asks about its thread's finished work.
    let finished = asker.is_none() && to.as_ref().is_some_and(|to| to["threadOf"] == request.from.as_str());
    let lead = if finished {
        Lead::Words { prompt: query_prompt(text, Access::Allow) }
    } else {
        let peer = page.peer.as_ref().filter(|peer| peer.id == request.from).map(|peer| peer.name.clone());
        let name = peer.unwrap_or_else(|| name(from.as_ref(), &request.from));
        Lead::Request { who: Signed::who(asker.as_ref(), &name), name, handle: request.from.clone(), asks_back: false }
    };
    let (state, reason) = match request.status {
        RequestStatus::Queued | RequestStatus::Sent => (State::Waiting, None),
        RequestStatus::Completed => (State::Answered, None),
        RequestStatus::Failed => (State::Failed, Some(Reason::Error)),
        RequestStatus::Cancelled => (State::Failed, Some(Reason::Stopped)),
    };
    // A thread asked under its bot's name; one that is gone has nobody else to hear the answer.
    let home = asker.as_ref().map(|asker| thread_of(c, &asker.bot_id, &asker.task_id)).transpose()?.flatten();
    let home = home.unwrap_or_else(|| request.from.clone());
    let answer = if state == State::Answered { kept_at(c, &format!("{RELAYING}{}", entry.id))? } else { None };
    Ok(Question {
        id: request.id.clone(),
        page: page.id.clone(),
        round: n,
        entry: entry.id.clone(),
        asker: request.from.clone(),
        // Round 0 is what was before there were any.
        from: request
            .origin
            .as_ref()
            .map(|origin| Place { page: origin.clone(), round: if *origin == page.id { n } else { 0 } }),
        for_home: ForHome::No,
        recipient: request.to.clone(),
        name: called.unwrap_or_else(|| name(to.as_ref(), &request.to)),
        state,
        reason,
        detail: request.detail.clone(),
        serves: None,
        via: if finished {
            Via::OwnThread
        } else if is_side_id(&request.to) {
            Via::ToThread
        } else {
            Via::ToBot
        },
        depth: 1,
        lead: (request.status == RequestStatus::Queued).then_some(lead),
        hops: request.hops,
        waiter: asker.as_ref().map(|asker| waiting_thread(c, asker)).transpose()?.flatten(),
        back: Back::Home { home, bot: request.from.clone() },
        asked: Levels::of_others(level(entry.data[FIELD].as_str())),
        begun: request.status != RequestStatus::Queued,
        under_way: None,
        answer: answer.map(|text| outward(&text)),
        held: Levels::of_others(stricter(request.held, request.held_others)),
        heard: false,
        letter: None,
        asked_at: entry.created_at,
        ended_at: (state != State::Waiting).then_some(entry.updated_at),
    })
}

/// The thread that asked `request`, if one did.
fn asker(c: &Connection, entry: &Entry, request: &Request) -> Result<Option<Signed>> {
    let Some(run) = &request.run else { return Ok(serde_json::from_value(entry.data[FROM].clone()).ok()) };
    let title = tasks(c, &request.from)?.iter().find(|t| t["id"] == run.as_str()).map(|t| t["title"].clone());
    let title = title.and_then(|title| title.as_str().map(str::to_owned)).unwrap_or_default();
    Ok(Some(Signed { task_id: run.clone(), title, bot_id: request.from.clone(), app: None }))
}

/// `bot`'s box.
pub(super) fn tasks(c: &Connection, bot: &str) -> Result<Vec<Value>> {
    let tasks = kept_at(c, &format!("work.{bot}"))?.and_then(|text| serde_json::from_str(&text).ok());
    Ok(tasks.unwrap_or_default())
}

/// `asker`'s thread, while it works on the task it asked for: it waits for the answer.
fn waiting_thread(c: &Connection, asker: &Signed) -> Result<Option<String>> {
    let tasks = tasks(c, &asker.bot_id)?;
    let task = tasks.iter().find(|t| t["id"] == asker.task_id.as_str() && t["status"] == "working");
    Ok(task.and_then(|task| task["thread"].as_str().map(str::to_owned)))
}

/// The work `question`'s recipient handed out on `page` since it was asked, and hasn't heard the end of, is for it.
/// Whether there is any.
fn give_work(c: &Connection, page: &Page, question: &Question) -> Result<bool> {
    let mut tasks = tasks(c, &question.recipient)?;
    let mut any = false;
    for task in &mut tasks {
        let open = matches!(task["status"].as_str(), Some("waiting" | "working")) || task["report"].is_object();
        let since = task["createdAt"].as_i64().is_some_and(|at| at >= question.asked_at);
        if open && since && task["chat"]["group"]["id"] == page.id.as_str() && task["question"].is_null() {
            task["question"] = question.id.as_str().into();
            if task["report"].is_object() {
                task["report"]["question"] = question.id.as_str().into();
            }
            any = true;
        }
    }
    if any {
        let box_ = Value::Array(tasks).to_string();
        c.execute("UPDATE kv SET v = ?2 WHERE k = ?1", [format!("work.{}", question.recipient), box_])?;
    }
    Ok(any)
}

/// Reports are told apart by when they were made (`work::Report`). A task in a box has one at most, made as it ended,
/// and its line on a page goes by that time too.
fn date_reports(c: &Connection) -> Result<()> {
    for (key, box_) in kept(c, "work.")? {
        let Ok(mut tasks) = serde_json::from_str::<Vec<Value>>(&box_) else { continue };
        let mut any = false;
        for task in tasks.iter_mut().filter(|task| task["report"].is_object()) {
            let made = [&task["endedAt"], &task["createdAt"]].into_iter().find_map(Value::as_i64).unwrap_or_default();
            task["report"]["at"] = made.into();
            any = true;
        }
        if any {
            c.execute("UPDATE kv SET v = ?2 WHERE k = ?1", [key, Value::Array(tasks).to_string()])?;
        }
    }
    Ok(())
}

/// The side rows of `pages`, apart from those still `speaking`, and what the last host kept of whose turn it was. A
/// fork starts afresh each round now.
fn drop_old(c: &Connection, pages: &HashSet<String>, speaking: &HashSet<String>) -> Result<()> {
    let forks = pairs(c, "SELECT id, id FROM bots WHERE id GLOB 'groupchat-*'", [])?;
    let of_page = |fork: &str| crate::chat::group::chats::group_id(fork).is_some_and(|page| pages.contains(page));
    for (fork, _) in forks.iter().filter(|(fork, _)| of_page(fork)) {
        if speaking.contains(fork) {
            c.execute("DELETE FROM kv WHERE k = ?1", [format!("group.chat.turns.{fork}")])?;
        } else {
            drop_kept(c, fork)?;
            // An agent of its that runs on is stopped before any other starts, since no row names it (`shim::kept`).
            c.execute("DELETE FROM durable WHERE kind IN ('turn', 'actor') AND key = ?1", [fork])?;
            c.execute("DELETE FROM bots WHERE id = ?1", [fork])?;
        }
    }
    for old in ["started", "settled", "ready", "draft", "boundary", "ceiling", "others"] {
        c.execute("DELETE FROM kv WHERE k GLOB ?1", [format!("conversation.{old}.*")])?;
    }
    c.execute("DELETE FROM kv WHERE substr(k, 1, length(?1)) = ?1", [RELAYING])?;
    // Left by side rows that went before.
    for of_fork in ["conversation.fork.", "conversation.fork_note_due.", "group.chat.turns."] {
        c.execute(
            "DELETE FROM kv WHERE substr(k, 1, length(?1)) = ?1
               AND substr(k, length(?1) + 1) NOT IN (SELECT id FROM bots WHERE deleted = 0)",
            [of_fork],
        )?;
    }
    Ok(())
}
