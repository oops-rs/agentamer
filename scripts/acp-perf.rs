// Compiled outside either repository by acp-perf.py.
#[cfg(not(feature = "original"))]
use adapter::acp::*;
#[cfg(feature = "original")]
use adapter::*;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream},
    sync::Barrier,
};

#[cfg(feature = "rc")]
mod rc;

const TURNS: usize = 16;
const CHUNKS: usize = 32;

fn config() -> Config {
    let cwd = std::env::current_dir().unwrap();
    let policy = Policy::new(PermissionMode::Ask);
    #[cfg(feature = "callback")]
    let policy = policy.with_decider(|_: &PermissionRequest| Verdict::Ask);
    #[cfg(feature = "original")]
    return Config {
        cwd,
        mcp_servers: vec![],
        policy,
        resume: None,
        client_name: "probe".into(),
        client_version: "0".into(),
    };
    #[cfg(not(feature = "original"))]
    {
        let mut c = Config::new(cwd);
        c.policy = policy;
        #[cfg(feature = "rc")]
        rc::configure(&mut c);
        c
    }
}

async fn peer(read: DuplexStream, mut write: DuplexStream) {
    let mut lines = BufReader::new(read).lines();
    let chunk = format!(
        "{}\n",
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"x".repeat(1024)}}}})
    );
    while let Some(line) = lines.next_line().await.unwrap() {
        let request: Value = serde_json::from_str(&line).unwrap();
        let result = match request["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":1,"agentCapabilities":{},"authMethods":[]}),
            "session/new" => json!({"sessionId":"s"}),
            "session/prompt" => {
                if request["params"]["prompt"][0]["text"] == "cancel" {
                    let line = lines.next_line().await.unwrap().unwrap();
                    assert_eq!(
                        serde_json::from_str::<Value>(&line).unwrap()["method"],
                        "session/cancel"
                    );
                    json!({"stopReason":"cancelled"})
                } else {
                    for _ in 0..CHUNKS {
                        write.write_all(chunk.as_bytes()).await.unwrap();
                    }
                    #[cfg(feature = "rc")]
                    rc::host_check(&mut lines, &mut write).await;
                    // Permission request is an ordering fence after every chunk.
                    let permission = json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t","title":"fixture","kind":"edit"},"options":[{"optionId":"deny","name":"Reject","kind":"reject_once"}]}});
                    write
                        .write_all(format!("{permission}\n").as_bytes())
                        .await
                        .unwrap();
                    let answer: Value =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    assert_eq!(answer["result"]["outcome"]["outcome"], "cancelled");
                    json!({"stopReason":"end_turn"})
                }
            }
            _ => panic!("unexpected method"),
        };
        let response = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
        write
            .write_all(format!("{response}\n").as_bytes())
            .await
            .unwrap();
    }
}

fn rss() -> usize {
    std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|r| String::from_utf8(r.stdout).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_default()
}
fn fds() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

async fn next(s: &mut Spawned) -> AcpEvent {
    let e = s.events.recv().await.unwrap();
    #[cfg(feature = "metadata")]
    std::hint::black_box(e.metadata());
    assert!(!matches!(e, AcpEvent::Closed { .. }));
    e
}

