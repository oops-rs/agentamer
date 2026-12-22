use super::*;
use crate::harness::codex::client::Client;
use std::time::{Duration, Instant};
use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};

async fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let peer = listener.accept().await.unwrap().0;
    client.set_nodelay(true).unwrap();
    peer.set_nodelay(true).unwrap();
    (client, peer)
}

async fn handshake(peer: &mut TcpStream, auth: bool, valid: bool) {
    let mut raw = vec![];
    while !raw.ends_with(b"\r\n\r\n") {
        raw.push(peer.read_u8().await.unwrap());
    }
    let headers = String::from_utf8(raw).unwrap();
    assert_eq!(headers.contains("Authorization: Bearer fixture\r\n"), auth);
    let key = headers
        .lines()
        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    let accept = base64(&Sha1::digest(format!(
        "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
    )));
    let value = if valid { accept.as_str() } else { "fixture" };
    peer.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {value}\r\n\r\n").as_bytes()).await.unwrap();
}
async fn open(limit: usize) -> (Duplex, TcpStream) {
    let (client, mut peer) = pair().await;
    let (ws, ()) = tokio::join!(
        Duplex::connect_loopback(client, "fixture", limit),
        handshake(&mut peer, true, true)
    );
    (ws.unwrap(), peer)
}
fn frame(text: &str) -> Vec<u8> {
    let n = text.len();
    let mut out = if n < 126 {
        vec![129, n as u8]
    } else {
        vec![129, 126, (n >> 8) as u8, n as u8]
    };
    out.extend_from_slice(text.as_bytes());
    out
}
async fn read(peer: &mut TcpStream) -> (u8, Vec<u8>) {
    let opcode = peer.read_u8().await.unwrap();
    let len = peer.read_u8().await.unwrap();
    assert_ne!(len & 128, 0);
    let n = match len & 127 {
        126 => peer.read_u16().await.unwrap() as usize,
        127 => panic!(),
        v => v as usize,
    };
    let mut mask = [0; 4];
    peer.read_exact(&mut mask).await.unwrap();
    let mut body = vec![0; n];
    peer.read_exact(&mut body).await.unwrap();
    for (i, b) in body.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    (opcode, body)
}
async fn message(peer: &mut TcpStream) -> Value {
    let (op, data) = read(peer).await;
    assert_eq!(op, 129);
    serde_json::from_slice(&data).unwrap()
}
const EARLY: &str = r#"{"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"agentMessage","phase":"final_answer","text":"early"}}}"#;
const ACK: &str = r#"{"id":2,"result":{"turn":{"id":"u"}}}"#;
const AFTER: &str = r#"{"method":"after"}"#;
async fn sequence(peer: &mut TcpStream) {
    let m = message(peer).await;
    assert_eq!(m["method"], "turn/start");
    assert_eq!(m["id"], 2);
    peer.write_all(&[frame(EARLY), frame(ACK), frame(AFTER)].concat())
        .await
        .unwrap();
}

