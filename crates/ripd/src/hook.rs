//! Webhooks: `POST /hook/<routine id>` on the `--ws` listener, which is otherwise a WebSocket
//! server. `ws::serve` hands a connection here when it starts with `POST `; everything else is
//! the WebSocket handshake as before. Just enough HTTP/1.1 for one request per connection: a
//! `Content-Length` or `chunked` body of at most 1 MiB, answered with a small JSON body, and at
//! most `MAX_CONNECTIONS` of them at a time.
//!
//! Auth is the webhook token (`RIPPERDOC_HOME/hook_token`, not the listener's master `token`, which
//! opens the whole RPC): `Authorization: Bearer <token>`, or `?token=<token>` for senders
//! that cannot set headers (T3's do not). Neither reaches the agent: the request a routine's
//! prompt can quote (`{{request}}`, `{{headers.x}}`) has them removed. A token in a URL ends up
//! in the logs of whatever sits in front of ripd (a reverse proxy, `tailscale serve`), so prefer
//! the header; ripd itself never logs a request line, a query or a header.

use crate::{Hub, hub::Hook, ws::token_eq};
use serde_json::{Map, Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1 << 20;
/// Webhook requests in flight at once; one more is answered 503 at once.
const MAX_CONNECTIONS: usize = 32;
/// How long a request waits for its run to be created before it is answered 202 and the run goes
/// on without it.
const START_WAIT: Duration = Duration::from_secs(20);

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// One of the `MAX_CONNECTIONS`; given back on drop.
struct Slot;

impl Slot {
    fn take() -> Option<Slot> {
        if ACTIVE.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Whether the connection starts with `POST ` (read without consuming, so a WebSocket handshake
/// that follows is untouched).
pub async fn is_post(stream: &TcpStream) -> bool {
    let mut buf = [0u8; 5];
    timeout(Duration::from_secs(10), async {
        loop {
            match stream.peek(&mut buf).await {
                Ok(n) if n >= 5 => return &buf == b"POST ",
                Ok(n) if n > 0 && b"POST ".starts_with(&buf[..n]) => {
                    sleep(Duration::from_millis(10)).await
                }
                _ => return false,
            }
        }
    })
    .await
    .unwrap_or(false)
}

pub async fn serve(hub: &Arc<Hub>, mut stream: TcpStream, token: &str) {
    let (code, body) = match Slot::take() {
        None => err(503, "too many webhook requests at once"),
        Some(_slot) => match timeout(Duration::from_secs(30), read(&mut stream, token)).await {
            Ok(Ok((id, ctx))) => dispatch(hub, id, ctx, START_WAIT).await,
            Ok(Err(e)) => e,
            Err(_) => err(408, "timed out"),
        },
    };
    let body = body.to_string();
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
    // An answer that comes before the body was read (401, 404, 413 ...) must not close on unread
    // input: that is a reset, which can swallow the answer itself. Take what is still coming, but
    // only a little and only for a moment (nothing is held: the slot is already free).
    let _ = timeout(
        Duration::from_millis(250),
        tokio::io::copy(&mut (&mut stream).take(1 << 20), &mut tokio::io::sink()),
    )
    .await;
}

fn err(code: u16, msg: &str) -> (u16, Value) {
    (code, json!({ "error": msg }))
}

/// Run the routine in its own task: it goes on when this request is given up on (a sender that
/// hangs up, a slow worktree), so a run is never half made. A run that is not created within
/// `wait` is answered 202 `accepted`.
pub(crate) async fn dispatch(
    hub: &Arc<Hub>,
    id: String,
    ctx: Value,
    wait: Duration,
) -> (u16, Value) {
    let hub = hub.clone();
    let task = tokio::spawn(async move { hub.webhook(&id, ctx).await });
    match timeout(wait, task).await {
        Ok(Ok(Ok(Hook::Started { run, thread }))) => (
            202,
            json!({"status": "started", "run": run, "thread": thread}),
        ),
        Ok(Ok(Ok(Hook::Ignored))) => (200, json!({"status": "ignored"})),
        Ok(Ok(Ok(Hook::Duplicate))) => (200, json!({"status": "duplicate"})),
        Ok(Ok(Err((code, msg)))) => (code, json!({ "error": msg })),
        Ok(Err(_)) => err(500, "the request handler failed"),
        Err(_) => (202, json!({"status": "accepted"})),
    }
}

/// The routine id and `{body, headers, query}` of an authorised request, or the answer.
async fn read(stream: &mut TcpStream, token: &str) -> Result<(String, Value), (u16, Value)> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(err(400, "request head too large"));
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return Err(err(400, "incomplete request")),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let target = lines
        .next()
        .unwrap_or_default()
        .split(' ')
        .nth(1)
        .unwrap_or_default();
    let mut headers = Map::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_lowercase(), json!(v.trim()));
        }
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut q = Map::new();
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        q.insert(unescape(k), json!(unescape(v)));
    }
    // Before anything is read or looked up: no token, no answer about what exists.
    let given = headers
        .get("authorization")
        .and_then(Value::as_str)
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim().to_string())
        .or_else(|| q.get("token").and_then(Value::as_str).map(String::from));
    if !given.is_some_and(|t| token_eq(t.as_bytes(), token.as_bytes())) {
        return Err(err(401, "missing or wrong token"));
    }
    headers.remove("authorization");
    q.remove("token");
    let id = path.strip_prefix("/hook/").filter(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    });
    let Some(id) = id else {
        return Err(err(404, "POST /hook/<routine id>"));
    };
    let chunked = headers
        .get("transfer-encoding")
        .and_then(Value::as_str)
        .is_some_and(|t| t.to_ascii_lowercase().contains("chunked"));
    let len = match headers
        .get("content-length")
        .and_then(Value::as_str)
        .map(|l| l.parse::<usize>())
    {
        // Transfer-Encoding wins over Content-Length (RFC 9112 6.3).
        _ if chunked => 0,
        Some(Ok(len)) if len <= MAX_BODY => len,
        Some(Ok(_)) => return Err(err(413, "body over 1 MiB")),
        _ => return Err(err(411, "Content-Length or chunked is required")),
    };
    let mut body = buf[head_end + 4..].to_vec();
    if headers
        .get("expect")
        .and_then(Value::as_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("100-continue"))
        && (chunked && body.is_empty() || body.len() < len)
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
    }
    let body = if chunked {
        loop {
            match dechunk(&body) {
                Ok(Some(done)) => break done,
                Ok(None) => {}
                Err(e) => return Err(err(if e == "body over 1 MiB" { 413 } else { 400 }, e)),
            }
            let mut chunk = [0u8; 8192];
            match stream.read(&mut chunk).await {
                Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
                _ => return Err(err(400, "incomplete body")),
            }
        }
    } else {
        while body.len() < len {
            let mut chunk = [0u8; 8192];
            match stream.read(&mut chunk).await {
                Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
                _ => return Err(err(400, "incomplete body")),
            }
        }
        body.truncate(len);
        body
    };
    // JSON when it is; otherwise the text itself.
    let body = serde_json::from_slice(&body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
    Ok((
        id.to_string(),
        json!({"body": body, "headers": headers, "query": q}),
    ))
}

