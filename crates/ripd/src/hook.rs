//! Webhooks: `POST /hook/<routine id>` on the `--ws` listener, which is otherwise a WebSocket
//! server. `ws::serve` hands a connection here when it starts with `POST `; everything else is
//! the WebSocket handshake as before. Just enough HTTP/1.1 for one request per connection: a
//! `Content-Length` body of at most 1 MiB, answered with a small JSON body.
//!
//! Auth is the listener's token: `Authorization: Bearer <token>`, or `?token=<token>` for senders
//! that cannot set headers. Neither reaches the agent: the request a routine's prompt can quote
//! (`{{request}}`, `{{headers.x}}`) has them removed.

use crate::{Hub, hub::Hook, ws::token_eq};
use serde_json::{Map, Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1 << 20;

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
    let (code, body) =
        match timeout(Duration::from_secs(30), request(hub, &mut stream, token)).await {
            Ok(r) => r,
            Err(_) => (408, json!({"error": "timed out"})),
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
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn err(code: u16, msg: &str) -> (u16, Value) {
    (code, json!({ "error": msg }))
}

async fn request(hub: &Arc<Hub>, stream: &mut TcpStream, token: &str) -> (u16, Value) {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return err(400, "request head too large");
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return err(400, "incomplete request"),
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
        return err(401, "missing or wrong token");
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
        return err(404, "POST /hook/<routine id>");
    };
    let Some(len) = headers
        .get("content-length")
        .and_then(Value::as_str)
        .and_then(|l| l.parse::<usize>().ok())
    else {
        return err(411, "Content-Length is required");
    };
    if len > MAX_BODY {
        return err(413, "body over 1 MiB");
    }
    let mut body = buf[head_end + 4..].to_vec();
    if body.len() < len
        && headers
            .get("expect")
            .and_then(Value::as_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("100-continue"))
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
    }
    while body.len() < len {
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk).await {
            Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
            _ => return err(400, "incomplete body"),
        }
    }
    body.truncate(len);
    // JSON when it is; otherwise the text itself.
    let body = serde_json::from_slice(&body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
    let ctx = json!({"body": body, "headers": headers, "query": q});
    match hub.webhook(id, ctx).await {
        Ok(Hook::Started { run, thread }) => (
            202,
            json!({"status": "started", "run": run, "thread": thread}),
        ),
        Ok(Hook::Ignored) => (200, json!({"status": "ignored"})),
        Ok(Hook::Duplicate) => (200, json!({"status": "duplicate"})),
        Err((code, msg)) => (code, json!({ "error": msg })),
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
    use super::unescape;

    #[test]
    fn query_components_are_decoded() {
        assert_eq!(unescape("a%20b+c%2Fd%zz%4"), "a b c/d%zz%4");
    }
}
