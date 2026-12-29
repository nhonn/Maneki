//! Requests belong to one host socket; none may outlive that connection.

use crate::Outbox;
use anyhow::{Result, anyhow};
use codync_screen_protocol::Request;
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::future::Future;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub(super) async fn serve<F, R>(
    sock: UnixStream,
    out: Outbox,
    mut outbox: mpsc::UnboundedReceiver<Value>,
    handle: F,
) -> Result<()>
where
    F: Fn(Request) -> R,
    R: Future<Output = Result<Value>> + Send + 'static,
{
    let (rd, mut wr) = sock.into_split();
    let mut writer = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            wr.write_all(format!("{msg}\n").as_bytes()).await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let mut requests = JoinSet::new();
    let mut lines = BufReader::new(rd).lines();
    let result = loop {
        tokio::select! {
            line = lines.next_line() => {
                let line = match line {
                    Ok(Some(line)) => line,
                    Ok(None) => break Ok(()),
                    Err(error) => break Err(error.into()),
                };
                dispatch(&line, &out, &handle, &mut requests);
            }
            Some(completed) = requests.join_next(), if !requests.is_empty() => {
                if let Err(error) = completed { tracing::warn!(%error, "screen request task failed"); }
            }
            completed = &mut writer => {
                break match completed {
                    Ok(Err(error)) => Err(error.into()),
                    Err(error) => Err(error.into()),
                    Ok(Ok(())) => Err(anyhow!("host writer disconnected")),
                };
            }
        }
    };
    requests.abort_all();
    loop {
        let completed = requests.join_next().await;
        if completed.is_none() {
            break;
        }
    }
    writer.abort();
    result
}

fn dispatch<F, R>(line: &str, out: &Outbox, handle: &F, requests: &mut JoinSet<()>)
where
    F: Fn(Request) -> R,
    R: Future<Output = Result<Value>> + Send + 'static,
{
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(id) = msg.get("id").cloned() else {
        return;
    };
    let response = Request::deserialize(&msg).map(handle);
    let out = out.clone();
    requests.spawn(async move {
        let result = match response {
            Ok(response) => response.await,
            Err(error) => Err(error.into()),
        };
        let reply = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": format!("{error:#}")}}),
        };
        // A closed writer is handled by the enclosing connection loop.
        let _ = out.send(reply);
    });
}
