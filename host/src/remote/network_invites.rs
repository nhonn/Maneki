//! *Add to the network* for a cloud computer: the same invite a computer managed over SSH gets, handed over through the
//! Codync cloud instead of a tunnel. This computer, in the network, seals the invite (and the network's connector) to
//! the cloud computer's box key (`crypto::seal_invite`) and sends it (`POST /v1/host/network-invites`); the cloud
//! computer finds it in its state, opens it, joins, and says how it went. The cloud carries it and can't read it, and
//! the invite is never logged.

use super::cloud;
use super::crypto;
use crate::analytics::{self, NetworkStage};
use crate::hub::Hub;
use anyhow::{Context, Result};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

/// An invite waiting for this computer, sealed to its box key.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    invite_id: String,
    sealed: String,
}

/// What a sealed invite holds.
#[derive(Serialize, Deserialize)]
struct Inside {
    invite: String,
    connector: String,
}

/// How an invite went, as the cloud takes it.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Joined,
    /// This computer was in that network already.
    Already,
    Failed,
}

/// `networkInviteCloud`: puts the cloud computer `computer` (its id and box key, as the account lists it) in this
/// computer's `network`, as `networkInvite` + `networkJoin` there do for a computer managed over SSH.
/// `provider`: who runs it, for the warning before its bots get access here (`network::cloud`).
pub async fn send(
    hub: &Arc<Hub>,
    network: Option<&str>,
    computer: &str,
    box_key: &str,
    provider: Option<&str>,
) -> Result<Value> {
    let made = crate::network::invite_for_cloud(hub, network, provider.map(str::to_owned))?;
    let cid: [u8; 16] = crypto::unb64_n(computer).context("not a computer id")?;
    let sealed = seal(&cid, &crypto::unb64(box_key).context("not a box key")?, made.invite, made.connector)?;
    let body = json!({"computerId": computer, "network": made.network, "sealed": sealed});
    let sent =
        cloud::call(hub, &cloud::codync_url(hub)?, Method::POST, "/v1/host/network-invites", Some(&body)).await?;
    Ok(json!({"sent": sent["sent"]}))
}

fn seal(cid: &[u8; 16], box_pub: &[u8], invite: String, connector: String) -> Result<String> {
    crypto::seal_invite(cid, box_pub, &serde_json::to_vec(&Inside { invite, connector })?)
}

/// Opens an invite sealed to this computer (`box_key`, `cid`).
fn open(box_key: &crypto::KemSecret, cid: &[u8; 16], sealed: &str) -> Result<Inside> {
    let plain = crypto::open_invite(box_key, cid, sealed)?;
    serde_json::from_slice(&plain).context("the sealed invite isn't one")
}

/// The invites the cloud holds for this cloud computer: each opened and joined, and its outcome sent back (a failed
/// one is dropped there, so it can be sent again).
pub async fn take(hub: &Arc<Hub>, base: &str, waiting: Vec<Waiting>) {
    for w in waiting {
        let outcome = match join(hub, &w.sealed).await {
            Ok(outcome) => outcome,
            Err(e) => {
                // Never the invite: the error says which step failed.
                tracing::warn!(
                    error = format!("{e:#}"),
                    invite_id = w.invite_id,
                    "couldn't join a network with a sealed invite"
                );
                analytics::network_failed(hub, NetworkStage::CloudInvite);
                Outcome::Failed
            }
        };
        let path = format!("/v1/host/network-invites/{}", w.invite_id);
        if let Err(e) = cloud::call(hub, base, Method::POST, &path, Some(&json!({"outcome": outcome}))).await {
            tracing::warn!(error = format!("{e:#}"), invite_id = w.invite_id, "couldn't say how a network invite went");
        }
    }
}

async fn join(hub: &Arc<Hub>, sealed: &str) -> Result<Outcome> {
    let inside = open(&hub.identity.box_secret, &hub.identity.cid_raw(), sealed)?;
    let network = maneki_network::read_invite(&inside.invite)?.network;
    if crate::network::is_in(hub, &network) {
        return Ok(Outcome::Already);
    }
    crate::network::join(hub, &inside.invite, None, None, Some(&inside.connector)).await?;
    analytics::network_joined_by_cloud(hub);
    Ok(Outcome::Joined)
}
