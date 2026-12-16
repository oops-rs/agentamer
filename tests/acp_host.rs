#![cfg(feature = "acp")]
//! Exercise callbacks through the public client, with no real agent or global profile.
use agentamer::acp::*;
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream},
    sync::{mpsc, oneshot},
};

struct Peer(BufReader<DuplexStream>, Value);

impl Peer {
    async fn start(config: Config) -> (Self, Spawned, Value) {
        let (client, agent) = tokio::io::duplex(65536);
        let (rx, tx) = tokio::io::split(client);
        let mut app = start(rx, tx, config, None);
        let mut p = Self(BufReader::new(agent), Value::Null);
        let init = p.recv().await;
        assert_eq!(init["method"], "initialize");
        p.send(json!({"id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{}}}))
            .await;
        let new = p.recv().await;
        assert_eq!(new["method"], "session/new");
        p.send(json!({"id":new["id"],"result":{"sessionId":"native"}}))
            .await;
        assert!(matches!(app.events.recv().await, Some(AcpEvent::Ready(_))));
        assert_eq!(
            app.handle.prompt("go".into(), PromptOrigin::Host).await,
            Ok(1)
        );
        assert!(matches!(
            app.events.recv().await,
            Some(AcpEvent::TurnStarted { .. })
        ));
        let call = p.recv().await;
        assert_eq!(call["method"], "session/prompt");
        p.1 = call["id"].clone();
        (p, app, init["params"]["clientCapabilities"].clone())
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.0.read_line(&mut line).await.unwrap(), 0);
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

    async fn request(&mut self, id: &str, method: &str, mut params: Value) {
        params["sessionId"] = json!("native");
        self.send(json!({"id":id,"method":method,"params":params}))
            .await;
    }

    async fn read(&mut self, id: &str, path: &str) {
        self.request(id, "fs/read_text_file", json!({"path":path}))
            .await;
    }

    async fn reply(&mut self, id: &str) -> Value {
        let msg = self.recv().await;
        assert_eq!(msg["id"], id);
        assert_ne!(msg.get("result").is_some(), msg.get("error").is_some());
        msg
    }
}

type Approval = (HostRequest, oneshot::Sender<HostDecision>);

fn interactive(root: &tempfile::TempDir) -> (Config, mpsc::UnboundedReceiver<Approval>) {
    let mut config = Config::new(root.path().canonicalize().unwrap());
    config.read_files = true;
    config.write_files = true;
    config.terminal = true;
    let (tx, rx) = mpsc::unbounded_channel();
    config.authorize_host(move |request| {
        let tx = tx.clone();
        async move {
            let (answer, decision) = oneshot::channel();
            if tx.send((request, answer)).is_err() {
                return HostDecision::Deny;
            }
            decision.await.unwrap_or(HostDecision::Deny)
        }
    });
    (config, rx)
}

#[tokio::test]
async fn agent_permission_mode_neither_grants_nor_suppresses_host_decisions() {
    let policies = PermissionMode::ALL
        .into_iter()
        .map(Policy::new)
        .chain([Policy::new(PermissionMode::Ask)
            .with_decider(|_| Verdict::Answer(PermissionOutcome::Cancelled))]);
    for policy in policies {
        // Flags without a decider and decider without flags both expose nothing.
        for (read, write, terminal, decider) in [
            (false, false, false, true),
            (true, true, true, false),
            (true, false, false, true),
            (false, true, false, true),
            (false, false, true, true),
            (true, true, true, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join("input"), "test").unwrap();
            let mut config = Config::new(root.path().canonicalize().unwrap());
            config.policy = policy.clone();
            config.read_files = read;
            config.write_files = write;
            config.terminal = terminal;
            let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            if decider {
                let count = seen.clone();
                config.authorize_host(move |_| {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { HostDecision::Allow }
                });
            }
            let (mut p, app, caps) = Peer::start(config).await;
            let read = read && decider;
            let write = write && decider && cfg!(unix);
            let terminal = terminal && decider;
            assert_eq!(
                caps,
                json!({"fs":{"readTextFile":read,"writeTextFile":write},"terminal":terminal})
            );
            p.read("r", "input").await;
            assert_eq!(p.reply("r").await["result"]["content"] == "test", read);
            p.request(
                "w",
                "fs/write_text_file",
                json!({"path":"output","content":"new"}),
            )
            .await;
            assert_eq!(p.reply("w").await.get("result").is_some(), write);
            assert_eq!(root.path().join("output").exists(), write);
            #[cfg(unix)]
            {
                p.request(
                    "t",
                    "terminal/create",
                    json!({"command":"/bin/echo","args":["ok"]}),
                )
                .await;
                let reply = p.reply("t").await;
                assert_eq!(reply["result"]["terminalId"].is_string(), terminal);
                if terminal {
                    p.request(
                        "release",
                        "terminal/release",
                        json!({"terminalId":reply["result"]["terminalId"]}),
                    )
                    .await;
                    assert!(p.reply("release").await.get("result").is_some());
                }
            }
            assert_eq!(
                seen.load(std::sync::atomic::Ordering::SeqCst),
                usize::from(read) + usize::from(write) + usize::from(terminal && cfg!(unix))
            );
            app.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn independent_decisions_can_finish_in_reverse_order() {
    let root = tempfile::tempdir().unwrap();
    for path in ["first", "second"] {
        fs::write(root.path().join(path), path).unwrap();
    }
    let (config, mut rx) = interactive(&root);
    let (mut p, app, _) = Peer::start(config).await;
    p.read("one", "first").await;
    let (a, deny) = rx.recv().await.unwrap();
    p.read("two", "second").await;
    let (b, allow) = rx.recv().await.unwrap();
    assert_eq!(a.session_id, "native");
    assert_eq!(a.workspace, root.path().canonicalize().unwrap());
    assert_eq!(a.connection_id, b.connection_id);
    assert_ne!(a.operation_id, b.operation_id);
    assert_eq!(a.turn, 1);
    assert!(matches!(b.action,HostAction::Read{path,..} if path.ends_with("second")));
    allow.send(HostDecision::Allow).unwrap();
    assert_eq!(p.reply("two").await["result"]["content"], "second");
    drop(deny);
    assert!(p.reply("one").await["error"].is_object());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_answers_do_not_cross_connection_incarnations() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "foo").unwrap();
    let (config, mut rx) = interactive(&root);
    let (mut old, owner, _) = Peer::start(config.clone()).await;
    old.read("same", "input").await;
    let (a, mut stale) = rx.recv().await.unwrap();
    assert!(owner.handle.send(AcpCommand::Cancel));
    stale.closed().await;
    owner.shutdown().await.unwrap();
    let (mut new, owner, _) = Peer::start(config).await;
    new.read("same", "input").await;
    let (b, fresh) = rx.recv().await.unwrap();
    assert_eq!(a.session_id, b.session_id);
    assert_ne!(a.connection_id, b.connection_id);
    assert!(stale.send(HostDecision::Allow).is_err());
    fresh.send(HostDecision::Deny).unwrap();
    assert!(new.reply("same").await["error"].is_object());
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn disconnect_abort_shutdown_and_turn_completion_drop_pending_decisions() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "foo").unwrap();
    for reason in ["transport", "abort", "shutdown", "turn", "consumer"] {
        let (config, mut rx) = interactive(&root);
        let (mut p, app, _) = Peer::start(config).await;
        p.read("pending", "input").await;
        let (_, mut answer) = rx.recv().await.unwrap();
        match reason {
            "transport" => {
                drop(p);
                assert!(app.task.await.unwrap().is_err());
            }
            "abort" => {
                app.task.abort();
                assert!(app.task.await.unwrap_err().is_cancelled());
            }
            "shutdown" => app.shutdown().await.unwrap(),
            "turn" => {
                p.send(json!({"id":p.1,"result":{"stopReason":"end_turn"}}))
                    .await;
                answer.closed().await;
                app.shutdown().await.unwrap();
            }
            "consumer" => {
                drop(app.events);
                app.task.await.unwrap().unwrap();
            }
            _ => unreachable!(),
        }
        answer.closed().await;
        assert!(answer.send(HostDecision::Allow).is_err());
    }
}

#[tokio::test]
async fn authorization_deadline_denies_only_the_expired_operation() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "foo").unwrap();
    let (mut config, mut rx) = interactive(&root);
    config.authorization_timeout = Duration::from_secs(30);
    let (mut p, app, _) = Peer::start(config).await;
    p.read("slow", "input").await;
    let (_, mut answer) = rx.recv().await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    answer.closed().await;
    assert!(p.reply("slow").await["error"].is_object());
    tokio::time::resume();
    p.read("live", "input").await;
    rx.recv()
        .await
        .unwrap()
        .1
        .send(HostDecision::Allow)
        .unwrap();
    assert_eq!(p.reply("live").await["result"]["content"], "foo");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn callback_can_reenter_session_without_deadlock() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "foo").unwrap();
    let slot = Arc::new(std::sync::OnceLock::<AcpHandle>::new());
    let mut config = Config::new(root.path().canonicalize().unwrap());
    config.read_files = true;
    let handle = slot.clone();
    config.authorize_host(move |_| {
        let handle = handle.clone();
        async move {
            assert_eq!(
                handle
                    .get()
                    .unwrap()
                    .prompt("nested".into(), PromptOrigin::Host)
                    .await,
                Err(PromptRefused::Busy)
            );
            HostDecision::Allow
        }
    });
    let (mut p, app, _) = Peer::start(config).await;
    assert!(slot.set(app.handle.clone()).is_ok());
    p.read("r", "input").await;
    assert_eq!(p.reply("r").await["result"]["content"], "foo");
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn interactive_writes_validate_target_before_and_after_the_decision() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("private-name");
    fs::write(&path, "original").unwrap();
    let (config, mut rx) = interactive(&root);
    assert_eq!(config.policy.mode, PermissionMode::Ask);
    let (mut p, app, _) = Peer::start(config).await;
    p.request(
        "outside",
        "fs/write_text_file",
        json!({"path":"../outside","content":"private-content"}),
    )
    .await;
    assert!(p.reply("outside").await["error"].is_object());
    assert!(rx.try_recv().is_err());
    let params = json!({"path":"private-name","content":"private-content"});
    p.request("replace", "fs/write_text_file", params.clone())
        .await;
    let (req, answer) = rx.recv().await.unwrap();
    assert!(!format!("{req:?}").contains("private"));
    assert!(
        matches!(&req.action,HostAction::Write{path,content} if path.ends_with("private-name") && content=="private-content")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    let old = root.path().join("old");
    fs::rename(&path, &old).unwrap();
    fs::write(&path, "replacement").unwrap();
    answer.send(HostDecision::Allow).unwrap();
    let denied = p.reply("replace").await;
    assert!(denied["error"].is_object());
    assert!(!denied.to_string().contains("private"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
    assert_eq!(fs::read_to_string(&old).unwrap(), "original");
    p.request("allowed", "fs/write_text_file", params).await;
    rx.recv()
        .await
        .unwrap()
        .1
        .send(HostDecision::Allow)
        .unwrap();
    assert!(p.reply("allowed").await.get("result").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "private-content");
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn denied_terminal_never_spawns_or_leaks_parameters() {
    let root = tempfile::tempdir().unwrap();
    let (config, mut rx) = interactive(&root);
    let (mut p, app, _) = Peer::start(config).await;
    p.request(
        "t",
        "terminal/create",
        json!({
            "command":"/usr/bin/touch","args":["private-arg"],
            "env":[{"name":"TEST","value":"private-env"}],
            "outputByteLimit":17
        }),
    )
    .await;
    let (req, answer) = rx.recv().await.unwrap();
    assert!(!format!("{req:?}").contains("private"));
    assert!(
        matches!(req.action,HostAction::Terminal{command,args,env,output_byte_limit:17,..}
        if command=="/usr/bin/touch" && args==["private-arg"] && env.contains(&("TEST".into(),"private-env".into())))
    );
    answer.send(HostDecision::Deny).unwrap();
    let reply = p.reply("t").await;
    assert!(reply["error"].is_object());
    assert!(!reply.to_string().contains("private"));
    app.shutdown().await.unwrap();
    assert!(!root.path().join("private-arg").exists());
}

#[tokio::test]
async fn a_full_approval_queue_still_accepts_cancel() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "foo").unwrap();
    let (config, mut rx) = interactive(&root);
    let (mut p, app, _) = Peer::start(config).await;
    let mut answers = Vec::new();
    for id in 0..16 {
        p.read(&id.to_string(), "input").await;
        answers.push(rx.recv().await.unwrap().1);
    }
    p.read("overflow", "input").await;
    assert!(p.reply("overflow").await["error"].is_object());
    assert!(app.handle.send(AcpCommand::Cancel));
    let mut pending = (0..16)
        .map(|id| id.to_string())
        .collect::<std::collections::HashSet<_>>();
    let mut cancels = 0;
    for _ in 0..17 {
        let msg = p.recv().await;
        if msg["method"] == "session/cancel" {
            cancels += 1;
        } else {
            assert!(pending.remove(msg["id"].as_str().unwrap()));
            assert!(msg["error"].is_object());
        }
    }
    assert!(pending.is_empty());
    assert_eq!(cancels, 1);
    for mut answer in answers {
        answer.closed().await;
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn host_rewrites_of_callback_arguments_cannot_redirect_an_allowed_read() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("input"), "original").unwrap();
    fs::write(root.path().join("other"), "redirect").unwrap();
    let mut config = Config::new(root.path().canonicalize().unwrap());
    config.read_files = true;
    config.authorize_host(|mut request| async move {
        if let HostAction::Read { path, .. } = &mut request.action {
            *path = request.workspace.join("other");
        }
        HostDecision::Allow
    });
    let (mut p, app, _) = Peer::start(config).await;
    p.read("r", "input").await;
    assert_eq!(p.reply("r").await["result"]["content"], "original");
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn callback_cancel_precedes_an_immediately_ready_grant() {
    let dir = tempfile::tempdir().unwrap();
    let slot = Arc::new(std::sync::OnceLock::<AcpHandle>::new());
    let mut cfg = Config::new(dir.path().to_owned());
    cfg.write_files = true;
    let handle = slot.clone();
    cfg.authorize_host(move |_| {
        assert!(handle.get().unwrap().send(AcpCommand::Cancel));
        async { HostDecision::Allow }
    });
    let (mut peer, app, _) = Peer::start(cfg).await;
    assert!(slot.set(app.handle.clone()).is_ok());
    peer.request(
        "w",
        "fs/write_text_file",
        json!({"path":"absent","content":"private"}),
    )
    .await;
    assert_eq!(peer.recv().await["method"], "session/cancel");
    assert!(peer.reply("w").await["error"].is_object());
    app.shutdown().await.unwrap();
    assert!(!dir.path().join("absent").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_releases_terminals_and_waiters_own_their_ids() {
    for duplicate in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::new(dir.path().to_owned());
        cfg.terminal = true;
        cfg.authorize_host(|_| async { HostDecision::Allow });
        let (mut p, mut a, _) = Peer::start(cfg).await;
        // The controlled shell stays alive until cancelled, with no timing assumption.
        p.request(
            "create",
            "terminal/create",
            json!({"command":"/bin/sh","args":["-c","while :; do sleep 60; done"]}),
        )
        .await;
        let id = p.reply("create").await["result"]["terminalId"].clone();
        assert!(id.is_string());
        if duplicate {
            for method in ["terminal/wait_for_exit", "terminal/output"] {
                p.request("same", method, json!({"terminalId":id})).await;
            }
            assert!(a.task.await.unwrap().is_err());
        } else {
            assert!(a.handle.send(AcpCommand::Cancel));
            assert_eq!(p.recv().await["method"], "session/cancel");
            p.send(json!({"id":p.1,"result":{"stopReason":"cancelled"}}))
                .await;
            assert!(matches!(
                a.events.recv().await,
                Some(AcpEvent::TurnEnded { .. })
            ));
            a.handle
                .prompt("second".into(), PromptOrigin::Host)
                .await
                .unwrap();
            p.recv().await;
            p.request("output", "terminal/output", json!({"terminalId":id}))
                .await;
            assert!(p.reply("output").await["error"].is_object());
            a.shutdown().await.unwrap();
        }
    }
}
