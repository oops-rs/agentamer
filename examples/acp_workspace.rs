//! A synthetic approval UI. Replace the single decision with authenticated human input.
use agentamer::acp::*;
use anyhow::{Result, ensure};
use tokio::sync::{mpsc, oneshot};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut config = Config::new(root.clone()); // Ask, no services, cleared agent environment.
    config.read_files = true;
    config.write_files = true;
    let (tx, mut rx) = mpsc::channel::<(HostRequest, oneshot::Sender<HostDecision>)>(4);
    config.authorize_host(move |request| {
        let tx = tx.clone();
        async move {
            if matches!(request.action, HostAction::Read { .. }) {
                return HostDecision::Allow;
            }
            let (reply, answer) = oneshot::channel();
            if tx.send((request, reply)).await.is_err() {
                return HostDecision::Deny;
            }
            answer.await.unwrap_or(HostDecision::Deny)
        }
    });
    let ui = tokio::spawn(async move {
        while let Some((request, reply)) = rx.recv().await {
            let decision = match request.action {
                HostAction::Write { path, content }
                    if path == root.join("notes.txt") && content == "written by fake-acp\n" =>
                {
                    HostDecision::Allow
                }
                _ => HostDecision::Deny,
            };
            let _ = reply.send(decision);
        }
    });
    let (client, server) = tokio::io::duplex(65536);
    let (reader, writer) = tokio::io::split(server);
    let peer = tokio::spawn(fake::serve(reader, writer, fake::FakeOptions::default()));
    let (reader, writer) = tokio::io::split(client);
    let mut app = start(reader, writer, config, None);
    ensure!(matches!(app.events.recv().await, Some(AcpEvent::Ready(_))));
    ensure!(
        app.handle
            .prompt("files notes.txt".into(), PromptOrigin::Person)
            .await
            .is_ok()
    );
    loop {
        match app.events.recv().await {
            Some(AcpEvent::TurnEnded { error: None, .. }) => break,
            Some(
                AcpEvent::Closed { .. }
                | AcpEvent::TurnEnded { .. }
                | AcpEvent::PermissionRequested { .. },
            )
            | None => anyhow::bail!("unexpected fixture event"),
            _ => {}
        }
    }
    app.shutdown().await?;
    ui.await?;
    let _ = peer.await?;
    ensure!(dir.path().join("notes.txt").exists() == cfg!(unix));
    Ok(())
}
