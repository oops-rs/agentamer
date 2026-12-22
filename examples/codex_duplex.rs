//! Run only via scripts/h7/real.py with an isolated synthetic provider.
use agentamer::harness::codex::{
    Server,
    duplex::{Duplex, Id, Incoming},
};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::ErrorKind, path::Path, time::Duration};
use tokio::{
    net::TcpStream,
    time::{sleep, timeout},
};

async fn event(ws: &mut Duplex) -> Result<Incoming> {
    let e = ws.next().await?;
    if let Incoming::ServerRequest { id, method, .. } = e {
        // This fixture has no human decision authority.
        match method.as_str() {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                ws.respond(id, json!({"decision":"decline"})).await?
            }
            _ => ws.reject(id, -32601, "Not supported").await?,
        }
        bail!("unexpected server request")
    }
    Ok(e)
}

async fn setup(ws: &mut Duplex, n: i64, method: &str, params: Value) -> Result<Value> {
    ws.request(Id::Integer(n), method, params).await?;
    loop {
        match event(ws).await? {
            Incoming::Response {
                id: Id::Integer(id),
                result: Ok(result),
            } if id == n => return Ok(result),
            Incoming::Notification { method, .. }
                if !method.starts_with("turn/") && !method.starts_with("item/") => {}
            _ => bail!("unexpected setup event"),
        }
    }
}

fn disconnected(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof | ErrorKind::ConnectionAborted
    )
}

#[derive(Default)]
struct Turn {
    id: Option<String>,
    terminal: bool,
    answer: bool,
}

impl Turn {
    fn observe(
        &mut self,
        thread: &str,
        n: usize,
        method: &str,
        params: &Value,
        interrupt_sent: bool,
    ) -> Result<()> {
        let id = match method {
            "turn/started" | "turn/completed" => &params["turn"]["id"],
            "item/completed" => &params["turnId"],
            "error" => bail!("unexpected error notification in deterministic fixture"),
            _ => return Ok(()),
        };
        let Some(id) = id.as_str() else {
            bail!("missing event turn")
        };
        ensure!(!self.terminal && params["threadId"] == thread && !id.is_empty());
        ensure!(self.id.get_or_insert_with(|| id.to_owned()) == id);
        if method == "turn/completed" {
            let status = &params["turn"]["status"];
            ensure!(
                (n < 3 && status == "completed")
                    || (n == 3 && interrupt_sent && status == "interrupted")
            );
            self.terminal = true;
        } else if method == "item/completed" && params["item"]["type"] == "agentMessage" {
            let item = &params["item"];
            // Older providers may omit phase. Never accept commentary as a final answer.
            if item["phase"].is_null() || item["phase"] == "final_answer" {
                ensure!(n < 3 && !self.answer && item["text"] == format!("H7A{n}"));
                self.answer = true;
            }
        }
        Ok(())
    }
}

