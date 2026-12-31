//! Realtime voice for calls on the user's own provider keys (`OpenAI` Realtime,
//! Gemini Live). The keys stay in this computer's vault (`keys`); a client starting a
//! call gets a short-lived credential minted here and then streams audio to the
//! provider directly, so audio never crosses the channel or the relay.

mod keys;
mod server;

use crate::analytics::{Refused, category};
use crate::remote::managed::is_managed;
use crate::store::Store;
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use keys::{Access, Upstream};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

const TIMEOUT: Duration = Duration::from_secs(15);
/// Writing out or reading aloud takes a model longer than the other requests.
const GENERATE_TIMEOUT: Duration = Duration::from_secs(60);
/// The apps wait 60 s for a transcription: ending just before them, the user gets this computer's answer.
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(55);
/// The waits before a busy provider is asked again, when it doesn't say how long (`retry_after`).
const RETRY_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
/// A provider that asks for a longer wait isn't asked again: the person hears so now.
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// Speech to text: keep the speaker's language and script, and coding terms as written.
// interface-text-ok: the speech model reads it
const TRANSCRIBE_HINT: &str = "Keep the speaker's language and script. Keep code, file and product names as written.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "gemini")]
    Gemini,
}

impl Provider {
    const ALL: [Self; 2] = [Self::OpenAi, Self::Gemini];

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "openai" => Ok(Self::OpenAi),
            "gemini" => Ok(Self::Gemini),
            _ => bail!("unknown voice provider `{s}`"),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
        }
    }

    /// The defaults until this computer has seen the provider's own list (`refresh_loop`).
    fn fallback(self) -> Defaults {
        let (realtime, transcribe, speech) = match self {
            Self::OpenAi => ("gpt-realtime-2.1", "gpt-transcribe", "gpt-4o-mini-tts"),
            Self::Gemini => ("gemini-3.8-live", "gemini-3.8-flash", "gemini-3.8-flash-tts"),
        };
        Defaults { realtime: realtime.into(), transcribe: transcribe.into(), speech: speech.into() }
    }
}

/// The model each voice mode uses until the user picks one: the provider's newest, worked out
/// from its model list once a day, so a new release becomes the default without an app update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
    realtime: String,
    transcribe: String,
    speech: String,
}

const REFRESH_EVERY: Duration = Duration::from_hours(24);

fn defaults_key(p: Provider) -> String {
    format!("voice-defaults.{}", p.id())
}

fn defaults(store: &Store, p: Provider) -> Defaults {
    store.kv_get(&defaults_key(p)).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| p.fallback())
}

/// Looks at each keyed provider's model list once a day and keeps its newest models as the defaults.
pub async fn refresh_loop(hub: std::sync::Arc<crate::hub::Hub>) {
    loop {
        for p in Provider::ALL {
            if !keys::configured(&hub.store, p).unwrap_or(false) {
                continue;
            }
            match read_models(&hub.store, p).await {
                Ok(list) => {
                    for model in list.left_out {
                        let properties = serde_json::Map::from_iter([("model".into(), model.into())]);
                        crate::analytics::capture(&hub, crate::analytics::Event::VoiceModelLeftOut, properties);
                    }
                }
                Err(e) => tracing::info!(
                    provider = p.id(),
                    error = format!("{e:#}"),
                    "voice model refresh failed; keeping the last defaults"
                ),
            }
        }
        tokio::time::sleep(REFRESH_EVERY).await;
    }
}

/// Model ids and voices go into provider requests: letters, digits, `-`, `.`, `_`.
fn checked(s: &str) -> Result<&str> {
    let ok = !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c));
    if ok { Ok(s) } else { bail!("“{s}” isn't a model or voice name.") }
}

/// A request nobody answered: too late (`timeout`), or the connection failed (`unreachable`).
fn unanswered(who: &str, error: &reqwest::Error) -> anyhow::Error {
    let category = if error.is_timeout() { "timeout" } else { "unreachable" };
    Refused::error(category, format!("Can't reach {who}."))
}

