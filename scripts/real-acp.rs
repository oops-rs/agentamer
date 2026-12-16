//! Built by real-acp.py in a temporary workspace, never run with a real profile.
use agentamer::acp::*;
use serde_json::json;
use std::{env, ffi::OsString, path::PathBuf, process::Stdio};

async fn ready(app: &mut Spawned) -> SessionInfo {
    while let Some(event) = app.events.recv().await {
        if let AcpEvent::Ready(info) = event {
            return info;
        }
    }
    panic!("session setup failed")
}

async fn turn(app: &mut Spawned, cancel: bool, mut interrupt: Option<&mut tokio::process::Child>) {
    let Ok(index) = app
        .handle
        .prompt("Run the probe.".into(), PromptOrigin::Person)
        .await
    else {
        panic!("prompt refused")
    };
    let expect_exit = interrupt.is_some();
    let mut requested = false;
    let mut resolved = false;
    while let Some(event) = app.events.recv().await {
        match event {
            AcpEvent::PermissionRequested { id, request } => {
                assert!(!requested);
                requested = true;
                if let Some(child) = interrupt.take() {
                    child.kill().await.expect("stop isolated fixture");
                } else if cancel {
                    assert!(app.handle.send(AcpCommand::Cancel));
                } else {
                    let option = request
                        .options
                        .into_iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                        .expect("no allow_once");
                    let outcome = PermissionOutcome::Selected {
                        option_id: option.option_id,
                    };
                    assert!(app.handle.resolve(id, outcome, Resolver::Local).await);
                }
            }
            AcpEvent::PermissionResolved { resolver, .. } => {
                resolved = if cancel {
                    resolver == Resolver::TurnCancelled
                } else {
                    resolver == Resolver::Local
                };
            }
            AcpEvent::TurnEnded {
                turn,
                stop_reason,
                error,
            } => {
                assert!(requested && resolved && error.is_none());
                assert_eq!(turn, index);
                assert_eq!(
                    stop_reason,
                    Some(if cancel {
                        StopReason::Cancelled
                    } else {
                        StopReason::EndTurn
                    })
                );
                return;
            }
            AcpEvent::Closed { error: Some(_) }
                if expect_exit && requested && interrupt.is_none() =>
            {
                return;
            }
            _ => {}
        }
    }
    panic!("turn ended without result");
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let root = PathBuf::from(env::var_os("HOME").unwrap());
    let command: Vec<OsString> = vec![
        args[0].clone(),
        "acp".into(),
        "--process-per-session".into(),
        "--disable-telemetry".into(),
        "--gemini-dir".into(),
        ".gemini".into(),
        "--app-data-dir".into(),
        "antigravity-cli".into(),
    ];
    let config = |marker: &str| {
        let mut cfg = Config::new(env::current_dir().unwrap());
        cfg.mcp_servers.push(json!({
            "name": "fixture",
            "command": args[1].to_str(),
            "args": ["-I", args[2].to_str(), "--mcp", root.join(marker)],
            "env": []
        }));
        cfg
    };
    let mut app = spawn(&command, config("0"))?;
    let info = ready(&mut app).await;
    assert!(info.load_session && !info.loaded && !info.session_id.is_empty());
    turn(&mut app, false, None).await;
    app.shutdown().await?;
    println!("new, permission, end_turn, shutdown verified");
    let mut cfg = config("1");
    cfg.session = SessionStart::RequireResume {
        session_id: info.session_id.clone(),
    };
    let mut app = spawn(&command, cfg)?;
    let loaded = ready(&mut app).await;
    assert!(loaded.loaded && loaded.session_id == info.session_id && loaded.fallback.is_none());
    turn(&mut app, false, None).await;
    app.shutdown().await?;
    println!("load, identity, permission, end_turn, shutdown verified");
    std::fs::write(root.join("identity"), info.session_id)?;

    let mut app = spawn(&command, config("cancel"))?;
    ready(&mut app).await;
    turn(&mut app, true, None).await;
    app.shutdown().await?;
    println!("cancel verified");

    let mut child = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut app = start(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        config("exit"),
        None,
    );
    ready(&mut app).await;
    turn(&mut app, false, Some(&mut child)).await;
    assert!(app.task.await?.is_err());
    println!("agent exit during turn verified");
    Ok(())
}
