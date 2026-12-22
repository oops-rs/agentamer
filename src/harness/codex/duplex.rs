//! Authenticated, pull-based Codex app-server RPC on one dedicated loopback socket.
//!
//! Drive [`Duplex::next`] from initialization onward. Match responses by ID,
//! handle server requests immediately (even before a response), and validate
//! thread, turn and completion in the host. No background reader, event queue,
//! automatic grants, timeouts or retries. A disconnect can leave execution
//! uncertain. Keep the server lease alive and check its identity before use.
//! The capability authenticates the client, **not** the server.

use super::ws::{self, WebSocket, WsReader, WsWriter, base64, client_frame};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::{collections::HashSet, fmt, io};
use tokio::{io::AsyncWriteExt, net::TcpStream};

/// The two independent RPC directions may use the same ID. String IDs are
/// limited to 4096 UTF-8 bytes so pending state stays bounded on large frames.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Integer(i64),
    String(String),
}

impl Id {
    fn valid(&self) -> bool {
        !matches!(self, Self::String(s) if s.len() > 4096)
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Id(<redacted>)")
    }
}

/// Server-supplied strings and error data are deliberately excluded.
#[derive(Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
}

/// One message in wire order. Treat all values as private and untrusted.
pub enum Incoming {
    Response {
        id: Id,
        result: Result<Value, RpcError>,
    },
    Notification {
        method: String,
        params: Value,
    },
    ServerRequest {
        id: Id,
        method: String,
        params: Value,
    },
}

impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Response { .. } => "Response(..)",
            Self::Notification { .. } => "Notification(..)",
            Self::ServerRequest { .. } => "ServerRequest(..)",
        })
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Codex RPC envelope or ID",
    )
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("entropy unavailable"))?;
    Ok(bytes)
}

fn verify(head: &[u8], expected: &str) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid WebSocket upgrade");
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if response.parse(head).map_err(|_| bad())? != httparse::Status::Complete(head.len())
        || response.version != Some(1)
    {
        return Err(bad());
    }
    match response.code {
        Some(101) => {}
        Some(401 | 403) => return Err(io::ErrorKind::PermissionDenied.into()),
        _ => return Err(bad()),
    }
    let mut accept = false;
    let mut upgrade = false;
    let mut connection = false;
    for h in response.headers.iter() {
        let value = std::str::from_utf8(h.value).map_err(|_| bad())?;
        match h.name.to_ascii_lowercase().as_str() {
            "sec-websocket-accept" if !accept && value == expected => accept = true,
            "upgrade" if !upgrade && value.eq_ignore_ascii_case("websocket") => upgrade = true,
            "connection"
                if !connection
                    && value
                        .split(',')
                        .any(|s| s.trim().eq_ignore_ascii_case("upgrade")) =>
            {
                connection = true
            }
            "connection"
            | "upgrade"
            | "sec-websocket-accept"
            | "sec-websocket-extensions"
            | "sec-websocket-protocol"
            | "transfer-encoding"
            | "content-length" => return Err(bad()),
            _ => {}
        }
    }
    if accept && upgrade && connection {
        Ok(())
    } else {
        Err(bad())
    }
}

// Keep explicit null (notably a successful result) distinct from absence.
// Struct deserialization rejects duplicate routing fields.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default, deserialize_with = "present")]
    jsonrpc: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    id: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    method: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    params: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    result: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    error: Option<Value>,
}

fn parse(text: &str) -> io::Result<Incoming> {
    // Derived struct deserializers also accept positional sequences.
    if !text.trim_start().starts_with('{') {
        return Err(invalid());
    }
    let e: Envelope = serde_json::from_str(text).map_err(|_| invalid())?;
    if e.jsonrpc.is_some_and(|v| v != "2.0") {
        return Err(invalid());
    }
    let id =
        e.id.map(serde_json::from_value)
            .transpose()
            .map_err(|_| invalid())?;
    match (e.method, id, e.params, e.result, e.error) {
        (Some(Value::String(method)), id, params, None, None) if !method.is_empty() => {
            let params = params.unwrap_or(Value::Null);
            Ok(match id {
                Some(id) => Incoming::ServerRequest { id, method, params },
                None => Incoming::Notification { method, params },
            })
        }
        (None, Some(id), None, Some(result), None) => Ok(Incoming::Response {
            id,
            result: Ok(result),
        }),
        (None, Some(id), None, None, Some(error)) if error["message"].is_string() => {
            Ok(Incoming::Response {
                id,
                result: Err(RpcError {
                    code: error["code"].as_i64().ok_or_else(invalid)?,
                }),
            })
        }
        _ => Err(invalid()),
    }
}

/// One owner, up to 64 outstanding requests in each direction.
/// Use unique client IDs throughout the connection. Retire the connection
/// on timeout of a write, protocol failure, or uncertain delivery.
pub struct Duplex {
    reader: WsReader,
    writer: WsWriter,
    control: Option<io::Cursor<Vec<u8>>>,
    limit: usize,
    closing: bool,
    closed: bool,
    pending: HashSet<Id>,
    requests: HashSet<Id>,
}

