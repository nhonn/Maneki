//! The end-to-end encrypted channel between a device and this host (spec §6.1–§6.6,
//! §9.5), independent of how it travels: a direct WebSocket (`GET /channel`, served
//! here) or a relay link (the relay client feeds a [`Transport`] per link).
//!
//! Flow: `hello` → checks (cheap first) → `welcome` → encrypted frames carrying the
//! inner RPC: requests run through [`api::dispatch`] (responses may come back out of
//! order), `sub` streams events or a setup terminal, `cancel` ends either.
//! The device's authorization is re-checked on every request, whenever the device
//! table changes and when its lease runs out; a revoked device is closed at once.

mod pairing;
mod subscriptions;

use crate::LockExt;
use crate::api;
use crate::api::devices::{self, Caller, RejectCode};
use crate::hub::Hub;
use crate::remote::crypto::{self, FrameError, Opener, Sealer};
use crate::store::{Device, DeviceAccount, DeviceSource, Scope, now_ms};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until, timeout};

/// Largest WebSocket message accepted (and the Cloudflare limit); 256 KiB chunks fit.
pub const MAX_WS_MESSAGE: usize = 1 << 20;
/// Largest reassembled authorized device → host message (5 MiB icon + base64/JSON).
const MAX_INBOUND: usize = 8 << 20;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Channel keys are replaced (close `4011`) after this long.
const MAX_AGE: Duration = Duration::from_hours(24);
/// A pairing channel only lives long enough to redeem its code.
const PAIRING_MAX_AGE: Duration = Duration::from_mins(2);
const DIRECT_PING: Duration = Duration::from_secs(15);
const MAX_REQUESTS: usize = 32;
const MAX_SUBS: usize = 4;

/// WebSocket close codes (§7.6).
mod close {
    pub const NORMAL: u16 = 1000;
    pub const TIMEOUT: u16 = 1011;
    pub const UNAUTHORIZED: u16 = 4001;
    pub const PROTOCOL: u16 = 4002;
    pub const REKEY: u16 = 4011;
    pub const TOO_LARGE: u16 = 4013;
    pub const PAIRED: u16 = 4100;
    pub const PAIRING_EXPIRED: u16 = 4410;
}