/// An answer that isn't a success, as an error: the provider's own message ("Incorrect API key provided…")
/// says what to fix.
fn refused(who: &str, status: StatusCode, body: &[u8]) -> anyhow::Error {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = v["error"]["message"].as_str().map_or_else(|| format!("{who} answered {status}."), str::to_owned);
    Refused::error(if is_busy(status) { "busy" } else { "refused" }, message)
}

/// The body of `who`'s answer: the provider, or the user's own server (`Access::name`). A busy one is asked
/// again, all within the request's own time limit (`TIMEOUT` for one without).
async fn answer(who: &str, req: reqwest::RequestBuilder) -> Result<Vec<u8>> {
    let (client, req) = req.build_split();
    let mut req = req.map_err(|e| unanswered(who, &e))?;
    let limit = *req.timeout_mut().get_or_insert(TIMEOUT);
    let deadline = Instant::now() + limit;
    let mut waits = RETRY_WAITS.into_iter();
    loop {
        let again = req.try_clone();
        let res = client.execute(req).await.map_err(|e| unanswered(who, &e))?;
        let status = res.status();
        let asked = retry_after(res.headers());
        let body = res.bytes().await;
        if status.is_success() {
            return Ok(body.map_err(|e| unanswered(who, &e))?.into());
        }
        let error = refused(who, status, &body.unwrap_or_default());
        let (true, Some(next), Some(usual)) = (is_busy(status), again, waits.next()) else { return Err(error) };
        let wait = asked.unwrap_or(usual);
        // A third of the limit is the least worth asking with again.
        if wait > LONGEST_WAIT || Instant::now() + wait + limit / 3 > deadline {
            return Err(error);
        }
        tokio::time::sleep(wait).await;
        // Read after the wait, which can end late.
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(error);
        }
        req = next;
        *req.timeout_mut() = Some(left);
    }
}

/// Too many people ask at once, or this key did: the same request can work a moment later.
fn is_busy(status: StatusCode) -> bool {
    matches!(status, StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS)
}

/// How long a busy provider asks to be left alone: seconds, or the time to come back. `None` when it doesn't say.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some((at.to_utc() - chrono::Utc::now()).to_std().unwrap_or_default())
}

/// `answer`, read as JSON.
async fn send(who: &str, req: reqwest::RequestBuilder) -> Result<Value> {
    Ok(serde_json::from_slice(&answer(who, req).await?).unwrap_or(Value::Null))
}

