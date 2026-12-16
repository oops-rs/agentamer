//! ACP v1 JSON-RPC over a newline-delimited UTF-8 byte stream.
//! Adapted from senate-acp at 3f486769 (MIT, Copyright 2026 Wendell Wang).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

/// Wire bytes, including the newline.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    /// Untrusted peer data. Never log this field.
    pub message: String,
    #[serde(skip)]
    pub session_id: Option<String>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            session_id: None,
        }
    }
    pub fn method_not_found(_method: &str) -> Self {
        Self::new(-32601, "method not found")
    }
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }
}
impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ACP RPC error ({})", self.code)
    }
}
impl fmt::Debug for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for RpcError {}

#[derive(Clone, PartialEq)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
}
impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Request { .. } => "Request",
            Self::Notification { .. } => "Notification",
            Self::Response { .. } => "Response",
        })
    }
}
impl Incoming {
    pub fn parse(frame: &Value) -> Option<Self> {
        if frame["jsonrpc"] != "2.0" {
            return None;
        }
        let id = frame.get("id");
        let result = frame.get("result");
        let error = frame.get("error");
        if let Some(method) = frame.get("method") {
            if result.is_some() || error.is_some() {
                return None;
            }
            let method = method.as_str()?.to_owned();
            let params = frame.get("params").cloned().unwrap_or(Value::Null);
            match id {
                Some(id) if id.is_string() || id.is_i64() || id.is_u64() => Some(Self::Request {
                    id: id.clone(),
                    method,
                    params,
                }),
                None => Some(Self::Notification { method, params }),
                _ => None,
            }
        } else {
            let id = id?.as_u64()?;
            let result = match (result, error) {
                (Some(r), None) => Ok(r.clone()),
                (None, Some(e)) => {
                    let mut err = RpcError::new(e["code"].as_i64()?, e["message"].as_str()?);
                    err.session_id = e["data"]["sessionId"].as_str().map(str::to_owned);
                    Err(err)
                }
                _ => return None,
            };
            Some(Self::Response { id, result })
        }
    }
}

struct Frame(Vec<u8>);
impl std::io::Write for Frame {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() >= MAX_FRAME - self.0.len() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct Outgoing {
    frames: mpsc::Sender<(Frame, OwnedSemaphorePermit)>,
    budget: Arc<Semaphore>,
}
impl Outgoing {
    fn send(&self, frame: Value) -> anyhow::Result<()> {
        let mut bytes = Frame(Vec::new());
        serde_json::to_writer(&mut bytes, &frame)
            .map_err(|_| anyhow::anyhow!("invalid or oversized ACP output"))?;
        bytes.0.push(b'\n');
        let permit = self
            .budget
            .clone()
            .try_acquire_many_owned(bytes.0.len() as u32)
            .map_err(|_| anyhow::anyhow!("ACP output budget exhausted"))?;
        self.frames
            .try_send((bytes, permit))
            .map_err(|_| anyhow::anyhow!("ACP output queue full or closed"))
    }
    pub fn request(&self, id: u64, method: &str, params: Value) -> anyhow::Result<()> {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
    }

    pub fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    pub fn respond(&self, id: Value, result: Result<Value, RpcError>) -> anyhow::Result<()> {
        self.send(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        })
    }
}