#[tokio::test]
async fn same_wire_sequential_loses_early_duplex_preserves_order() {
    let (client, mut peer) = pair().await;
    let driver = async {
        handshake(&mut peer, false, true).await;
        assert_eq!(message(&mut peer).await["method"], "initialize");
        peer.write_all(&frame(r#"{"id":1,"result":{}}"#))
            .await
            .unwrap();
        assert_eq!(message(&mut peer).await["method"], "initialized");
        sequence(&mut peer).await;
    };
    let control = async {
        let ws = WebSocket::handshake(Box::new(client)).await.unwrap();
        let mut c = Client::initialize(ws, "fixture", "1", false).await.unwrap();
        assert_eq!(c.turn_start("t", "prompt").await.unwrap(), "u");
        assert_eq!(
            c.into_split().0.next().await.unwrap(),
            ws::Incoming::Text(AFTER.to_owned())
        );
    };
    tokio::join!(driver, control);
    let (mut c, mut peer) = open(1024).await;
    c.request(
        Id::Integer(2),
        "turn/start",
        json!({"threadId":"t","input":[{"type":"text","text":"prompt"}]}),
    )
    .await
    .unwrap();
    sequence(&mut peer).await;
    assert!(
        matches!(c.next().await.unwrap(),Incoming::Notification{method,params} if method=="item/completed" && params["item"]["text"]=="early")
    );
    assert!(matches!(
        c.next().await.unwrap(),
        Incoming::Response {
            id: Id::Integer(2),
            result: Ok(_)
        }
    ));
    assert!(matches!(c.next().await.unwrap(),Incoming::Notification{method,..} if method=="after"));
}

#[tokio::test]
async fn opposite_directions_same_id_and_out_of_order_responses() {
    let (mut c, mut p) = open(1024).await;
    for id in [Id::Integer(6), Id::String("6".into())] {
        c.request(id.clone(), "probe", Value::Null).await.unwrap();
        assert!(c.request(id, "duplicate", Value::Null).await.is_err());
        message(&mut p).await;
    }
    p.write_all(&frame(r#"{"id":6,"method":"item/commandExecution/requestApproval","params":{"command":"private"}}"#)).await.unwrap();
    let Incoming::ServerRequest { id, .. } = c.next().await.unwrap() else {
        panic!()
    };
    c.respond(id.clone(), json!({"decision":"decline"}))
        .await
        .unwrap();
    assert_eq!(
        message(&mut p).await,
        json!({"id":6,"result":{"decision":"decline"}})
    );
    assert!(c.respond(id, Value::Null).await.is_err());
    p.write_all(&frame(r#"{"method":"disabled","id":"6"}"#))
        .await
        .unwrap();
    let Incoming::ServerRequest { id, .. } = c.next().await.unwrap() else {
        panic!()
    };
    c.reject(id, -32601, "unsupported").await.unwrap();
    assert_eq!(
        message(&mut p).await,
        json!({"id":"6","error":{"code":-32601,"message":"unsupported"}})
    );
    p.write_all(&frame(
        r#"{"id":"6","error":{"code":-32001,"message":"private"}}"#,
    ))
    .await
    .unwrap();
    assert!(matches!(
        c.next().await.unwrap(),
        Incoming::Response {
            id: Id::String(_),
            result: Err(RpcError { code: -32001 })
        }
    ));
    for _ in 0..2 {
        p.write_all(&frame(r#"{"id":6,"result":null}"#))
            .await
            .unwrap();
    }
    assert!(matches!(
        c.next().await.unwrap(),
        Incoming::Response {
            id: Id::Integer(6),
            result: Ok(Value::Null)
        }
    ));
    assert!(c.next().await.is_err());
    assert!(c.notify("stop", Value::Null).await.is_err());
}

#[tokio::test]
async fn strict_upgrade_limits_and_debug() {
    for token in ["", "\r\nfixture", "a fixture", "fixture=extra"] {
        let (client, _) = pair().await;
        assert!(Duplex::connect_loopback(client, token, 512).await.is_err());
    }
    let (s, mut p) = pair().await;
    let (result, ()) = tokio::join!(
        Duplex::connect_loopback(s, "fixture", 128),
        handshake(&mut p, true, false)
    );
    let err = result.err().unwrap();
    assert!(!format!("{err:?}{err}").contains("fixture"));
    for text in [
        r#"{"method":"fixture","id":"fixture"}"#,
        r#"{"id":1,"result":"fixture"}"#,
    ] {
        assert!(!format!("{:?}", parse(text).unwrap()).contains("fixture"));
    }
    for text in [
        r#"{"id":1,"id":1,"result":null}"#,
        r#"{"method":null,"id":1,"result":null}"#,
        r#"{"method":"m","id":null}"#,
        r#"{"id":1,"error":{"code":1},"result":null}"#,
    ] {
        assert!(parse(text).is_err());
    }
    for bytes in [
        vec![129, 65],
        vec![130, 0],
        vec![0, 0],
        vec![129, 128],
        vec![9, 0],
        vec![129, 126, 0, 12],
        vec![1, 1, 32, 128, 64],
    ] {
        let (mut c, mut p) = open(64).await;
        p.write_all(&bytes).await.unwrap();
        assert!(
            timeout(Duration::from_secs(1), c.next())
                .await
                .unwrap()
                .is_err()
        );
    }
}

#[tokio::test]
async fn cancel_read_keeps_fragments_and_pong_then_close() {
    let (mut c, mut p) = open(128).await;
    p.write_all(&[1, 1, b'{', 137, 1, b'p', 128, 17, b'"'])
        .await
        .unwrap();
    assert!(timeout(Duration::from_millis(15), c.next()).await.is_err());
    assert_eq!(read(&mut p).await, (138, b"p".to_vec()));
    p.write_all(b"method\":\"after\"}").await.unwrap();
    assert!(matches!(c.next().await.unwrap(),Incoming::Notification{method,..} if method=="after"));
    p.write_all(&[136, 0]).await.unwrap();
    assert!(c.next().await.is_err());
    assert_eq!(read(&mut p).await, (136, vec![]));
}

#[tokio::test]
async fn bounded_pending_and_peer_exit() {
    let (mut c, mut p) = open(128).await;
    for n in 0..64 {
        c.request(Id::Integer(n), "m", Value::Null).await.unwrap();
    }
    assert_eq!(
        c.request(Id::Integer(64), "m", Value::Null)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    p.write_all(&frame(ACK)).await.unwrap();
    assert!(matches!(c.next().await.unwrap(), Incoming::Response { .. }));
    c.request(Id::Integer(64), "m", Value::Null).await.unwrap();
    drop(p);
    assert!(c.next().await.is_err());
    assert_eq!(
        c.request(Id::Integer(65), "new", Value::Null)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
    assert_eq!(
        c.respond(Id::Integer(9), Value::Null)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
}

#[tokio::test]
#[ignore = "loopback microbenchmark, run separately with --release"]
async fn measure_roundtrip() {
    let (mut c, mut p) = open(1024).await;
    let (old, mut peer) = pair().await;
    let (ws, ()) = tokio::join!(
        WebSocket::handshake(Box::new(old)),
        handshake(&mut peer, false, true)
    );
    let mut ws = ws.unwrap();
    let mut samples = [vec![], vec![]];
    for i in 0..1100 {
        for j in [i % 2, 1 - i % 2] {
            let now = Instant::now();
            let reply = frame(&json!({"id":i,"result":{}}).to_string());
            if j == 0 {
                ws.send_text(&json!({"id":i,"method":"probe","params":{}}).to_string())
                    .await
                    .unwrap();
                message(&mut peer).await;
                peer.write_all(&reply).await.unwrap();
                let _: Value = serde_json::from_str(&ws.recv_text().await.unwrap()).unwrap();
            } else {
                c.request(Id::Integer(i as i64), "probe", json!({}))
                    .await
                    .unwrap();
                message(&mut p).await;
                p.write_all(&reply).await.unwrap();
                c.next().await.unwrap();
            }
            if i >= 100 {
                samples[j].push(now.elapsed().as_nanos());
            }
        }
    }
    for (name, mut row) in ["legacy-raw", "duplex"].into_iter().zip(samples) {
        println!("{name} ns={row:?}");
        row.sort();
        println!("{name} n={} p50={} p95={}", row.len(), row[499], row[949]);
    }
}

// This is a synthetic single-turn consumer. Matching is a host policy.
async fn collect(c: &mut Duplex) -> io::Result<()> {
    let (progress, _not_drained) = tokio::sync::mpsc::channel(1);
    progress.try_send(()).unwrap();
    let mut terminal = false;
    let mut id = None;
    let mut seen = None;
    let mut answer = false;
    while !terminal || id.is_none() {
        match c.next().await? {
            Incoming::Response {
                id: Id::Integer(2),
                result: Ok(v),
            } => id = Some(v["turn"]["id"].as_str().ok_or_else(invalid)?.to_owned()),
            Incoming::Notification { method, params } => {
                if terminal || params["threadId"] != "t" {
                    return Err(invalid());
                }
                let turn = match method.as_str() {
                    "turn/completed" if params["turn"]["status"] == "completed" => {
                        terminal = true;
                        &params["turn"]["id"]
                    }
                    "item/completed" => {
                        let item = &params["item"];
                        if item["type"] == "agentMessage"
                            && (item["phase"].is_null() || item["phase"] == "final_answer")
                        {
                            if answer || item["text"] != "early" {
                                return Err(invalid());
                            }
                            answer = true;
                        }
                        &params["turnId"]
                    }
                    _ => return Err(invalid()),
                };
                if seen.get_or_insert(turn.clone()) != turn {
                    return Err(invalid());
                }
                assert!(progress.try_send(()).is_err());
            }
            _ => return Err(invalid()),
        }
    }
    if answer && seen == id.map(Value::String) {
        Ok(())
    } else {
        Err(invalid())
    }
}

#[tokio::test]
async fn terminal_and_ack_in_either_order_wrong_identity_and_lost_ack() {
    let terminal = r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}"#;
    let foreign = EARLY.replace("\"t\"", "\"other\"");
    let wrong = ACK.replace("\"u\"", "\"wrong\"");
    let interrupted = terminal.replace("\"completed\"", "\"interrupted\"");
    let failed = terminal.replace("\"completed\"", "\"failed\"");
    let conflict = EARLY.replace("early", "other");
    let commentary = EARLY.replace("final_answer", "commentary");
    for (messages, ok) in [
        (vec![EARLY, &failed, ACK], false),
        (vec![EARLY, terminal, terminal, ACK], false),
        (vec![ACK, &conflict, EARLY, terminal], false),
        (vec![ACK, EARLY, &conflict, terminal], false),
        (vec![ACK, &commentary, terminal], false),
        (vec![EARLY, terminal, ACK], true),
        (vec![ACK, EARLY, terminal], true),
        (vec![EARLY, ACK, terminal], true),
        (vec![&foreign, terminal, ACK], false),
        (vec![EARLY, terminal, &wrong], false),
        (vec![EARLY, &interrupted, ACK], false),
        (vec![EARLY, terminal], false),
        (vec![ACK, EARLY], false),
    ] {
        let (mut c, mut p) = open(1024).await;
        c.request(Id::Integer(2), "turn/start", Value::Null)
            .await
            .unwrap();
        message(&mut p).await;
        for msg in messages {
            p.write_all(&frame(msg)).await.unwrap();
        }
        p.shutdown().await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), collect(&mut c))
                .await
                .unwrap()
                .is_ok(),
            ok
        );
    }
}

#[tokio::test]
async fn inbound_overflow_is_explicit_and_terminal() {
    let (mut c, mut p) = open(64).await;
    for i in 0..=64 {
        p.write_all(&frame(&json!({"id":i,"method":"approval"}).to_string()))
            .await
            .unwrap();
        if i < 64 {
            assert!(matches!(
                c.next().await.unwrap(),
                Incoming::ServerRequest { .. }
            ));
        }
    }
    assert_eq!(
        c.next().await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        c.next().await.unwrap_err().kind(),
        io::ErrorKind::NotConnected
    );
}

#[tokio::test]
async fn canceled_partial_reply_retires_socket() {
    let (mut c, _) = open(1024).await;
    // Force deterministic partial writes without relying on kernel socket buffers.
    let (stream, mut peer) = tokio::io::duplex(8);
    let (_, writer) = tokio::io::split(Box::new(stream) as Box<dyn ws::Stream>);
    c.writer.write = writer;
    c.requests.insert(Id::Integer(2));
    {
        let send = c.respond(Id::Integer(2), json!({"decision":"decline"}));
        tokio::pin!(send);
        let mut first = [0; 8];
        tokio::select! {
            _=&mut send=>panic!("unexpected complete frame"),
            _=peer.read_exact(&mut first)=>assert_eq!(first[0],129),
        }
    }
    assert_eq!(
        c.request(Id::Integer(3), "turn/interrupt", Value::Null)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
}

#[tokio::test]
async fn canceled_pong_resumes_without_duplicate_bytes() {
    let (mut c, mut p) = open(1024).await;
    let (stream, mut peer) = tokio::io::duplex(4);
    let (_, writer) = tokio::io::split(Box::new(stream) as Box<dyn ws::Stream>);
    c.writer.write = writer;
    p.write_all(&[137, 3, 1, 2, 3]).await.unwrap();
    let mut wire = [0; 9];
    tokio::select! {
        _=c.next()=>panic!("no notification yet"),
        _=peer.read_exact(&mut wire[..4])=>{}
    }
    p.write_all(&frame(AFTER)).await.unwrap();
    let (msg, tail) = tokio::join!(c.next(), peer.read_exact(&mut wire[4..]));
    tail.unwrap();
    assert!(matches!(msg.unwrap(), Incoming::Notification { .. }));
    assert_eq!(wire[..2], [138, 131]);
    assert_eq!(
        [wire[6] ^ wire[2], wire[7] ^ wire[3], wire[8] ^ wire[4]],
        [1, 2, 3]
    );
}

#[test]
fn arrays_are_not_rpc_objects() {
    for text in [r#"["2.0",1,"call",{}]"#, r#"  ["2.0","6","request"]"#] {
        assert!(parse(text).is_err(), "accepted positional envelope");
    }
    assert!(parse(" \t\r\n{\"method\":\"fine\"}").is_ok());
}

#[test]
fn upgrade_consumes_exact_header_and_distinguishes_denial() {
    let short=b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: proof\r\n\nignored\r\n\r\n";
    assert!(verify(short, "proof").is_err());
    let denial = verify(b"HTTP/1.1 401 fixture\r\nX: fixture\r\n\r\n", "proof").unwrap_err();
    assert_eq!(denial.kind(), io::ErrorKind::PermissionDenied);
    assert!(!format!("{denial:?}").contains("fixture"));
}

#[tokio::test]
async fn malformed_error_terminates_before_consuming_id() {
    for error in [r#"{"code":-1}"#, r#"{"code":-1,"message":false}"#] {
        let (mut c, mut p) = open(1024).await;
        c.request(Id::Integer(7), "probe", Value::Null)
            .await
            .unwrap();
        message(&mut p).await;
        p.write_all(&frame(&format!(r#"{{"id":7,"error":{error}}}"#)))
            .await
            .unwrap();
        assert_eq!(
            c.next().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            c.next().await.unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
    }
}

#[tokio::test]
async fn invalid_close_is_not_an_orderly_disconnect() {
    for wire in [&[136, 3, 3, 232, 255][..], &[136, 2, 3, 237]] {
        let (mut c, mut p) = open(64).await;
        p.write_all(wire).await.unwrap();
        assert_eq!(
            c.next().await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