/// The body of a `Transfer-Encoding: chunked` message once `raw` holds all of it (`None` while
/// more has to come): `<hex size>[;ext]\r\n<data>\r\n` ..., `0\r\n`, optional trailers, `\r\n`.
fn dechunk(raw: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
    let (mut out, mut i) = (Vec::new(), 0);
    loop {
        let Some(eol) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
            return if raw.len() - i > 1024 {
                Err("bad chunk size")
            } else {
                Ok(None)
            };
        };
        let line = std::str::from_utf8(&raw[i..i + eol]).map_err(|_| "bad chunk size")?;
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| "bad chunk size")?;
        i += eol + 2;
        if size == 0 {
            // Trailer lines, then the empty line that ends the message.
            loop {
                let Some(eol) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
                    return Ok(None);
                };
                i += eol + 2;
                if eol == 0 {
                    return Ok(Some(out));
                }
            }
        }
        if out.len() + size > MAX_BODY {
            return Err("body over 1 MiB");
        }
        let Some(data) = raw.get(i..i + size + 2) else {
            return Ok(None);
        };
        if &data[size..] != b"\r\n" {
            return Err("bad chunk");
        }
        out.extend_from_slice(&data[..size]);
        i += size + 2;
    }
}

/// `%41` and `+` in a query component.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if b
                .get(i + 1..i + 3)
                .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) =>
            {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{MAX_BODY, MAX_CONNECTIONS, Slot, dechunk, unescape};

    #[test]
    fn a_chunked_body_is_put_together_once_all_of_it_is_there() {
        let full = b"5\r\nhello\r\n7;ext=1\r\n, world\r\n0\r\nX-T: 1\r\n\r\n";
        assert_eq!(dechunk(full), Ok(Some(b"hello, world".to_vec())));
        // Every proper prefix is "not yet", never a wrong body.
        for n in 0..full.len() {
            assert_eq!(dechunk(&full[..n]), Ok(None), "{n}");
        }
        assert_eq!(dechunk(b"0\r\n\r\n"), Ok(Some(vec![])));
        assert!(dechunk(b"zz\r\nx").is_err());
        assert!(dechunk(b"2\r\nabXX").is_err());
        let big = format!("{:x}\r\n", MAX_BODY + 1);
        assert_eq!(dechunk(big.as_bytes()), Err("body over 1 MiB"));
    }

    #[test]
    fn at_most_so_many_requests_hold_a_slot() {
        let held: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| Slot::take().unwrap())
            .collect();
        assert!(Slot::take().is_none());
        drop(held);
        assert!(Slot::take().is_some());
    }

    #[test]
    fn query_components_are_decoded() {
        assert_eq!(unescape("a%20b+c%2Fd%zz%4"), "a b c/d%zz%4");
    }
}