/// Something to put on the wire.
#[derive(Debug)]
pub enum Out {
    /// A plaintext channel message (`welcome`, `reject`, `f`).
    Msg(Value),
    /// Close with this code and reason; nothing follows.
    Close(u16, &'static str),
}

/// One channel's wire, whatever carries it. `incoming` yields the device's channel
/// messages (`Value::Null` for anything that isn't a JSON text message) and ends when
/// the device is gone.
pub struct Transport {
    pub incoming: mpsc::Receiver<Value>,
    pub outgoing: mpsc::Sender<Out>,
}

pub enum ChannelKind {
    Direct {
        peer: IpAddr,
    },
    /// A relay link, with what the relay's `open` said about it.
    Relay {
        link: String,
        dk: String,
        pair: bool,
    },
}

impl ChannelKind {
    /// Where pairing attempts are counted from.
    fn source(&self) -> String {
        match self {
            Self::Direct { peer } => peer.to_canonical().to_string(),
            Self::Relay { link, .. } => format!("link:{link}"),
        }
    }
}

/// Serves `GET /channel` after the WebSocket upgrade.
pub async fn serve_direct(hub: Arc<Hub>, socket: WebSocket, peer: IpAddr) {
    let (mut sink, mut stream) = socket.split();
    let (in_tx, incoming) = mpsc::channel(64);
    let (outgoing, mut out_rx) = mpsc::channel::<Out>(64);
    let reader = tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            let v = match msg {
                Message::Text(t) => serde_json::from_str(t.as_str()).unwrap_or(Value::Null),
                Message::Binary(_) => Value::Null,
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if in_tx.send(v).await.is_err() {
                break;
            }
        }
    });
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(DIRECT_PING);
        ping.tick().await;
        loop {
            tokio::select! {
                out = out_rx.recv() => {
                    let msg = match out {
                        Some(Out::Msg(v)) => Message::Text(v.to_string().into()),
                        Some(Out::Close(code, reason)) => Message::Close(Some(CloseFrame { code, reason: reason.into() })),
                        None => Message::Close(None),
                    };
                    let last = matches!(msg, Message::Close(_));
                    if sink.send(msg).await.is_err() || last {
                        break;
                    }
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(axum::body::Bytes::new())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    run(hub, Transport { incoming, outgoing }, ChannelKind::Direct { peer }).await;
    let _ = writer.await;
    reader.abort();
}

/// What the encrypted part of the channel sends: inner messages get sealed, the rest passes.
enum ToDevice {
    Inner(Value),
    Plain(Value),
    Close(u16, &'static str),
}

/// Owns the host → device counter: seals inner messages in order, stops at the first close.
async fn write_frames(mut sealer: Sealer, mut rx: mpsc::Receiver<ToDevice>, out: mpsc::Sender<Out>) {
    while let Some(msg) = rx.recv().await {
        let sent = match msg {
            ToDevice::Plain(v) => out.send(Out::Msg(v)).await.is_ok(),
            ToDevice::Close(code, reason) => {
                let _ = out.send(Out::Close(code, reason)).await;
                return;
            }
            ToDevice::Inner(v) => {
                let Some(frames) = sealer.seal(v.to_string().as_bytes()) else {
                    let _ = out.send(Out::Close(close::REKEY, "rekey")).await;
                    return;
                };
                let mut ok = true;
                for f in frames {
                    ok = ok && out.send(Out::Msg(f)).await.is_ok();
                }
                ok
            }
        };
        if !sent {
            return;
        }
    }
}

/// Runs one channel to its end.
pub async fn run(hub: Arc<Hub>, t: Transport, kind: ChannelKind) {
    let Transport { mut incoming, outgoing } = t;
    let Some(hs) = handshake(&hub, &mut incoming, &outgoing, &kind).await else { return };
    let (tx, rx) = mpsc::channel(256);
    let mut writer = tokio::spawn(write_frames(Sealer::new(hs.keys.h2d), rx, outgoing));
    let mut ch = Channel {
        hub,
        tx,
        jobs: Arc::default(),
        key: hs.key,
        caller: Arc::new(Caller::Local),
        lease: None,
        online: None,
        relayed: matches!(kind, ChannelKind::Relay { .. }),
    };
    let opener = Opener::new(hs.keys.d2h, if hs.device.is_some() { MAX_INBOUND } else { 1 << 20 });
    let (code, reason) = if let Some(d) = hs.device {
        ch.set_device(&d);
        ch.serve(&mut incoming, opener, &mut writer).await
    } else {
        ch.caller = Arc::new(Caller::Pairing { key: ch.key.clone() });
        ch.pair(&mut incoming, opener, &kind).await
    };
    for job in ch.jobs.locked().drain() {
        if let (_, Job::Sub(h)) = job {
            h.abort();
        }
    }
    let _ = ch.tx.send(ToDevice::Close(code, reason)).await;
    let hub = ch.hub.clone();
    drop(ch);
    // `serve` already took the writer's end when it stopped first; polling it again panics.
    if !writer.is_finished() {
        let _ = writer.await;
    }
    // Only now, with the answer and the `4100` handed to the transport: a relay publishes the
    // new ACL (offer gone) behind them on the same socket, so the pairing link isn't cut first.
    if code == close::PAIRED {
        hub.auth_changed();
    }
}

/// Why a `hello` got no `welcome` (`channel_handshake_failed.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeFailure {
    /// A `hello` of another handshake version: a phone or desktop app from before X-Wing.
    UnsupportedVersion,
    /// Missing or ill-sized `ek`, `n` or `sig`, or an `ek` that isn't an X-Wing key.
    Malformed,
    BadSignature,
}

impl HandshakeFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedVersion => "unsupported_version",
            Self::Malformed => "malformed",
            Self::BadSignature => "bad_signature",
        }
    }
}