async fn run(server: &mut Server, token: &str, previous: Option<&str>, n: usize) -> Result<String> {
    if n == 1 {
        let stream = TcpStream::connect(server.address).await?;
        ensure!(
            Duplex::connect_loopback(stream, "wrong", 1 << 20)
                .await
                .is_err_and(|err| err.kind() == ErrorKind::PermissionDenied)
        );
    }
    let stream = TcpStream::connect(server.address).await?;
    ensure!(server.owner.live());
    let mut ws = Duplex::connect_loopback(stream, token, 1 << 20).await?;
    setup(
        &mut ws,
        1,
        "initialize",
        json!({"clientInfo":{"name":"fixture","version":"1"}}),
    )
    .await?;
    ws.notify("initialized", json!({})).await?;
    let mut args =
        json!({"cwd":std::env::current_dir()?,"sandbox":"read-only","approvalPolicy":"untrusted"});
    let method = if let Some(thread) = previous {
        args["threadId"] = json!(thread);
        "thread/resume"
    } else {
        "thread/start"
    };
    let result = setup(&mut ws, 2, method, args).await?;
    let Some(thread) = result["thread"]["id"].as_str() else {
        bail!("missing thread")
    };
    ensure!(!thread.is_empty() && previous.is_none_or(|id| id == thread));
    ensure!(
        result["sandbox"]["type"] == "readOnly" && result["approvalPolicy"] == "untrusted",
        "unexpected effective thread policy"
    );
    ws.request(
        Id::Integer(3),
        "turn/start",
        json!({"threadId":thread,"input":[{"type":"text","text":format!("H7Q{n}")}]}),
    )
    .await?;
    let mut ack = None;
    let mut seen = Turn::default();
    let mut interrupt = false;
    let mut interrupted = false;
    loop {
        match event(&mut ws).await? {
            Incoming::Response {
                id: Id::Integer(3),
                result: Ok(v),
            } => {
                let Some(id) = v["turn"]["id"].as_str() else {
                    bail!("missing turn")
                };
                ensure!(!id.is_empty());
                ack = Some(id.to_owned());
            }
            Incoming::Response {
                id: Id::Integer(4),
                result: Ok(_),
            } if interrupt => interrupted = true,
            Incoming::Notification { method, params } => {
                seen.observe(thread, n, &method, &params, interrupt)?;
            }
            _ => bail!("unexpected response"),
        }
        if let Some(id) = &ack {
            ensure!(seen.id.as_ref().is_none_or(|v| v == id));
            if n >= 3 && !interrupt {
                while !Path::new(&format!("arrived-{n}")).exists() {
                    sleep(Duration::from_millis(5)).await;
                }
                if n == 4 {
                    server.kill().await?;
                    loop {
                        match ws.next().await {
                            Ok(Incoming::Notification { method, params }) => {
                                seen.observe(thread, n, &method, &params, false)?
                            }
                            Err(e) if disconnected(e.kind()) => break,
                            _ => bail!("unexpected event or protocol error on peer exit"),
                        }
                    }
                    ensure!(
                        !seen.answer && !seen.terminal && seen.id.as_ref().is_none_or(|v| v == id)
                    );
                    return Ok(thread.into());
                }
                ws.request(
                    Id::Integer(4),
                    "turn/interrupt",
                    json!({"threadId":thread,"turnId":id}),
                )
                .await?;
                interrupt = true;
            }
            if seen.terminal && (!interrupt || interrupted) {
                ensure!(seen.answer == (n < 3));
                ws.close().await?;
                return Ok(thread.into());
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let Ok(program) = std::env::var("H7_SANDBOX_BINARY") else {
        bail!("use scripts/h7/real.py")
    };
    let mut thread = None;
    for n in 1..=4 {
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
        let token = format!("{:x}", Sha256::digest(nonce));
        let digest = format!("{:x}", Sha256::digest(token.as_bytes()));
        let mut server = Server::start(
            Path::new(&program),
            &std::env::current_dir()?,
            &digest,
            Duration::from_secs(15),
        )
        .await?;
        let result = timeout(
            Duration::from_secs(25),
            run(&mut server, &token, thread.as_deref(), n),
        )
        .await;
        // Child::kill waits for the direct child, including an already reaped one.
        timeout(Duration::from_secs(5), server.kill()).await??;
        ensure!(server.owner.liveness() == Some(false));
        thread = Some(result??);
        println!(
            "{}: ok, dedicated process gone",
            ["start + wrong token", "resume", "interrupt", "peer killed"][n - 1]
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_exit_requires_a_disconnect_and_no_prior_terminal() {
        assert!(disconnected(ErrorKind::UnexpectedEof));
        assert!(!disconnected(ErrorKind::InvalidData));
        for status in ["completed", "failed", "interrupted"] {
            let params = json!({"threadId":"t","turn":{"id":"u","status":status}});
            for n in [3, 4] {
                assert!(
                    Turn::default()
                        .observe("t", n, "turn/completed", &params, false)
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn reject_conflicts_in_either_order_and_ignore_commentary() -> Result<()> {
        let item = |text: &str, phase: Value| json!({"threadId":"t","turnId":"u","item":{"type":"agentMessage","phase":phase,"text":text}});
        let mut seen = Turn::default();
        seen.observe(
            "t",
            1,
            "item/completed",
            &item("H7A1", json!("commentary")),
            false,
        )?;
        ensure!(!seen.answer);
        seen.observe("t", 1, "item/completed", &item("H7A1", Value::Null), false)?;
        ensure!(seen.answer);
        for order in [["H7A1", "other"], ["other", "H7A1"]] {
            let mut state = Turn::default();
            ensure!(
                order
                    .iter()
                    .try_for_each(|s| state.observe(
                        "t",
                        1,
                        "item/completed",
                        &item(s, json!("final_answer")),
                        false
                    ))
                    .is_err()
            );
        }
        Ok(())
    }
}