/// Abort both streams together on owner shutdown, including a blocked write.
pub struct Guard(tokio::task::JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Inbox = mpsc::Receiver<anyhow::Result<Incoming>>;

/// Outbound sends accept one bounded queue entry. They do not confirm a write.
pub fn connect<R, W>(reader: R, mut writer: W) -> (Outgoing, Inbox, Guard)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (frames, mut queued) = mpsc::channel::<(Frame, OwnedSemaphorePermit)>(32);
    let (send, incoming) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        // Neither loop is cancelled at a message boundary of the other loop.
        // A terminal error, EOF, or explicit teardown ends the whole connection.
        let outcome = tokio::select! {
            result = read_frames(reader, &send) => result,
            result = async {
                while let Some((frame, _permit)) = queued.recv().await {
                    writer.write_all(&frame.0).await.map_err(|_|anyhow::anyhow!("ACP write failed"))?;
                    writer.flush().await.map_err(|_|anyhow::anyhow!("ACP flush failed"))?;
                }
                Ok(())
            } => result,
            () = send.closed() => Ok(()),
        };
        drop(queued);
        drop(writer);
        if let Err(e) = outcome {
            let _ = send.send(Err(e)).await;
        }
    });
    (
        Outgoing {
            frames,
            budget: Arc::new(Semaphore::new(2 * MAX_FRAME)),
        },
        incoming,
        Guard(task),
    )
}