struct Handshake {
    key: String,
    keys: crypto::Keys,
    /// `None` for a pairing channel.
    device: Option<Device>,
}

async fn send_reject(out: &mpsc::Sender<Out>, code: RejectCode) {
    let mut reject = json!({"t": "reject", "code": code, "message": code.message()});
    if code == RejectCode::UnsupportedVersion {
        // Unsigned, so only a hint: a client from before the X-Wing handshake can't read the
        // `hello` that names these, and a newer client tells "update this app" from "update the
        // computer" by them (a host from before them sends neither).
        reject["version"] = env!("CARGO_PKG_VERSION").into();
        reject["minApp"] = crate::compat::MIN_APP.into();
    }
    let _ = out.send(Out::Msg(reject)).await;
    let _ = out.send(Out::Close(code.close_code(), "rejected")).await;
}

async fn handshake(
    hub: &Hub,
    incoming: &mut mpsc::Receiver<Value>,
    out: &mpsc::Sender<Out>,
    kind: &ChannelKind,
) -> Option<Handshake> {
    let protocol_error = async || {
        let _ = out.send(Out::Close(close::PROTOCOL, "protocolError")).await;
    };
    let hello = match timeout(HANDSHAKE_TIMEOUT, incoming.recv()).await {
        Ok(Some(v)) => v,
        Ok(None) => return None,
        Err(_) => {
            // interface-text-ok: why a connection closed, for the log
            let _ = out.send(Out::Close(close::TIMEOUT, "no hello")).await;
            return None;
        }
    };
    let dk = hello["dk"].as_str().unwrap_or_default().to_owned();
    let Ok(dk_raw) = crypto::unb64_n::<32>(&dk) else {
        protocol_error().await;
        return None;
    };
    if hello["t"] != "hello" {
        protocol_error().await;
        return None;
    }
    if hello["v"] != crypto::HANDSHAKE_VERSION {
        crate::analytics::handshake_failed(hub, &dk, HandshakeFailure::UnsupportedVersion);
        send_reject(out, RejectCode::UnsupportedVersion).await;
        return None;
    }
    let pair = hello["pair"].as_bool().unwrap_or(false);
    if let ChannelKind::Relay { dk: open_dk, pair: open_pair, .. } = kind
        && (*open_dk != dk || *open_pair != pair)
    {
        protocol_error().await;
        return None;
    }
    // Authorization before any cryptography.
    let device = if pair {
        if !hub.pairing.locked().open() {
            send_reject(out, RejectCode::PairingClosed).await;
            return None;
        }
        None
    } else {
        match devices::authorize(hub, &dk) {
            Ok(d) => Some(d),
            Err(code) => {
                send_reject(out, code).await;
                return None;
            }
        }
    };
    let field = |k: &str| hello[k].as_str().unwrap_or_default();
    let (Ok(ek_d), Ok(n), Ok(sig)) =
        (crypto::unb64(field("ek")), crypto::unb64_n::<32>(field("n")), crypto::unb64_n::<64>(field("sig")))
    else {
        crate::analytics::handshake_failed(hub, &dk, HandshakeFailure::Malformed);
        protocol_error().await;
        return None;
    };
    let cid = hub.identity.cid_raw();
    if crypto::verify(&dk_raw, &crypto::hs1_input(&cid, &dk_raw, &ek_d, &n), &sig).is_err() {
        crate::analytics::handshake_failed(hub, &dk, HandshakeFailure::BadSignature);
        send_reject(out, RejectCode::BadSignature).await;
        return None;
    }
    // A signed `ek` that isn't an X-Wing key: a client that signs but can't build one.
    let Ok((ct, shared)) = crypto::kem_encapsulate(&ek_d) else {
        crate::analytics::handshake_failed(hub, &dk, HandshakeFailure::Malformed);
        protocol_error().await;
        return None;
    };
    let th = crypto::transcript_hash(&cid, &dk_raw, &ek_d, &n, &ct);
    let welcome = json!({"t": "welcome", "v": crypto::HANDSHAKE_VERSION, "ct": crypto::b64(&ct),
        "sig": crypto::b64(&hub.identity.sign(&th))});
    if out.send(Out::Msg(welcome)).await.is_err() {
        return None;
    }
    Some(Handshake { key: dk, keys: crypto::channel_keys(&shared, &th), device })
}

