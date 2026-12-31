//! A phone scanning a computer that isn't in an account (docs/plans/optional-sign-in.md): the computer confirms in
//! the desktop app, `maneki-host pair` or `maneki-host access` before the phone gets in, and says
//! whether it joins the phone's account. Without joining, the phone connects only over Wi-Fi or Tailscale. A paired
//! phone adding the computer to its account later asks the same way. Both screens show the same 6-digit code
//! ([`crate::remote::crypto::pair_check_code`]).

use super::certificate::Certified;
use super::{crypto, owner};
use crate::LockExt;
use crate::hub::Hub;
use crate::store::now_ms;
use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;

/// What this computer said to a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Let it in, and join its account.
    Join,
    /// Let it in; this computer stays out of an account, so the phone connects only over Wi-Fi or Tailscale.
    PhoneOnly,
    Decline,
}

impl Answer {
    /// The `decidePairing` body that gives this answer to `request_id`.
    pub fn body(self, request_id: &Value) -> Value {
        match self {
            Self::Join => json!({"requestId": request_id, "approve": true, "join": true}),
            Self::PhoneOnly => json!({"requestId": request_id, "approve": true, "join": false}),
            Self::Decline => json!({"requestId": request_id, "approve": false}),
        }
    }
}

/// What this computer is asked about one phone.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub device_name: String,
    pub platform: String,
    pub email: Option<String>,
    pub code: String,
    /// The phone is signed in and the Codync cloud is on, so this computer can join its account.
    pub can_join: bool,
    /// It can stay out of an account: not when the phone came over the Codync relay, which it couldn't use afterwards.
    pub phone_only: bool,
    /// The phones that lose access if it joins.
    pub removes: Vec<String>,
}

impl Question {
    /// The phone with `key`, signed in to `account` if it has one. The caller says which answers it may get.
    pub fn about(hub: &Hub, key: &str, device_name: &str, platform: &str, account: Option<&Certified>) -> Result<Self> {
        Ok(Self {
            device_name: device_name.to_owned(),
            platform: platform.to_owned(),
            email: account.and_then(|a| a.email.clone()),
            code: crypto::pair_check_code(&crypto::unb64_n::<32>(key)?, &hub.identity.sign_pub()),
            can_join: false,
            phone_only: false,
            removes: account.map_or_else(Vec::new, |a| owner::removed_by_joining(hub, &a.user_id, key)),
        })
    }
}

/// How long the computer has to answer: inside the 2 minutes the relay keeps a pairing socket open, so an
/// answer still reaches the phone, which waits longer.
pub const ASK_FOR: Duration = Duration::from_secs(90);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    #[serde(rename = "requestId")]
    id: String,
    #[serde(flatten)]
    question: Question,
    expires_at: i64,
    #[serde(skip)]
    answer: Option<oneshot::Sender<Answer>>,
}

/// The phones waiting for this computer's answer (memory only: a restart declines them).
#[derive(Default)]
pub struct PairingRequests(Mutex<Vec<Pending>>);

impl PairingRequests {
    pub fn json(&self) -> Vec<Value> {
        self.0.locked().iter().map(|p| json!(p)).collect()
    }
}

/// Asks this computer about a phone; [`Answer::Decline`] when it says no or nobody answers in time. Dropping the
/// future (the phone left) withdraws the question.
pub async fn ask(hub: &Hub, question: Question) -> Answer {
    let (tx, rx) = oneshot::channel();
    let id = uuid::Uuid::new_v4().to_string();
    hub.pairing_requests.0.locked().push(Pending {
        id: id.clone(),
        question,
        expires_at: now_ms() + i64::try_from(ASK_FOR.as_millis()).unwrap_or(i64::MAX),
        answer: Some(tx),
    });
    emit(hub);
    let _withdraw = Withdraw { hub, id };
    tokio::time::timeout(ASK_FOR, rx).await.ok().and_then(Result::ok).unwrap_or(Answer::Decline)
}

/// Takes a question off every screen once it is answered, unanswered, or the phone is gone.
struct Withdraw<'a> {
    hub: &'a Hub,
    id: String,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        self.hub.pairing_requests.0.locked().retain(|p| p.id != self.id);
        emit(self.hub);
    }
}

/// `decidePairing`: this computer's answer to one request. `join` says whether it joins the phone's account; left
/// out, it joins when it can.
pub fn decide(hub: &Hub, id: &str, approve: bool, join: Option<bool>) -> Result<()> {
    let mut requests = hub.pairing_requests.0.locked();
    let gone = || anyhow!("That request is gone. Scan the code again on the phone.");
    let request = requests.iter_mut().find(|p| p.id == id).ok_or_else(gone)?;
    let answer = match (approve, join.unwrap_or(request.question.can_join)) {
        (false, _) => Answer::Decline,
        (true, true) if request.question.can_join => Answer::Join,
        (true, false) if request.question.phone_only => Answer::PhoneOnly,
        (true, true) => bail!("This computer can't join that phone's account."),
        (true, false) => bail!("This phone can only connect if the computer joins its account."),
    };
    let _ = request.answer.take().ok_or_else(gone)?.send(answer);
    Ok(())
}

fn emit(hub: &Hub) {
    let _ = hub.events.send(json!({"type": "pairingRequests", "requests": hub.pairing_requests.json()}));
}