impl Duplex {
    /// Upgrade an already connected loopback stream. Pass the raw ephemeral
    /// bearer (not its digest). Pass a text message limit in bytes (1 to 16,777,216).
    /// A well-formed HTTP 401 or 403 returns [`io::ErrorKind::PermissionDenied`].
    pub async fn connect_loopback(
        stream: TcpStream,
        token: &str,
        max_bytes: usize,
    ) -> io::Result<Self> {
        let peer = stream.peer_addr()?;
        if !peer.ip().is_loopback()
            || !(1..=ws::MAX_MESSAGE).contains(&max_bytes)
            || token.len() > 4096
            || token.trim_end_matches('=').is_empty()
            || !token
                .trim_end_matches('=')
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid loopback upgrade parameters",
            ));
        }
        let key = base64(&random::<16>()?);
        let expected = base64(&Sha1::digest(format!(
            "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        )));
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {peer}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
            Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        let socket = WebSocket::upgrade(Box::new(stream), request, 0, Some(max_bytes), |head| {
            verify(head, &expected)
        })
        .await?;
        let (reader, writer) = socket.into_split();
        Ok(Self {
            reader,
            writer,
            control: None,
            limit: max_bytes,
            closing: false,
            closed: false,
            pending: HashSet::new(),
            requests: HashSet::new(),
        })
    }

    fn open(&self) -> io::Result<()> {
        if self.closed || self.closing {
            Err(io::ErrorKind::NotConnected.into())
        } else {
            Ok(())
        }
    }

    async fn flush_control(&mut self) -> io::Result<()> {
        if let Some(data) = &mut self.control {
            self.writer.write.write_all_buf(data).await?;
            self.writer.write.flush().await?;
            self.control = None;
        }
        Ok(())
    }

    async fn send(&mut self, value: Value) -> io::Result<()> {
        let text = value.to_string();
        if text.len() > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "message too long",
            ));
        }
        // A dropped write future must never allow another frame on a partial write.
        self.closed = true;
        self.flush_control().await?;
        self.writer
            .write
            .write_all(&client_frame(1, text.as_bytes(), random()?))
            .await?;
        self.writer.write.flush().await?;
        self.closed = false;
        Ok(())
    }

    /// Write one request without consuming any events. No automatic replay.
    /// At capacity, returns `WouldBlock` before sending. Drain responses
    /// with [`Self::next`] before submitting more requests.
    pub async fn request(&mut self, id: Id, method: &str, params: Value) -> io::Result<()> {
        self.open()?;
        if !id.valid() || method.is_empty() || self.pending.contains(&id) {
            return Err(invalid());
        }
        if self.pending.len() >= 64 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.send(json!({"id":id,"method":method,"params":params}))
            .await?;
        self.pending.insert(id);
        Ok(())
    }

    /// Send a notification without reserving a response ID.
    pub async fn notify(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.open()?;
        if method.is_empty() {
            return Err(invalid());
        }
        self.send(json!({"method":method,"params":params})).await
    }

    /// The host supplies the method-specific result, including any approval decision.
    pub async fn respond(&mut self, id: Id, result: Value) -> io::Result<()> {
        self.open()?;
        if !self.requests.contains(&id) {
            return Err(invalid());
        }
        self.send(json!({"id":id,"result":result})).await?;
        self.requests.remove(&id);
        Ok(())
    }

    /// Send a protocol error for a pending server request. Use a public, fixed message.
    pub async fn reject(&mut self, id: Id, code: i64, message: &str) -> io::Result<()> {
        self.open()?;
        if !self.requests.contains(&id) {
            return Err(invalid());
        }
        self.send(json!({"id":id,"error":{"code":code,"message":message}}))
            .await?;
        self.requests.remove(&id);
        Ok(())
    }

    /// Cancellation safe. A partially sent pong resumes before any further frame.
    /// Read errors (including unknown/duplicate responses and overflow) are terminal.
    pub async fn next(&mut self) -> io::Result<Incoming> {
        if self.closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let result = self.receive().await;
        if result.is_err() {
            self.closed = true;
        }
        result
    }

    async fn receive(&mut self) -> io::Result<Incoming> {
        loop {
            self.flush_control().await?;
            if self.closing {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            match self.reader.next().await? {
                ws::Incoming::Ping(data) => {
                    self.control = Some(io::Cursor::new(client_frame(10, &data, random()?)))
                }
                ws::Incoming::Close(payload) => {
                    // The frame reader has already excluded a one-byte payload.
                    if let [hi, lo, reason @ ..] = payload.as_slice() {
                        let code = u16::from_be_bytes([*hi, *lo]);
                        if !matches!(code,1000..=1003 | 1007..=1014 | 3000..=4999)
                            || std::str::from_utf8(reason).is_err()
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "invalid WebSocket close",
                            ));
                        }
                    }
                    self.control = Some(io::Cursor::new(client_frame(8, &[], random()?)));
                    self.closing = true;
                }
                ws::Incoming::Text(text) => {
                    let event = parse(&text)?;
                    match &event {
                        Incoming::Response { id, .. } if !self.pending.remove(id) => {
                            return Err(invalid());
                        }
                        Incoming::ServerRequest { id, .. }
                            if !id.valid()
                                || self.requests.len() >= 64
                                || !self.requests.insert(id.clone()) =>
                        {
                            return Err(invalid());
                        }
                        _ => {}
                    }
                    return Ok(event);
                }
            }
        }
    }

    /// Best effort local close. The host owns the shutdown deadline.
    pub async fn close(mut self) -> io::Result<()> {
        self.open()?;
        self.flush_control().await?;
        self.writer
            .write
            .write_all(&client_frame(8, &[], random()?))
            .await?;
        self.writer.write.shutdown().await
    }
}

#[cfg(test)]
mod tests;