enum Job {
    Request,
    Sub(AbortHandle),
}

/// Marks a device connected while it has a live channel.
struct Online(Arc<Hub>, String);

impl Online {
    fn new(hub: Arc<Hub>, key: String, relayed: bool) -> Self {
        *hub.connected.locked().entry(key.clone()).or_default() += 1;
        if let Err(error) = hub.store.touch_device(&key) {
            tracing::warn!(error = format!("{error:#}"), "couldn't record when a device was last seen");
        }
        crate::analytics::phone_connected(&hub, &key, relayed);
        Self(hub, key)
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        let mut map = self.0.connected.locked();
        if let Some(n) = map.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.1);
            }
        }
    }
}

struct Channel {
    hub: Arc<Hub>,
    tx: mpsc::Sender<ToDevice>,
    jobs: Arc<Mutex<HashMap<u64, Job>>>,
    key: String,
    caller: Arc<Caller>,
    lease: Option<Instant>,
    online: Option<Online>,
    /// It came through a relay, not over Wi-Fi or Tailscale.
    relayed: bool,
}

type CloseWith = (u16, &'static str);

fn frame_close(e: &FrameError) -> CloseWith {
    match e {
        FrameError::Protocol => (close::PROTOCOL, "protocolError"),
        FrameError::TooLarge => (close::TOO_LARGE, "tooLarge"),
        FrameError::Rekey => (close::REKEY, "rekey"),
    }
}

fn err(id: u64, status: u16, message: &str) -> Value {
    json!({"id": id, "err": {"status": status, "message": message}})
}

impl Channel {
    fn set_device(&mut self, d: &Device) {
        self.caller = Arc::new(Caller::Device { key: d.key.clone(), scopes: d.scopes.clone() });
        self.lease = match (d.source, d.lease_until) {
            (DeviceSource::Account, Some(until)) => {
                let left = u64::try_from(until - now_ms()).unwrap_or(0) + 1;
                Some(Instant::now() + Duration::from_millis(left))
            }
            _ => None,
        };
    }

    async fn send(&self, v: Value) {
        let _ = self.tx.send(ToDevice::Inner(v)).await;
    }

    /// Re-checks the device; on failure sends `reject` and says how to close.
    async fn recheck(&mut self) -> Result<(), CloseWith> {
        match devices::authorize(&self.hub, &self.key) {
            Ok(d) => {
                self.set_device(&d);
                Ok(())
            }
            Err(code) => {
                // Gone from the table while connected: it was revoked.
                let code = if code == RejectCode::Unauthorized { RejectCode::Revoked } else { code };
                tracing::info!(device = self.key, ?code, "closing channel: device no longer authorized");
                Err(self.reject(code).await)
            }
        }
    }

    /// Sends `reject` (outside the channel's encryption) and says how to close.
    async fn reject(&self, code: RejectCode) -> CloseWith {
        let _ = self.tx.send(ToDevice::Plain(json!({"t": "reject", "code": code, "message": code.message()}))).await;
        (code.close_code(), if code == RejectCode::RateLimited { "rateLimited" } else { "rejected" })
    }

    async fn serve(
        &mut self,
        incoming: &mut mpsc::Receiver<Value>,
        mut opener: Opener,
        writer: &mut tokio::task::JoinHandle<()>,
    ) -> CloseWith {
        let mut auth = self.hub.auth.subscribe();
        // A new relay address (or the relay on or off) reaches phones only in `hello`: reconnecting
        // reads it again, over this route or the old relay while it is still up (`relay::MOVE_GRACE`).
        let mut cloud = self.hub.cloud.config.subscribe();
        let mut account = self.hub.cloud.account_changed.subscribe();
        let rekey_at = Instant::now() + MAX_AGE;
        loop {
            let lease = self.lease;
            tokio::select! {
                msg = incoming.recv() => {
                    let Some(msg) = msg else { return (close::NORMAL, "") };
                    let message = match opener.open(&msg) {
                        Ok(m) => m,
                        Err(e) => return frame_close(&e),
                    };
                    if self.online.is_none() {
                        self.online = Some(Online::new(self.hub.clone(), self.key.clone(), self.relayed));
                    }
                    if let Some(bytes) = message
                        && let Err(close) = self.handle(&bytes).await
                    {
                        return close;
                    }
                }
                changed = auth.changed() => {
                    if changed.is_err() {
                        return (close::NORMAL, "");
                    }
                    if let Err(close) = self.recheck().await {
                        return close;
                    }
                }
                () = sleep_until(lease.unwrap_or(rekey_at)), if lease.is_some() => {
                    if let Err(close) = self.recheck().await {
                        return close;
                    }
                }
                () = sleep_until(rekey_at) => return (close::REKEY, "rekey"),
                _ = cloud.changed() => return (close::REKEY, "relay"),
                _ = account.changed() => return (close::REKEY, "account"),
                _ = &mut *writer => return (close::NORMAL, ""),
            }
        }
    }

    /// One inner message from an authorized device.
    async fn handle(&mut self, bytes: &[u8]) -> Result<(), CloseWith> {
        let protocol = (close::PROTOCOL, "protocolError");
        let v: Value = serde_json::from_slice(bytes).map_err(|_| protocol)?;
        let id = v["id"].as_u64().filter(|id| u32::try_from(*id).is_ok()).ok_or(protocol)?;
        if v["cancel"] == true {
            self.cancel(id).await;
            return Ok(());
        }
        if self.jobs.locked().contains_key(&id) {
            self.send(err(id, 400, "that id is already in use")).await;
            return Ok(());
        }
        // Every request re-checks the device (revocation, lease) before it runs.
        self.recheck().await?;
        if let Some(kind) = v["sub"].as_str() {
            self.subscribe(id, kind, &v["b"]).await;
        } else if let Some(method) = v["m"].as_str() {
            self.request(id, method.to_owned(), v["b"].clone()).await;
        } else {
            return Err(protocol);
        }
        Ok(())
    }

    fn count(&self, subs: bool) -> usize {
        self.jobs.locked().values().filter(|j| matches!(j, Job::Sub(_)) == subs).count()
    }

    async fn request(&self, id: u64, method: String, b: Value) {
        if self.count(false) >= MAX_REQUESTS {
            self.send(err(id, 429, "too many requests in flight")).await;
            return;
        }
        self.jobs.locked().insert(id, Job::Request);
        let (hub, caller, jobs, tx) = (self.hub.clone(), self.caller.clone(), self.jobs.clone(), self.tx.clone());
        tokio::spawn(async move {
            let reply = match api::dispatch(&hub, &caller, &method, b).await {
                Ok(ok) => json!({"id": id, "ok": ok}),
                Err(e) => {
                    let (status, message) = api::error_status(&e);
                    err(id, status.as_u16(), &message)
                }
            };
            // Cancelled: the work is done (never aborted midway), the answer is dropped.
            if jobs.locked().remove(&id).is_some() {
                let _ = tx.send(ToDevice::Inner(reply)).await;
            }
        });
    }

    async fn cancel(&self, id: u64) {
        let job = self.jobs.locked().remove(&id);
        if let Some(Job::Sub(h)) = job {
            h.abort();
            self.send(json!({"id": id, "end": true})).await;
        }
    }
}
