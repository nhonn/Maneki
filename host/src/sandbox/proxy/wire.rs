//! The HTTP a sandboxed agent's programs speak to their proxy: one request per connection, `CONNECT host:port` for
//! anything encrypted, or a plain `http://` one, passed on as the request its server expects.

use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The longest request or response head read.
const MAX_HEAD: usize = 64 * 1024;

/// What a program asks of the proxy.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) host: String,
    pub(super) port: u16,
    /// What goes to the server first: none for a tunnel, whose program speaks to it itself.
    pub(super) opening: Vec<u8>,
    pub(super) tunnel: bool,
}

/// Reads up to the blank line that ends a head: the head, and what came after it. Past that line nothing is read in.
async fn head(from: &mut (impl AsyncRead + Unpin)) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut read = Vec::with_capacity(1024);
    loop {
        if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = read.split_off(end + 4);
            return Ok((read, rest));
        }
        if read.len() > MAX_HEAD {
            return Err(io::Error::other("the request's head is too long"));
        }
        if from.read_buf(&mut read).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

/// The request a program sent; `None` when it isn't one a proxy takes.
pub(super) async fn request(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Request>> {
    let (head, body) = head(from).await?;
    Ok(parse(&head, &body))
}

fn parse(head: &[u8], body: &[u8]) -> Option<Request> {
    let mut headers = [httparse::EMPTY_HEADER; 128];
    let mut request = httparse::Request::new(&mut headers);
    request.parse(head).ok()?;
    let (method, target) = (request.method?, request.path?);
    if method == "CONNECT" {
        let (host, port) = target.rsplit_once(':')?;
        let (host, port) = (super::rules::host(host)?, port.parse().ok().filter(|port| *port != 0)?);
        return Some(Request { host, port, opening: body.to_vec(), tunnel: true });
    }
    let url = url::Url::parse(target).ok().filter(|url| url.scheme() == "http")?;
    let host = super::rules::host(url.host_str()?)?;
    let port = url.port_or_known_default()?;
    // The host checked is the one the server is told, whatever the program's own `Host` says. The connection carries
    // this one request, so a later one to another host gets a connection, and a check, of its own.
    let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let named = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let mut opening = format!("{method} {path} HTTP/1.1\r\nHost: {named}\r\nConnection: close\r\n").into_bytes();
    for header in request.headers.iter() {
        let name = header.name.to_ascii_lowercase();
        if matches!(name.as_str(), "host" | "connection" | "keep-alive") || name.starts_with("proxy-") {
            continue;
        }
        opening.extend([header.name.as_bytes(), b": ", header.value, b"\r\n"].concat());
    }
    opening.extend(b"\r\n");
    opening.extend(body);
    Some(Request { host, port, opening, tunnel: false })
}

/// Tells the program its tunnel is open.
pub(super) async fn opened(to: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
    to.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await
}

/// Refuses the request: `status` (`403 Forbidden`) and `why`, in words for whoever reads the program's output.
pub(super) async fn refuse(to: &mut (impl AsyncWrite + Unpin), status: &str, why: &str) -> io::Result<()> {
    let length = why.len() + 1;
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {length}\r\n\
         Connection: close\r\n\r\n{why}\n"
    );
    to.write_all(answer.as_bytes()).await?;
    to.shutdown().await
}

/// Asks the HTTP proxy at the other end of `proxy` for a tunnel to `host`:`port`, signed in with `login`
/// (`Basic …`).
pub(super) async fn tunnel(
    proxy: &mut (impl AsyncRead + AsyncWrite + Unpin),
    host: &str,
    port: u16,
    login: Option<&str>,
) -> io::Result<()> {
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_owned() };
    let login = login.map(|login| format!("Proxy-Authorization: {login}\r\n")).unwrap_or_default();
    let ask = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{login}\r\n");
    proxy.write_all(ask.as_bytes()).await?;
    let mut answer = Vec::new();
    // One byte at a time: what follows the head is the server's, for the program to read.
    while !answer.ends_with(b"\r\n\r\n") {
        if answer.len() > MAX_HEAD {
            return Err(io::Error::other("the proxy's answer is too long"));
        }
        answer.push(proxy.read_u8().await?);
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    response.parse(&answer).map_err(io::Error::other)?;
    match response.code {
        Some(200..=299) => Ok(()),
        code => Err(io::Error::other(format!("the proxy answered {}", code.unwrap_or_default()))),
    }
}