/// A credential for one call's audio session: an `OpenAI` client secret (10 minutes)
/// or a one-use Gemini ephemeral token.
async fn mint(p: Provider, access: &Access, model: &str, voice: &str) -> Result<String> {
    let v = match p {
        Provider::OpenAi if access.upstream == Upstream::Compatible => {
            bail!("Realtime talks to OpenAI itself. With your own server, use Speech mode.")
        }
        Provider::OpenAi => {
            let body = json!({
                "expires_after": {"anchor": "created_at", "seconds": 600},
                "session": {"type": "realtime", "model": model, "audio": {"output": {"voice": voice}}},
            });
            send(access.name(p), access.request(p, Method::POST, "/v1/realtime/client_secrets").json(&body)).await?
        }
        Provider::Gemini => {
            let now = chrono::Utc::now();
            let body = json!({
                "uses": 1,
                "expireTime": (now + chrono::Duration::minutes(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                "newSessionExpireTime": (now + chrono::Duration::minutes(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            });
            send(access.name(p), access.request(p, Method::POST, "/v1alpha/auth_tokens").json(&body)).await?
        }
    };
    let field = match p {
        Provider::OpenAi => "value",
        Provider::Gemini => "name",
    };
    v[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("{} sent no session credential.", p.name()))
}

/// Which providers have a key here, with their default models, and that Gemini realtime calls can use Google Search.
/// `OpenAI` on a computer of the user's own also says its `server`: the saved compatible one, or `""` for `OpenAI`
/// itself. A cloud computer's keeper sends its key to `OpenAI` only, so it has no `server` to choose.
pub fn status(store: &Store) -> Result<Value> {
    let providers = Provider::ALL
        .iter()
        .map(|&p| {
            let defaults = defaults(store, p);
            let mut entry =
                json!({"provider": p.id(), "configured": keys::configured(store, p)?, "defaults": defaults});
            if p == Provider::OpenAi && !is_managed(store) {
                entry["server"] = json!(server::saved(store).unwrap_or_default());
            }
            Ok(entry)
        })
        .collect::<Result<Vec<Value>>>()?;
    Ok(json!({"providers": providers, "googleSearch": true}))
}

/// Checks `key` where it is about to be used: one credential mint at the provider, or the compatible server's
/// model list (it mints no Realtime credentials).
async fn check(store: &Store, p: Provider, access: &Access) -> Result<()> {
    if access.upstream == Upstream::Compatible {
        send(access.name(p), access.request(p, Method::GET, "/v1/models")).await?;
        return Ok(());
    }
    let voice = match p {
        Provider::OpenAi => "marin",
        Provider::Gemini => "Kore",
    };
    mint(p, access, &defaults(store, p).realtime, voice).await.map(drop)
}

/// Checks the key where it will be used (`check`), then keeps it. An empty key removes it.
pub async fn set_key(store: &Store, p: Provider, key: &str) -> Result<Value> {
    let key = key.trim();
    if !key.is_empty() {
        let server = server::saved(store).filter(|_| !is_managed(store));
        check(store, p, &Access::direct(p, key, server)).await?;
    }
    keys::save(store, p, key)?;
    if !key.is_empty() {
        // A new key may see newer models; the daily refresh would only get there tomorrow.
        let _ = models(store, p).await;
    }
    status(store)
}

/// Points the `OpenAI` engine's Speech mode at an OpenAI-compatible server (`url`), or back at `OpenAI` (blank).
/// A saved key is checked with the new server first, so a wrong address fails here and not in a call. Going back
/// to `OpenAI` checks nothing and deletes the key saved with the server: it may be one only the server took, so it
/// must not hold the address and never goes to `OpenAI` (the user adds an `OpenAI` key again).
pub async fn set_server(store: &Store, p: Provider, url: &str) -> Result<Value> {
    if p != Provider::OpenAi {
        return Err(Refused::error("unsupported", "Only the OpenAI engine can use another server."));
    }
    if is_managed(store) {
        return Err(Refused::error("unsupported", "A cloud computer's OpenAI key works with OpenAI only."));
    }
    let url = server::parse(url)?;
    if url.is_some()
        && let Some(key) = keys::own(store, p)?
    {
        check(store, p, &Access::direct(p, &key, url.clone())).await.map_err(|e| {
            if matches!(category(&e), "timeout" | "unreachable") {
                return Refused::error("unreachable", e.to_string());
            }
            let why = e.to_string();
            Refused::error(
                "refused",
                format!(
                    "The saved key doesn't work with this server ({}). Remove the key, save the server, then add the server's key.",
                    why.trim_end_matches('.')
                ),
            )
        })?;
    }
    if url.is_none() && server::saved(store).is_some() {
        // Only a key that is there: deleting none would open the vault for nothing.
        if keys::own(store, p)?.is_some() {
            keys::save(store, p, "")?;
        }
        store.kv_delete(&defaults_key(p))?;
    }
    server::save(store, url.as_deref())?;
    if url.is_some() {
        // The other server has its own models; the defaults follow it now instead of tomorrow.
        let _ = models(store, p).await;
    }
    status(store)
}

/// A credential for a call starting now.
pub async fn session(store: &Store, p: Provider, model: &str, voice: &str) -> Result<Value> {
    let access = keys::access(store, p)?;
    Ok(json!({"credential": mint(p, &access, checked(model)?, checked(voice)?).await?}))
}

/// Models the key can use, from the provider's own list: realtime (conversation),
/// transcribe (speech to text) and speech (text to speech).
pub async fn models(store: &Store, p: Provider) -> Result<Value> {
    Ok(read_models(store, p).await?.answer)
}

/// What a provider's model list came to.
struct Listed {
    /// `voiceModels`' answer.
    answer: Value,
    /// Google's live models left out of it because the list doesn't say how they are used (`unsaid`).
    left_out: Vec<String>,
}

async fn read_models(store: &Store, p: Provider) -> Result<Listed> {
    let access = keys::access(store, p)?;
    let mut left_out = Vec::new();
    let entries: Vec<Model> = match p {
        Provider::OpenAi => {
            let v = send(access.name(p), access.request(p, Method::GET, "/v1/models")).await?;
            v["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    let id = m["id"].as_str()?;
                    Some(Model {
                        id: id.to_owned(),
                        live: id.contains("realtime"),
                        generate: true,
                        created: m["created"].as_i64(),
                    })
                })
                .collect()
        }
        Provider::Gemini => {
            let v = send(access.name(p), access.request(p, Method::GET, "/v1beta/models?pageSize=1000")).await?;
            let listed = v["models"].as_array().map(Vec::as_slice).unwrap_or_default();
            left_out = unsaid(listed);
            listed.iter().filter_map(gemini_model).collect()
        }
    };
    let (realtime, transcribe, speech) = classify(p, &entries);
    let fallback = p.fallback();
    let mut defaults = Defaults {
        realtime: newest(p, &entries, &realtime).unwrap_or(fallback.realtime),
        transcribe: newest(p, &entries, &transcribe).unwrap_or(fallback.transcribe),
        speech: newest(p, &entries, &speech).unwrap_or(fallback.speech),
    };
    let (realtime, transcribe, speech) = if access.upstream == Upstream::Compatible {
        // A server of the user's own names its models as it likes (`whisper-large-v3`, `kokoro`): any of them can
        // do either Speech job, the first by default where the names don't say. It has no Realtime.
        let all: Vec<String> = entries.into_iter().map(|m| m.id).collect();
        if let Some(first) = all.first() {
            if transcribe.is_empty() {
                defaults.transcribe.clone_from(first);
            }
            if speech.is_empty() {
                defaults.speech.clone_from(first);
            }
        }
        (Vec::new(), all.clone(), all)
    } else {
        (realtime, transcribe, speech)
    };
    store.kv_set(&defaults_key(p), &serde_json::to_string(&defaults)?)?;
    let answer = json!({"models": realtime, "transcribe": transcribe, "speech": speech, "defaults": defaults});
    Ok(Listed { answer, left_out })
}

/// The provider's current model among `ids`, skipping dated snapshots and previews.
/// `OpenAI` dates every model (`created`): its latest generation is whatever came out within a
/// few months of the newest release, and in it the full model beats `mini` (`gpt-realtime-2.1`
/// over `gpt-realtime-2.1-mini`, yet `gpt-4o-mini-tts` over the older `tts-1`). Gemini's names
/// carry the version (`gemini-3.8-flash`); within one version the full, plain name wins
/// (`-flash` over `-flash-lite`, `-live` over `-live-extended-thinking`).
fn newest(p: Provider, models: &[Model], ids: &[String]) -> Option<String> {
    const GENERATION: i64 = 120 * 24 * 60 * 60;
    let lesser = |id: &str| ["mini", "lite"].iter().any(|w| id.contains(w));
    let pinned = |id: &str| {
        ["preview", "exp", "latest"].iter().any(|w| id.contains(w))
            || id
                .split('-')
                .any(|part| part.len() == 4 && part.starts_with("20") && part.bytes().all(|c| c.is_ascii_digit()))
    };
    let version = |id: &str| -> Vec<u32> {
        id.split('-')
            .find(|part| {
                part.starts_with(|c: char| c.is_ascii_digit()) && part.split('.').all(|n| n.parse::<u32>().is_ok())
            })
            .map(|v| v.split('.').filter_map(|n| n.parse().ok()).collect())
            .unwrap_or_default()
    };
    let created = |id: &str| models.iter().find(|m| m.id == id).and_then(|m| m.created).unwrap_or(0);
    let stable: Vec<&String> = ids.iter().filter(|id| !pinned(id)).collect();
    let pool = if stable.is_empty() { ids.iter().collect() } else { stable };
    match p {
        Provider::OpenAi => {
            let latest = pool.iter().map(|id| created(id)).max()?;
            pool.into_iter()
                .filter(|id| created(id) >= latest - GENERATION)
                .max_by_key(|id| (!lesser(id), created(id)))
                .cloned()
        }
        Provider::Gemini => pool
            .into_iter()
            .max_by(|a, b| (version(a), !lesser(a)).cmp(&(version(b), !lesser(b))).then_with(|| b.len().cmp(&a.len())))
            .cloned(),
    }
}

struct Model {
    id: String,
    /// Holds a live conversation (`OpenAI` `realtime`, Gemini `bidiGenerateContent`).
    live: bool,
    generate: bool,
    /// When `OpenAI` released it (Unix seconds); Gemini's list has no date.
    created: Option<i64>,
}

/// Models Google lists without `supportedGenerationMethods` whose docs say they hold a `BidiGenerateContent` call
/// (#1550).
const GEMINI_LIVE_UNSAID: [&str; 1] = ["gemini-live-1"];
/// Models listed the same way that only speak the Live Interactions API, which calls don't use.
const GEMINI_OTHER_API: [&str; 1] = ["gemini-live-duplex-1"];

/// Gemini's live models in `entries` that Google lists without their methods and Codync doesn't know: a call may be
/// able to use them, so each belongs in one of the two lists above.
fn unsaid(entries: &[Value]) -> Vec<String> {
    let known = |id: &str| GEMINI_LIVE_UNSAID.contains(&id) || GEMINI_OTHER_API.contains(&id);
    let bare = entries.iter().filter(|m| m["supportedGenerationMethods"].is_null());
    bare.filter_map(|m| m["name"].as_str()?.strip_prefix("models/"))
        .filter(|id| id.starts_with("gemini") && id.contains("live") && !known(id))
        .map(str::to_owned)
        .collect()
}

/// One entry of Google's model list.
fn gemini_model(entry: &Value) -> Option<Model> {
    let id = entry["name"].as_str()?.trim_start_matches("models/").to_owned();
    let methods = entry["supportedGenerationMethods"].as_array();
    let can = |method: &str| methods.is_some_and(|m| m.iter().any(|x| x == method));
    let live = can("bidiGenerateContent") || (methods.is_none() && GEMINI_LIVE_UNSAID.contains(&id.as_str()));
    Some(Model { live, generate: can("generateContent"), id, created: None })
}

/// Sorts a provider's model list into what each voice mode can use. Translation,
/// diarization and live-transcription models can't serve either mode.
fn classify(p: Provider, models: &[Model]) -> (Vec<String>, Vec<String>, Vec<String>) {
    let has = |id: &str, words: &[&str]| words.iter().any(|w| id.contains(w));
    let pick = |f: &dyn Fn(&Model) -> bool| {
        let mut ids: Vec<String> = models.iter().filter(|m| f(m)).map(|m| m.id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    };
    let realtime = pick(&|m| m.live && !has(&m.id, &["translate", "whisper", "transcribe", "tts"]));
    let (transcribe, speech) = match p {
        Provider::OpenAi => (
            pick(&|m| {
                (m.id.contains("transcribe") || m.id == "whisper-1") && !has(&m.id, &["diarize", "live", "realtime"])
            }),
            pick(&|m| m.id.contains("tts")),
        ),
        Provider::Gemini => (
            pick(&|m| {
                m.generate
                    && m.id.starts_with("gemini")
                    && m.id.contains("flash")
                    && !has(&m.id, &["tts", "live", "image", "embedding", "native-audio", "translate"])
            }),
            pick(&|m| m.generate && m.id.contains("tts")),
        ),
    };
    (realtime, transcribe, speech)
}

/// Names a speaker is likely to say that speech-to-text would otherwise misspell: the app and
/// the bots on this computer.
fn spoken_names(store: &Store) -> Vec<String> {
    let mut names = vec!["Codync".to_owned()];
    for bot in store.bots().unwrap_or_default() {
        if !bot.deleted && bot.config.conversation.is_none() && !names.contains(&bot.config.name) {
            names.push(bot.config.name);
        }
    }
    names.truncate(50);
    names
}

// interface-text-ok: the speech model reads it
fn names_hint(names: &[String]) -> String {
    format!("Names that may come up: {}.", names.join(", "))
}

/// Speech to text for one utterance (`audio`: base64 WAV, 16 kHz mono).
pub async fn transcribe(store: &Store, p: Provider, model: &str, audio: &str) -> Result<Value> {
    let access = keys::access(store, p)?;
    let model = checked(model)?;
    let wav = STANDARD.decode(audio).map_err(|_| anyhow!("audio must be base64"))?;
    let names = spoken_names(store);
    let text = match p {
        Provider::OpenAi => {
            let boundary = format!("maneki-{}", uuid::Uuid::new_v4().simple());
            let mut body = Vec::with_capacity(wav.len() + 512);
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n").as_bytes(),
            );
            // Keeps Traditional Chinese from coming back Simplified, and code terms intact.
            let mut field = |name: &str, value: &str| {
                body.extend_from_slice(
                    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                        .as_bytes(),
                );
            };
            // interface-text-ok: the transcription model reads it
            field("prompt", &format!("{TRANSCRIBE_HINT} {}", names_hint(&names)));
            // Only gpt-transcribe takes keywords; the older models reject the field.
            if model.starts_with("gpt-transcribe") {
                for name in &names {
                    field("keywords[]", name);
                }
            }
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(&wav);
            body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            let req = access
                .request(p, Method::POST, "/v1/audio/transcriptions")
                .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                .body(body);
            send(access.name(p), req).await?["text"].as_str().unwrap_or_default().to_owned()
        }
        Provider::Gemini => {
            let body = json!({"contents": [{"parts": [
                // interface-text-ok: the speech model reads it
                {"text": format!("Transcribe this audio exactly as spoken. {TRANSCRIBE_HINT} {} Reply with the transcript only; reply with nothing if there is no speech.", names_hint(&names))},
                {"inlineData": {"mimeType": "audio/wav", "data": audio}},
            ]}]});
            let req = gemini_generate(&access, model).timeout(TRANSCRIBE_TIMEOUT).json(&body);
            let v = send(access.name(p), req).await?;
            v["candidates"][0]["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect::<String>()
        }
    };
    Ok(json!({"text": text.trim()}))
}

/// Text to speech for one stretch of a reply: `{audio: base64, format: "aac" | "wav"}`.
pub async fn speak(store: &Store, p: Provider, model: &str, voice: &str, text: &str) -> Result<Value> {
    let access = keys::access(store, p)?;
    let (model, voice) = (checked(model)?, checked(voice)?);
    if text.trim().is_empty() || text.len() > 4000 {
        bail!("text must be 1–4000 bytes");
    }
    match p {
        Provider::OpenAi => {
            // A compatible server answers WAV, so it needs no AAC encoder; every client plays both.
            let format = if access.upstream == Upstream::Compatible { "wav" } else { "aac" };
            let body = json!({"model": model, "voice": voice, "input": text, "response_format": format});
            let req = access.request(p, Method::POST, "/v1/audio/speech").json(&body).timeout(GENERATE_TIMEOUT);
            let audio = answer(access.name(p), req).await?;
            Ok(json!({"audio": STANDARD.encode(audio), "format": format}))
        }
        Provider::Gemini => {
            let body = json!({
                "contents": [{"parts": [{"text": text}]}],
                "generationConfig": {
                    "responseModalities": ["AUDIO"],
                    "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}},
                },
            });
            let v = send(access.name(p), gemini_generate(&access, model).json(&body)).await?;
            let pcm = v["candidates"][0]["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|part| part["inlineData"]["data"].as_str())
                .ok_or_else(|| anyhow!("{} sent no audio.", p.name()))?;
            let pcm = STANDARD.decode(pcm).map_err(|_| anyhow!("{} sent unreadable audio.", p.name()))?;
            Ok(json!({"audio": STANDARD.encode(wav(&pcm, 24_000)), "format": "wav"}))
        }
    }
}

fn gemini_generate(access: &Access, model: &str) -> reqwest::RequestBuilder {
    access
        .request(Provider::Gemini, Method::POST, &format!("/v1beta/models/{model}:generateContent"))
        .timeout(GENERATE_TIMEOUT)
}

/// 16-bit mono PCM wrapped in a WAV header (Gemini speech is raw PCM).
fn wav(pcm: &[u8], rate: u32) -> Vec<u8> {
    let len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}
