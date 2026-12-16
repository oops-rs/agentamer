#![cfg(feature = "acp")]
use agentamer::acp::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct Peer(BufReader<DuplexStream>, tempfile::TempDir);
impl Peer {
    fn new(session: SessionStart) -> (Self, Spawned) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::new(dir.path().to_owned());
        config.session = session;
        config
            .mcp_servers
            .push(json!({"name":"test","command":"synthetic","args":[],"env":[]}));
        let (agent, client) = tokio::io::duplex(65536);
        let (reader, writer) = tokio::io::split(client);
        (
            Self(BufReader::new(agent), dir),
            start(reader, writer, config, None),
        )
    }
    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.0.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }
    async fn send(&mut self, mut body: Value) {
        body["jsonrpc"] = json!("2.0");
        self.0
            .get_mut()
            .write_all(format!("{body}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn init(&mut self, load: bool) {
        let init = self.recv().await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(
            init["params"]["clientCapabilities"],
            json!({"terminal":false,"fs":{"readTextFile":false,"writeTextFile":false}})
        );
        self.send(json!({"id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":load}}})).await;
    }
    async fn setup(&mut self, method: &str) -> Value {
        let call = self.recv().await;
        assert_eq!(call["method"], method);
        assert_eq!(call["params"]["cwd"], json!(self.1.path()));
        assert_eq!(call["params"]["mcpServers"][0]["command"], "synthetic");
        call["id"].clone()
    }
    async fn update(&mut self, session: &str) {
        self.send(json!({"method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"synthetic"}}}})).await;
    }
    async fn failed(mut self, agent: Spawned, why: LoadFailure) {
        let err = agent.task.await.unwrap().unwrap_err();
        assert_eq!(err.downcast_ref::<LoadFailure>(), Some(&why));
        let mut extra = String::new();
        assert_eq!(self.0.read_line(&mut extra).await.unwrap(), 0);
    }
}

fn require() -> SessionStart {
    SessionStart::RequireResume {
        session_id: "prior".into(),
    }
}
fn prefer() -> SessionStart {
    SessionStart::PreferResume {
        session_id: "prior".into(),
    }
}

#[tokio::test]
async fn restore_identifies_replay_and_rejects_early_prompts() {
    let (mut peer, mut agent) = Peer::new(require());
    assert_eq!(
        agent
            .handle
            .prompt("early".into(), PromptOrigin::Person)
            .await,
        Err(PromptRefused::Closed)
    );
    peer.init(true).await;
    let id = peer.setup("session/load").await;
    peer.update("prior").await;
    assert!(matches!(
        agent.events.recv().await,
        Some(AcpEvent::Replaying)
    ));
    assert!(matches!(
        agent.events.recv().await,
        Some(AcpEvent::AgentMessage { .. })
    ));
    assert_eq!(
        agent
            .handle
            .prompt("early".into(), PromptOrigin::Host)
            .await,
        Err(PromptRefused::Closed)
    );
    peer.send(json!({"id":id,"result":{}})).await;
    assert!(
        matches!(agent.events.recv().await,Some(AcpEvent::Ready(info)) if info.loaded && info.session_id=="prior" && info.fallback.is_none())
    );
    agent.shutdown().await.unwrap();
}

#[tokio::test]
async fn strict_or_uncertain_load_never_calls_new() {
    let (mut p, a) = Peer::new(require());
    p.init(false).await;
    p.failed(a, LoadFailure::Unsupported).await;
    for (start, body, why) in [
        (
            prefer(),
            json!({"error":{"code":-32002,"message":"resource"}}),
            LoadFailure::Ambiguous,
        ),
        (
            require(),
            json!({"error":{"code":-32002,"message":"missing","data":{"sessionId":"prior"}}}),
            LoadFailure::Missing,
        ),
        (
            prefer(),
            json!({"error":{"code":-32000,"message":"secret"}}),
            LoadFailure::Rejected,
        ),
        (
            prefer(),
            json!({"result":{"sessionId":"wrong"}}),
            LoadFailure::IdentityMismatch,
        ),
        (prefer(), json!({"result":null}), LoadFailure::Ambiguous),
        (
            prefer(),
            json!({"error":{"code":-32002,"message":"missing","data":{"sessionId":"prior"}}}),
            LoadFailure::PartialReplay,
        ),
    ] {
        let (mut p, a) = Peer::new(start);
        p.init(true).await;
        let mut body = body;
        body["id"] = p.setup("session/load").await;
        if why == LoadFailure::PartialReplay {
            p.update("prior").await;
        }
        p.send(body).await;
        p.failed(a, why).await;
    }
    let (mut p, a) = Peer::new(require());
    p.init(true).await;
    p.setup("session/load").await;
    p.update("other").await;
    p.failed(a, LoadFailure::IdentityMismatch).await;
}

#[tokio::test(start_paused = true)]
async fn setup_deadline_and_shutdown() {
    let (mut p, a) = Peer::new(prefer());
    p.init(true).await;
    p.setup("session/load").await;
    tokio::time::advance(std::time::Duration::from_secs(121)).await;
    p.failed(a, LoadFailure::Timeout).await;
    let (mut p, a) = Peer::new(require());
    p.recv().await;
    a.shutdown().await.unwrap();
    let (mut p, a) = Peer::new(require());
    p.recv().await;
    tokio::time::advance(std::time::Duration::from_secs(121)).await;
    assert!(a.task.await.unwrap().is_err());
}

#[tokio::test]
async fn definitive_absence_falls_back_and_late_updates_stay_out() {
    for supported in [false, true] {
        let (mut p, mut a) = Peer::new(prefer());
        p.init(supported).await;
        let fallback = if supported {
            let id = p.setup("session/load").await;
            p.send(json!({"id":id,"error":{"code":-32002,"message":"missing","data":{"sessionId":"prior"}}}))
                .await;
            assert!(matches!(a.events.recv().await, Some(AcpEvent::Replaying)));
            LoadFailure::Missing
        } else {
            LoadFailure::Unsupported
        };
        let id = p.setup("session/new").await;
        p.send(json!({"id":id,"result":{"sessionId":"fresh"}}))
            .await;
        assert!(
            matches!(a.events.recv().await,Some(AcpEvent::Ready(info)) if !info.loaded && info.fallback==Some(fallback))
        );
        a.handle
            .prompt("go".into(), PromptOrigin::Person)
            .await
            .unwrap();
        let call = p.recv().await;
        p.update("prior").await;
        p.send(json!({"id":call["id"],"result":{"stopReason":"future"}}))
            .await;
        assert!(matches!(
            a.events.recv().await,
            Some(AcpEvent::TurnStarted { .. })
        ));
        assert!(matches!(
            a.events.recv().await,
            Some(AcpEvent::TurnEnded {
                stop_reason: Some(StopReason::Other),
                ..
            })
        ));
        a.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn invalid_negotiation_and_dropped_receivers() {
    for result in [
        json!({"protocolVersion":2,"agentCapabilities":{}}),
        json!({"protocolVersion":1}),
        json!({"protocolVersion":1,"agentCapabilities":{"loadSession":"yes"}}),
    ] {
        let (mut p, a) = Peer::new(SessionStart::New);
        let request = p.recv().await;
        p.send(json!({"id":request["id"],"result":result})).await;
        assert!(a.task.await.unwrap().is_err());
    }
    let (mut p, a) = Peer::new(SessionStart::New);
    p.recv().await;
    drop(a.events);
    a.task.await.unwrap().unwrap();
    let (mut p, a) = Peer::new(SessionStart::New);
    p.recv().await;
    drop(a.handle);
    a.task.await.unwrap().unwrap();
    let (mut p, a) = Peer::new(SessionStart::New);
    p.recv().await;
    drop(p);
    assert!(a.task.await.unwrap().is_err());
}

#[tokio::test]
async fn during_cancellation_late_permissions_cannot_be_granted() {
    let (mut p, mut a) = Peer::new(SessionStart::New);
    p.init(false).await;
    let id = p.setup("session/new").await;
    p.send(json!({"id":id,"result":{"sessionId":"s"}})).await;
    assert!(matches!(a.events.recv().await, Some(AcpEvent::Ready(_))));
    a.handle
        .prompt("test".into(), PromptOrigin::Person)
        .await
        .unwrap();
    let prompt = p.recv().await;
    assert!(a.handle.send(AcpCommand::Cancel));
    assert_eq!(p.recv().await["method"], "session/cancel");
    p.send(json!({"id":"late","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"x","kind":"edit"},"options":[{"optionId":"a","kind":"allow_once","name":"allow"}]}})).await;
    assert_eq!(p.recv().await["result"]["outcome"]["outcome"], "cancelled");
    p.send(json!({"id":prompt["id"],"result":{}})).await;
    assert!(matches!(
        a.events.recv().await,
        Some(AcpEvent::TurnStarted { .. })
    ));
    assert!(matches!(
        a.events.recv().await,
        Some(AcpEvent::TurnEnded { error: Some(_), .. })
    ));
    a.shutdown().await.unwrap();
}

#[tokio::test]
async fn bounded_events_reserve_a_terminal_error() {
    let (mut p, mut a) = Peer::new(SessionStart::New);
    p.init(false).await;
    let id = p.setup("session/new").await;
    p.send(json!({"id":id,"result":{"sessionId":"s"}})).await;
    assert!(matches!(a.events.recv().await, Some(AcpEvent::Ready(_))));
    a.handle
        .prompt("test".into(), PromptOrigin::Person)
        .await
        .unwrap();
    p.recv().await;
    for _ in 0..127 {
        p.update("s").await;
    }
    assert!(a.task.await.unwrap().is_err());
    let mut last = None;
    while let Some(e) = a.events.recv().await {
        last = Some(e);
    }
    assert!(matches!(last, Some(AcpEvent::Closed { error: Some(_) })));
}

#[tokio::test]
async fn contradictory_rpc_fields_fail_closed() {
    for error in [
        r#"{"code":-32000,"code":-32002,"message":"unknown","data":{"sessionId":"prior"}}"#,
        r#"{"code":-32002,"message":"unknown","data":{"sessionId":"other","session\u0049d":"prior"}}"#,
    ] {
        let (mut p, a) = Peer::new(prefer());
        p.init(true).await;
        let id = p.setup("session/load").await;
        p.0.get_mut()
            .write_all(
                format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{error}}}\n").as_bytes(),
            )
            .await
            .unwrap();
        p.failed(a, LoadFailure::Ambiguous).await;
    }
}

#[tokio::test]
async fn large_merged_tool_snapshot_fails_before_queue_amplification() {
    let (mut p, mut a) = Peer::new(SessionStart::New);
    p.init(false).await;
    let id = p.setup("session/new").await;
    p.send(json!({"id":id,"result":{"sessionId":"s"}})).await;
    assert!(matches!(a.events.recv().await, Some(AcpEvent::Ready(_))));
    a.handle
        .prompt("test".into(), PromptOrigin::Person)
        .await
        .unwrap();
    p.recv().await;
    p.send(json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"t","title":"read","rawInput":"x".repeat(128*1024)}}})).await;
    assert!(a.task.await.unwrap().is_err());
}

#[tokio::test]
async fn abort_and_detached_task_release_the_transport() {
    for abort in [true, false] {
        let (mut peer, agent) = Peer::new(SessionStart::New);
        peer.recv().await;
        if abort {
            agent.task.abort();
            assert!(agent.task.await.unwrap_err().is_cancelled());
        } else {
            drop(agent.task);
            drop(agent.handle);
        }
        let mut line = String::new();
        assert_eq!(peer.0.read_line(&mut line).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn grants_are_bound_to_a_single_connection_and_option() {
    let mut live = Vec::new();
    for _ in 0..2 {
        let (mut peer, mut agent) = Peer::new(SessionStart::New);
        peer.init(false).await;
        let id = peer.setup("session/new").await;
        peer.send(json!({"id":id,"result":{"sessionId":"same"}}))
            .await;
        assert!(matches!(
            agent.events.recv().await,
            Some(AcpEvent::Ready(_))
        ));
        agent
            .handle
            .prompt("ask".into(), PromptOrigin::Host)
            .await
            .unwrap();
        peer.recv().await;
        peer.send(
            json!({"id":"repeat","method":"session/request_permission","params":{
                "sessionId":"same","toolCall":{"toolCallId":"t","kind":"edit"},
                "options":[{"optionId":"a","kind":"allow_once","name":"allow"}]
            }}),
        )
        .await;
        assert!(matches!(
            agent.events.recv().await,
            Some(AcpEvent::TurnStarted { .. })
        ));
        let Some(AcpEvent::PermissionRequested { id, .. }) = agent.events.recv().await else {
            panic!("expected pending request")
        };
        live.push((peer, agent, id));
    }
    let (_old_peer, old, old_id) = live.remove(0);
    let (mut peer, new, new_id) = live.remove(0);
    old.shutdown().await.unwrap();
    let choice = |s: &str| PermissionOutcome::Selected {
        option_id: s.into(),
    };
    assert!(
        !new.handle
            .resolve(old_id, choice("a"), Resolver::Local)
            .await
    );
    assert!(
        !new.handle
            .resolve(new_id, choice("b"), Resolver::Local)
            .await
    );
    assert!(
        new.handle
            .resolve(new_id, choice("a"), Resolver::Local)
            .await
    );
    assert_eq!(peer.recv().await["result"]["outcome"]["optionId"], "a");
    new.shutdown().await.unwrap();
}

#[tokio::test]
async fn malformed_history_and_termination_do_not_restore() {
    for update in [
        json!({"sessionUpdate":"agent_message_chunk","content":false}),
        json!({"sessionUpdate":"tool_call","toolCallId":""}),
        json!({"sessionUpdate":"usage_update","size":42}),
    ] {
        let (mut p, a) = Peer::new(require());
        p.init(true).await;
        p.setup("session/load").await;
        p.send(json!({"method":"session/update","params":{"sessionId":"prior","update":update}}))
            .await;
        p.failed(a, LoadFailure::Ambiguous).await;
    }
    let (mut p, a) = Peer::new(prefer());
    p.init(true).await;
    p.setup("session/load").await;
    drop(p);
    assert_eq!(
        a.task
            .await
            .unwrap()
            .unwrap_err()
            .downcast_ref::<LoadFailure>(),
        Some(&LoadFailure::Ambiguous)
    );
    let (mut p, mut a) = Peer::new(prefer());
    p.init(true).await;
    p.setup("session/load").await;
    assert!(a.handle.send(AcpCommand::Cancel));
    a.task.await.unwrap().unwrap();
    while let Some(event) = a.events.recv().await {
        assert!(!matches!(event, AcpEvent::Ready(_)))
    }
    assert_eq!(p.0.read_line(&mut String::new()).await.unwrap(), 0);
}

#[tokio::test]
async fn queued_prompts_cannot_consume_the_cancellation_slot() {
    let (mut p, mut a) = Peer::new(SessionStart::New);
    p.init(false).await;
    let id = p.setup("session/new").await;
    p.send(json!({"id":id,"result":{"sessionId":"native"}}))
        .await;
    assert!(matches!(a.events.recv().await, Some(AcpEvent::Ready(_))));
    let submit = || {
        a.handle.send(AcpCommand::Prompt {
            text: "fixture".into(),
            origin: PromptOrigin::Person,
            reply: None,
        })
    };
    for _ in 0..63 {
        assert!(submit())
    }
    assert!(!submit());
    assert!(a.handle.send(AcpCommand::Cancel));
    assert_eq!(p.recv().await["method"], "session/prompt");
    assert_eq!(p.recv().await["method"], "session/cancel");
    a.shutdown().await.unwrap();
}
