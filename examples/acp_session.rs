//! Run with `cargo run --no-default-features --features acp-test-support --example acp_session`.
//! The executable launches itself as a scripted agent. No model or credentials.
//! For a standalone stdio peer, run the built `acp_session --fake-acp`.
use agentamer::acp::{
    fake::{self, FakeOptions},
    *,
};
use anyhow::{Context, Result, ensure};
use tokio::io::{duplex, split};

fn connect(config: Config, load_session: bool) -> Spawned {
    let (client, agent) = duplex(64 * 1024);
    let (read, write) = split(agent);
    tokio::spawn(fake::serve(read, write, FakeOptions { load_session }));
    let (read, write) = split(client);
    start(read, write, config, None)
}

async fn next(client: &mut Spawned) -> Result<AcpEvent> {
    client.events.recv().await.context("session closed")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--fake-acp")
    {
        return fake::serve_stdio(FakeOptions::default()).await;
    }
    let workspace = tempfile::tempdir()?;
    let config = Config::new(workspace.path().canonicalize()?);
    let mut child_config = config.clone();
    child_config.clear_env = true;
    let command = [
        std::env::current_exe()?.into_os_string(),
        "--fake-acp".into(),
    ];
    let mut client = spawn(&command, child_config)?;
    let session_id = loop {
        match next(&mut client).await? {
            AcpEvent::Ready(info) => break info.session_id,
            AcpEvent::Closed { .. } => anyhow::bail!("setup failed"),
            _ => {}
        }
    };
    // Only the synthetic agent's ID is printed. Keep real session IDs private.
    println!("Ready {session_id}");
    for text in ["hello", "permit edit", "wait"] {
        let turn = client
            .handle
            .prompt(text.into(), PromptOrigin::Person)
            .await
            .map_err(|_| anyhow::anyhow!("prompt refused"))?;
        loop {
            match next(&mut client).await? {
                AcpEvent::AgentMessage { text: chunk } => {
                    println!("Received {} bytes", chunk.len());
                    if text == "wait" {
                        ensure!(client.handle.send(AcpCommand::Cancel));
                    }
                }
                AcpEvent::PermissionRequested { id, request } => {
                    // Synthetic demo only. A real host asks its authorized decision maker.
                    ensure!(text == "permit edit" && request.tool_call.kind == ToolKind::Edit);
                    let allow = request
                        .option(PermissionOptionKind::AllowOnce)
                        .context("missing option")?;
                    let outcome = PermissionOutcome::Selected {
                        option_id: allow.option_id.clone(),
                    };
                    ensure!(client.handle.resolve(id, outcome, Resolver::Local).await);
                }
                AcpEvent::TurnEnded {
                    turn: ended,
                    stop_reason,
                    error,
                } => {
                    ensure!(ended == turn && error.is_none());
                    ensure!(
                        stop_reason
                            == Some(if text == "wait" {
                                StopReason::Cancelled
                            } else {
                                StopReason::EndTurn
                            })
                    );
                    println!("Turn {ended} ended {stop_reason:?}");
                    break;
                }
                AcpEvent::Closed { .. } => anyhow::bail!("unexpected disconnect"),
                _ => {}
            }
        }
    }
    client.shutdown().await?;

    for (load_session, requested, expected) in [
        (false, session_id, LoadFailure::Unsupported),
        (true, "missing".into(), LoadFailure::Missing),
    ] {
        let mut resume = config.clone();
        resume.session = SessionStart::RequireResume {
            session_id: requested,
        };
        let mut client = connect(resume, load_session);
        while let Some(event) = client.events.recv().await {
            ensure!(
                !matches!(event, AcpEvent::Ready(_)),
                "unexpected new session"
            );
        }
        let failure = client
            .shutdown()
            .await
            .expect_err("required load must fail");
        ensure!(failure.downcast_ref::<LoadFailure>() == Some(&expected));
        println!("Required resume failed safely ({expected:?})");
    }
    Ok(())
}
