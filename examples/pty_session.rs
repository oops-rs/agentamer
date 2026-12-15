//! Use this same binary as a controlled, account-free PTY child.
use agentamer::{process::ChildState, pty::Launch};
use anyhow::{Result, ensure};
use std::{env, io, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    if env::args_os().nth(1).as_deref() == Some("--child".as_ref()) {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        println!("received {}", line.trim());
        io::stdin().read_line(&mut line)?;
        return Ok(());
    }

    let mut session = Launch::new(env::current_exe()?)
        .arg("--child")
        .spawn(24, 80)?;
    let owner = session.child.identity()?;
    let state = owner.children_state();
    println!("PID {}: {state:?}", owner.pid);
    ensure!(
        matches!(state, ChildState::Childless),
        "unexpected child state"
    );

    session.writer.resize(30, 100)?;
    session.writer.write_all(b"hello\r").await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut output = Vec::new();
        let mut buf = [0; 512];
        let reply = b"received hello";
        while !output.windows(reply.len()).any(|bytes| bytes == reply) {
            let n = session.reader.read(&mut buf).await?;
            ensure!(n > 0 && output.len() < 8192, "unexpected PTY output");
            output.extend_from_slice(&buf[..n]);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    session.child.stop_group().await?;
    ensure!(owner.liveness() == Some(false), "child still present");
    println!("Read reply and stopped group");
    Ok(())
}
