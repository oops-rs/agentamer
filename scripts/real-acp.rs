//! Built by real-acp.py in a temporary workspace, never run with a real profile.
use agentamer::acp::*;
use agentamer::transcript::{
    ContextSnapshot, Cursor, Diagnostic, Kind, Limits, Source, Transcript,
};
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
                    assert!(
                        !app.handle
                            .resolve(id, PermissionOutcome::Cancelled, Resolver::Local)
                            .await
                    );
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

fn verify(root: &std::path::Path, id: &str, turns: u64, missing: bool) -> anyhow::Result<()> {
    let reader = Transcript::open(Source::agy_home(root, id)?)?;
    let mut cursor = Cursor::default();
    let mut snapshot = ContextSnapshot::default();
    let mut errors = 0;
    loop {
        let batch = reader.poll(
            &cursor,
            Limits {
                records: 1,
                ..Default::default()
            },
        )?;
        for event in &batch.events {
            assert!(event.session_id.as_deref() == Some(id));
            if event.kind == Kind::Diagnostic(Diagnostic::MissingIdentity) {
                errors += 1;
            }
            snapshot.observe(event);
        }
        cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next)?)?;
        if !batch.more {
            break;
        }
    }
    assert!(reader.poll(&cursor, Limits::default())?.events.is_empty());
    assert!(snapshot == reader.context_snapshot()?);
    if missing {
        assert_eq!(errors, 1);
        assert_eq!(snapshot.requests, 0);
        assert_eq!(snapshot.recorded.input, None);
    } else {
        assert_eq!(snapshot.diagnostics, 0);
        assert_eq!(snapshot.requests, turns * 2);
        assert_eq!(snapshot.recorded.input, Some(turns * 202));
        assert_eq!(snapshot.recorded.output, Some(turns * 28));
    }
    assert_eq!(snapshot.tool_calls, turns);
    assert_eq!(snapshot.tool_results, turns);
    assert_eq!(snapshot.volume.results, turns * 64);
    println!(
        "native requests={} tools={} missing_ids={errors}",
        snapshot.requests, snapshot.tool_calls
    );
    Ok(())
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
        // The parent supplies only the disposable environment, including the loopback URL.
        cfg.clear_env = false;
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
    verify(&root, &info.session_id, 1, false)?;
    let source = Source::agy_home(&root, &info.session_id)?;
    let reader = Transcript::open(source.clone())?;
    let first = reader.poll(&Cursor::default(), Limits::default())?;
    assert!(!first.more);
    let saved = serde_json::to_vec(&first.next)?;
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
    verify(&root, &info.session_id, 2, false)?;
    let reader = Transcript::open(source)?;
    match reader.poll(&serde_json::from_slice(&saved)?, Limits::default()) {
        Ok(tail) => {
            let mut combined = ContextSnapshot::default();
            for event in first.events.iter().chain(&tail.events) {
                combined.observe(event);
            }
            assert!(!tail.more && combined == reader.context_snapshot()?);
            println!("native cursor survived restoration");
        }
        Err(agentamer::transcript::Error::Reset) => {
            println!("native source reset on restore, full reconciliation verified")
        }
        Err(e) => return Err(e.into()),
    }
    println!("load, identity, permission, end_turn, shutdown verified");
    std::fs::write(root.join("identity"), info.session_id)?;

    let mut app = spawn(&command, config("cancel"))?;
    ready(&mut app).await;
    turn(&mut app, true, None).await;
    app.shutdown().await?;
    println!("cancel verified");

    // No MCP descriptor and no response ID. Neither source should invent activity.
    std::fs::write(root.join("no-mcp"), b"")?;
    let mut without_mcp = config("unused");
    without_mcp.mcp_servers.clear();
    let mut app = spawn(&command, without_mcp)?;
    let negative = ready(&mut app).await;
    assert!(
        app.handle
            .prompt("Reply ok".into(), PromptOrigin::Person)
            .await
            .is_ok()
    );
    loop {
        match app.events.recv().await {
            Some(AcpEvent::TurnEnded {
                stop_reason: Some(StopReason::EndTurn),
                error: None,
                ..
            }) => break,
            Some(
                AcpEvent::PermissionRequested { .. }
                | AcpEvent::Closed { .. }
                | AcpEvent::TurnEnded { .. },
            )
            | None => anyhow::bail!("no-MCP control failed"),
            _ => {}
        }
    }
    app.shutdown().await?;
    verify(&root, &negative.session_id, 0, true)?;
    std::fs::remove_file(root.join("no-mcp"))?;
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
