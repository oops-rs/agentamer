#![cfg(all(feature = "acp", feature = "transcript-codex"))]
//! The host can correlate observations while keeping the two metrics separate.
use agentamer::{acp::*, transcript::*};
use serde_json::json;

#[test]
fn occupancy_does_not_create_a_request_or_prove_compaction() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let request = json!({"type":"token_usage_record","payload":{
        "thread_id":"native","response_id":"unique","usage":{"input_tokens":50}
    }});
    std::fs::write(file.path(), format!("{request}\n")).unwrap();
    let reader = Transcript::open(Source::codex(file.path()).expect_session("native")).unwrap();
    let history = reader.context_snapshot().unwrap();
    let mut calls = Default::default();
    let mut occupancy = None;
    for n in [80, 20] {
        let update = json!({"sessionUpdate":"usage_update","size":100,"used":n});
        if let Some(AcpMetadata::Usage { size, used }) =
            parse_update(&update, &mut calls).map(|e| e.metadata())
        {
            occupancy = Some((used, size));
        }
    }
    assert_eq!(occupancy, Some((20, 100)));
    assert_eq!(history.requests, 1);
    assert_eq!(history.last_request.unwrap().input, Some(50));
    assert_eq!(history.compactions, 0);
}

#[tokio::test]
async fn restored_occupancy_is_separate_from_the_committed_native_request() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("synthetic.jsonl");
    let request = json!({"type":"token_usage_record","payload":{"thread_id":"native","response_id":"r","usage":{"input_tokens":23,"output_tokens":3}}});
    std::fs::write(&file, format!("{request}\n{request}\n")).unwrap();
    let transcript = Transcript::open(Source::codex(&file).expect_session("native")).unwrap();
    let batch = transcript
        .poll(&Cursor::default(), Limits::default())
        .unwrap();
    let mut snapshot = ContextSnapshot::default();
    for event in &batch.events {
        snapshot.observe(event);
    }
    let (client, agent) = tokio::io::duplex(4096);
    let (r, w) = tokio::io::split(client);
    let mut cfg = Config::new(dir.path().to_owned());
    cfg.session = SessionStart::RequireResume {
        session_id: batch.next.session_id().unwrap().into(),
    };
    let mut app = start(r, w, cfg, None);
    let mut peer = BufReader::new(agent);
    for (method, response) in [
        (
            "initialize",
            json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}}),
        ),
        ("session/load", json!({})),
    ] {
        let mut line = String::new();
        peer.read_line(&mut line).await.unwrap();
        let call: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(call["method"], method);
        if method == "session/load" {
            assert_eq!(call["params"]["sessionId"], "native");
            let update = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native","update":{"sessionUpdate":"usage_update","used":18,"size":90}}});
            peer.get_mut()
                .write_all(format!("{update}\n").as_bytes())
                .await
                .unwrap();
        }
        let reply = json!({"jsonrpc":"2.0","id":call["id"],"result":response});
        peer.get_mut()
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .unwrap();
    }
    assert!(matches!(app.events.recv().await, Some(AcpEvent::Replaying)));
    assert_eq!(
        app.events.recv().await.unwrap().metadata(),
        AcpMetadata::Usage { used: 18, size: 90 }
    );
    assert!(
        matches!(app.events.recv().await,Some(AcpEvent::Ready(info)) if info.loaded && Some(&info.session_id)==snapshot.session_id.as_ref())
    );
    app.shutdown().await.unwrap();
    assert!(
        transcript
            .poll(&batch.next, Limits::default())
            .unwrap()
            .events
            .is_empty()
    );
    assert_eq!(snapshot.recorded.input, Some(23));
    assert_eq!(snapshot.requests, 1);
    assert_eq!(snapshot.context_window, None);
    assert!(snapshot == transcript.context_snapshot().unwrap());
}