// Reject duplicate object keys at every level, including escaped aliases.
// serde_json's default Value would silently keep the last session or error code.
struct Checked(Value);

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Checked;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a unique-key JSON value")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut entries: M,
            ) -> Result<Checked, M::Error> {
                let mut map = serde_json::Map::new();
                while let Some(key) = entries.next_key::<String>()? {
                    if map.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                    map.insert(key, entries.next_value::<Checked>()?.0);
                }
                Ok(Checked(Value::Object(map)))
            }
            fn visit_seq<S: serde::de::SeqAccess<'de>>(
                self,
                mut items: S,
            ) -> Result<Checked, S::Error> {
                let mut vec = Vec::new();
                while let Some(item) = items.next_element::<Checked>()? {
                    vec.push(item.0)
                }
                Ok(Checked(Value::Array(vec)))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_str<E>(self, v: &str) -> Result<Checked, E> {
                Ok(Checked(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Checked, E> {
                Ok(Checked(Value::Null))
            }
        }
        d.deserialize_any(Visitor)
    }
}

async fn read_frames(
    reader: impl AsyncRead + Unpin,
    send: &mpsc::Sender<anyhow::Result<Incoming>>,
) -> anyhow::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut reader)
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| anyhow::anyhow!("ACP read failed"))?;
        if n == 0 {
            return Ok(());
        }
        anyhow::ensure!(n <= MAX_FRAME, "oversized ACP frame");
        anyhow::ensure!(line.last() == Some(&b'\n'), "partial ACP frame");
        // Reject dense arrays before constructing a tree of millions of Values.
        if n > 65536 {
            let (mut quoted, mut escaped, mut count) = (false, false, 0);
            for &b in &line {
                if escaped {
                    escaped = false;
                    continue;
                }
                match b {
                    b'\\' if quoted => escaped = true,
                    b'"' => quoted = !quoted,
                    b'[' | b'{' | b',' if !quoted => {
                        count += 1;
                        anyhow::ensure!(count <= 65536, "excessive ACP structure");
                    }
                    _ => {}
                }
            }
        }
        let msg = serde_json::from_slice::<Checked>(&line)
            .ok()
            .as_ref()
            .and_then(|checked| Incoming::parse(&checked.0))
            .ok_or_else(|| anyhow::anyhow!("malformed ACP frame"))?;
        if send.send(Ok(msg)).await.is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn response_and_string_request_survive_partial_reads() {
        let (client, agent) = tokio::io::duplex(32);
        let (r, w) = tokio::io::split(client);
        let (out, mut inbox, _guard) = connect(r, w);
        let mut peer = BufReader::new(agent);
        peer.write_all(b"{\"jsonrpc\":").await.unwrap();
        out.request(1, "initialize", json!({})).unwrap();
        let mut sent = String::new();
        peer.read_line(&mut sent).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap()["id"], 1);
        peer.write_all(b"\"2.0\",\"id\":1,\"result\":{}}\n{\"jsonrpc\":\"2.0\",\"method\":\"x\",\"id\":\"secret\"}\n").await.unwrap();
        assert!(matches!(
            inbox.recv().await.unwrap().unwrap(),
            Incoming::Response {
                id: 1,
                result: Ok(_)
            }
        ));
        let request = inbox.recv().await.unwrap().unwrap();
        assert!(!format!("{request:?}").contains("secret"));
        assert!(matches!(request,Incoming::Request{id,..} if id=="secret"));
        drop(peer);
        assert!(inbox.recv().await.is_none());
    }
    #[tokio::test]
    async fn invalid_frames_fail_closed_without_content() {
        for data in [
            b"secret\n".to_vec(),
            vec![255, 10],
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}".to_vec(),
            vec![b'a'; MAX_FRAME + 1],
            b"{\"jsonrpc\":\"2.0\",\"id\":1}\n".to_vec(),
        ] {
            let (_out, mut inbox, _guard) = connect(std::io::Cursor::new(data), tokio::io::sink());
            let err = inbox.recv().await.unwrap().unwrap_err();
            assert!(!format!("{err:?}").contains("secret"));
            assert!(inbox.recv().await.is_none());
        }
        let e = RpcError::new(5, "secret");
        assert!(!format!("{e} {e:?}").contains("secret"));
        for invalid in [
            json!({"jsonrpc":"2.0","id":1,"result":{},"error":null}),
            json!({"jsonrpc":"2.0","id":"1","result":{}}),
            json!({"jsonrpc":"2.0","method":"bad","id":[]}),
            json!({"jsonrpc":"2.0","method":"bad","result":{}}),
        ] {
            assert!(Incoming::parse(&invalid).is_none());
        }
    }
    #[tokio::test]
    async fn blocked_writer_has_bounded_queue_and_abort_releases_both_streams() {
        let (client, mut peer) = tokio::io::duplex(1);
        let (r, w) = tokio::io::split(client);
        let (out, mut inbox, guard) = connect(r, w);
        out.notify("one", json!({})).unwrap();
        let mut first = [0];
        peer.read_exact(&mut first).await.unwrap();
        for _ in 0..32 {
            out.notify("two", json!({})).unwrap();
        }
        assert!(out.notify("overflow", json!({})).is_err());
        peer.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"update\"}\n")
            .await
            .unwrap();
        assert!(matches!(
            inbox.recv().await.unwrap().unwrap(),
            Incoming::Notification { .. }
        ));
        drop(guard);
        assert!(inbox.recv().await.is_none());
        assert!(out.notify("closed", json!({})).is_err());
    }
    #[tokio::test]
    async fn failed_write_is_visible_without_read_eof() {
        let (reader, _keep) = tokio::io::duplex(32);
        let (writer, peer) = tokio::io::duplex(32);
        drop(peer);
        let (out, mut inbox, _guard) = connect(reader, writer);
        out.notify("one", json!({})).unwrap();
        assert!(inbox.recv().await.unwrap().is_err());
        assert!(inbox.recv().await.is_none());
    }

    #[tokio::test]
    async fn byte_budget_is_separate_from_frame_count() {
        let (client, _peer) = tokio::io::duplex(1);
        let (r, w) = tokio::io::split(client);
        let (out, _inbox, _guard) = connect(r, w);
        let large = Value::String("x".repeat(MAX_FRAME - 128));
        out.notify("one", large.clone()).unwrap();
        out.notify("two", large.clone()).unwrap();
        assert!(out.notify("three", large).is_err());
        assert!(
            out.notify("oversize", Value::String("x".repeat(MAX_FRAME)))
                .is_err()
        );
    }

    #[tokio::test]
    async fn slow_receiver_preserves_order() {
        let data = (0..100)
            .map(|i| format!("{}\n", json!({"jsonrpc":"2.0","id":i,"result":null})))
            .collect::<String>();
        let (_out, mut inbox, _guard) = connect(std::io::Cursor::new(data), tokio::io::sink());
        for i in 0..100 {
            assert_eq!(
                inbox.recv().await.unwrap().unwrap(),
                Incoming::Response {
                    id: i,
                    result: Ok(Value::Null)
                }
            );
        }
        assert!(inbox.recv().await.is_none());
    }
}