#[derive(Default)]
struct Data {
    ready: Vec<Duration>,
    first: Vec<Duration>,
    completed: Vec<Duration>,
    cancel: Vec<Duration>,
    stop: Vec<Duration>,
}
fn us(mut samples: Vec<Duration>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2].as_micros()
}
async fn bench(n: usize) {
    let initial = fds();
    let barrier = Arc::new(Barrier::new(n + 1));
    let mut jobs = tokio::task::JoinSet::new();
    for _index in 0..n {
        let gate = barrier.clone();
        jobs.spawn(async move {
            let mut d = Data::default();
            #[cfg(feature = "rc")]
            let mut observer = rc::Observer::new(_index);
            let (w, remote_read) = tokio::io::duplex(65536);
            let (r, remote_write) = tokio::io::duplex(65536);
            let peer = tokio::spawn(peer(remote_read, remote_write));
            let t = Instant::now();
            let mut s = start(r, w, config(), None);
            while !matches!(next(&mut s).await, AcpEvent::Ready(_)) {}
            d.ready.push(t.elapsed());
            gate.wait().await;
            gate.wait().await;
            for i in 0..=TURNS {
                let t = Instant::now();
                s.handle
                    .prompt("test".into(), PromptOrigin::Person)
                    .await
                    .unwrap();
                let mut chunks = 0;
                if i == TURNS {
                    gate.wait().await;
                    while s.events.len() < CHUNKS + 2 {
                        tokio::task::yield_now().await;
                    }
                    gate.wait().await;
                    gate.wait().await;
                }
                loop {
                    match next(&mut s).await {
                        AcpEvent::AgentMessage { .. } => {
                            if chunks == 0 && i < TURNS {
                                d.first.push(t.elapsed());
                            }
                            chunks += 1;
                        }
                        AcpEvent::PermissionRequested { id, .. } => {
                            assert!(
                                s.handle
                                    .resolve(id, PermissionOutcome::Cancelled, Resolver::Local)
                                    .await
                            );
                        }
                        AcpEvent::TurnEnded {
                            stop_reason, error, ..
                        } => {
                            assert_eq!(stop_reason, Some(StopReason::EndTurn));
                            assert!(error.is_none());
                            assert_eq!(chunks, CHUNKS);
                            #[cfg(feature = "rc")]
                            observer.observe(i).await;
                            if i < TURNS {
                                d.completed.push(t.elapsed());
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                if i + 1 == TURNS {
                    gate.wait().await;
                    gate.wait().await;
                }
            }
            s.handle
                .prompt("cancel".into(), PromptOrigin::Person)
                .await
                .unwrap();
            let t = Instant::now();
            assert!(s.handle.send(AcpCommand::Cancel));
            while !matches!(
                next(&mut s).await,
                AcpEvent::TurnEnded {
                    stop_reason: Some(StopReason::Cancelled),
                    ..
                }
            ) {}
            d.cancel.push(t.elapsed());
            let t = Instant::now();
            assert!(s.handle.send(AcpCommand::Shutdown));
            s.task.await.unwrap().unwrap();
            peer.await.unwrap();
            d.stop.push(t.elapsed());
            d
        });
    }
    barrier.wait().await;
    #[cfg(feature = "metrics")]
    let tasks = || {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    };
    #[cfg(feature = "metrics")]
    let idle_tasks = tasks();
    let idle = rss();
    let opened = fds();
    let begin = Instant::now();
    barrier.wait().await;
    barrier.wait().await;
    let throughput = (n * TURNS * CHUNKS) as f64 / begin.elapsed().as_secs_f64();
    barrier.wait().await;
    barrier.wait().await;
    barrier.wait().await;
    #[cfg(feature = "metrics")]
    let queued_tasks = tasks();
    let queued = rss();
    barrier.wait().await;
    let mut all = Data::default();
    while let Some(result) = jobs.join_next().await {
        let d = result.unwrap();
        all.ready.extend(d.ready);
        all.first.extend(d.first);
        all.completed.extend(d.completed);
        all.cancel.extend(d.cancel);
        all.stop.extend(d.stop);
    }
    print!(
        "{} {} {} {} {} {:.0} {idle} {queued} {initial}/{opened}/{} {} ",
        us(all.ready),
        us(all.first),
        us(all.completed),
        us(all.cancel),
        us(all.stop),
        throughput,
        fds(),
        n * (CHUNKS + 2)
    );
    #[cfg(feature = "metrics")]
    print!("{idle_tasks} {queued_tasks} {} ", tasks());
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let n = std::env::args().nth(1).unwrap().parse().unwrap();
    tokio::time::timeout(Duration::from_secs(20), bench(n))
        .await
        .unwrap();
}
