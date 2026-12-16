// Appended to both extracted suites by acp-differential.py.
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn negotiation_and_rejection() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for resume in [None, Some("restore-1")] {
            let dir = tempfile::tempdir().unwrap();
            let cwd = dir.path().canonicalize().unwrap();
            let mut config = wire_config(cwd.clone(), resume);
            let servers = json!([{"name":"fixture","command":"placeholder","args":[],"env":[]}]);
            config.mcp_servers = servers.as_array().unwrap().clone();
            let (client, agent) = tokio::io::duplex(64 * 1024);
            let (r, w) = tokio::io::split(client);
            let mut spawned = start(r, w, config, None);
            let (r, mut w) = tokio::io::split(agent);
            let mut lines = BufReader::new(r).lines();
            let method = if resume.is_some() {
                "session/load"
            } else {
                "session/new"
            };
            for expected in ["initialize", method, "session/prompt"] {
                let frame: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(frame["jsonrpc"], "2.0");
                assert_eq!(frame["method"], expected);
                let params = &frame["params"];
                let mut reply = json!({"jsonrpc":"2.0","id":frame["id"]});
                if expected == "initialize" {
                    assert_eq!(params["protocolVersion"], 1);
                    assert_eq!(params["clientCapabilities"]["fs"]["readTextFile"], true);
                    assert_eq!(params["clientCapabilities"]["fs"]["writeTextFile"], true);
                    assert_eq!(params["clientCapabilities"]["terminal"], true);
                    reply["result"] =
                        json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}});
                } else if expected == method {
                    assert_eq!(params["cwd"], json!(cwd));
                    assert_eq!(params["mcpServers"], servers);
                    assert_eq!(params.get("sessionId").and_then(Value::as_str), resume);
                    reply["result"] = json!({"sessionId":resume.unwrap_or("new-1")});
                } else {
                    assert_eq!(params["sessionId"], resume.unwrap_or("new-1"));
                    assert_eq!(params["prompt"], json!([{"type":"text","text":"test"}]));
                    reply["error"] = json!({"code":-32602,"message":"fixture rejection"});
                }
                w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                if expected == method {
                    while !matches!(spawned.events.recv().await.unwrap(), AcpEvent::Ready(_)) {}
                    spawned
                        .handle
                        .prompt("test".into(), PromptOrigin::Person)
                        .await
                        .unwrap();
                }
            }
            while !matches!(
                spawned.events.recv().await.unwrap(),
                AcpEvent::TurnEnded { error: Some(_), .. }
            ) {}
            assert!(spawned.handle.send(AcpCommand::Shutdown));
            spawned.task.await.unwrap().unwrap();
            assert!(matches!(
                spawned.events.recv().await,
                Some(AcpEvent::Closed { .. })
            ));
            assert!(spawned.events.recv().await.is_none());
        }
    })
    .await
    .unwrap();
}

#[test]
fn persisted_values_and_policy_differences() {
    use agentamer::acp as new;
    use senate_acp as old;
    assert_eq!(
        json!(new::PermissionMode::ALL),
        json!(old::PermissionMode::ALL)
    );
    for mode in old::PermissionMode::ALL {
        let current: new::PermissionMode = mode.as_str().replace('_', "-").parse().unwrap();
        assert_eq!(current.as_str(), mode.as_str());
        assert_eq!(
            old::Policy::new(mode).may_run(),
            mode != old::PermissionMode::ReadOnly
        );
        assert_eq!(
            old::Policy::new(mode).may_write(),
            mode != old::PermissionMode::ReadOnly
        );
        let mut config = new::Config::new(std::env::current_dir().unwrap());
        config.policy = new::Policy::new(current);
        assert!(!config.terminal && !config.read_files && !config.write_files);
    }
    let fixture = json!({"toolCallId":"x","title":"fixture","kind":"execute","status":"in_progress",
        "content":[{"type":"content","content":{"type":"text","text":"example"}}],
        "rawInput":{"args":[]},"rawOutput":{"exitCode":0}});
    let call = old::ToolCall::parse(&fixture).unwrap();
    let next = new::ToolCall::parse(&fixture).unwrap();
    assert_eq!(json!(call), json!(next));
    assert_eq!(json!(new::PromptOrigin::Host), "host");
    assert_eq!(json!(old::PromptOrigin::Senate), "senate");
    for value in [
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "execute",
        "think",
        "fetch",
        "switch_mode",
        "other",
    ] {
        let left: old::ToolKind = serde_json::from_value(json!(value)).unwrap();
        let right: new::ToolKind = serde_json::from_value(json!(value)).unwrap();
        assert_eq!(json!(left), value);
        assert_eq!(json!(right), value);
    }
}
