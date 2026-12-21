//! Run only via scripts/h7/real.py with an isolated synthetic provider.
use agentamer::harness::codex::{
    Server,
    duplex::{Duplex, Id, Incoming},
};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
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

async fn run(server: &mut Server, token: &str, previous: Option<&str>, n: usize) -> Result<String> {
    if n == 1 {
        let stream = TcpStream::connect(server.address).await?;
        ensure!(
            Duplex::connect_loopback(stream, "wrong", 1 << 20)
                .await
                .is_err()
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
    ensure!(previous.is_none_or(|id| id == thread));
    ws.request(
        Id::Integer(3),
        "turn/start",
        json!({"threadId":thread,"input":[{"type":"text","text":format!("H7Q{n}")}]}),
    )
    .await?;
    let mut ack = None;
    let mut observed = None;
    let mut terminal = None;
    let mut interrupt = false;
    let mut interrupted = false;
    let mut answer = false;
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
                let id = match method.as_str() {
                    "turn/started" | "turn/completed" => &params["turn"]["id"],
                    "item/completed" => &params["turnId"],
                    _ => continue,
                };
                let Some(id) = id.as_str() else {
                    bail!("missing event turn")
                };
                ensure!(params["threadId"] == thread && !id.is_empty());
                ensure!(observed.get_or_insert_with(|| id.to_owned()) == id);
                if method == "turn/completed" {
                    terminal = Some(params["turn"]["status"].clone());
                } else if params["item"]["type"] == "agentMessage" {
                    answer |= params["item"]["text"] == format!("H7A{n}");
                }
            }
            _ => bail!("unexpected response"),
        }
        if let Some(id) = &ack {
            ensure!(observed.as_ref().is_none_or(|v| v == id));
            if n >= 3 && !interrupt {
                while !Path::new(&format!("arrived-{n}")).exists() {
                    sleep(Duration::from_millis(5)).await;
                }
                if n == 4 {
                    server.kill().await?;
                    while let Ok(e) = ws.next().await {
                        ensure!(
                            matches!(e,Incoming::Notification{method,..} if method!="turn/completed")
                        );
                    }
                    ensure!(!server.owner.live());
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
            if let Some(status) = &terminal {
                if n == 3 {
                    ensure!(status == "interrupted" && !answer);
                    if !interrupted {
                        continue;
                    }
                } else {
                    ensure!(n < 3 && status == "completed" && answer);
                }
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
        if server.owner.live() {
            timeout(Duration::from_secs(5), server.kill()).await??;
        }
        ensure!(!server.owner.live());
        thread = Some(result??);
        println!(
            "{}: ok, dedicated process gone",
            ["start + wrong token", "resume", "interrupt", "peer killed"][n - 1]
        );
    }
    Ok(())
}
