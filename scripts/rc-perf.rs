//! Extra treatments for the shared duplex workload. Synthetic data only.
use super::*;
use adapter::transcript::*;
use std::io::Write;
use std::sync::OnceLock;

fn mode() -> &'static str {
    static MODE: OnceLock<String> = OnceLock::new();
    MODE.get_or_init(|| std::env::args().nth(2).unwrap())
}

pub fn configure(config: &mut Config) {
    let case = mode();
    if matches!(case, "deny" | "allow" | "registered") {
        config.read_files = true;
        config.authorize_host(move |_: HostRequest| async move {
            tokio::task::yield_now().await;
            if case == "allow" {
                HostDecision::Allow
            } else {
                HostDecision::Deny
            }
        });
    }
}

pub async fn host_check(
    lines: &mut tokio::io::Lines<BufReader<DuplexStream>>,
    write: &mut DuplexStream,
) {
    let case = mode();
    if matches!(case, "allow" | "deny" | "disabled") {
        let request = json!({"jsonrpc":"2.0","id":800,"method":"fs/read_text_file",
            "params":{"sessionId":"s","path":std::env::current_dir().unwrap().join("fixture.txt")}});
        write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let reply: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(reply["id"], 800);
        if case == "allow" {
            assert_eq!(reply["result"]["content"], "fixture");
        } else {
            assert!(reply["error"].is_object());
        }
    }
}

#[derive(Default)]
pub struct Observer {
    path: Option<std::path::PathBuf>,
    cursor: Cursor,
    state: ContextSnapshot,
}
impl Observer {
    pub fn new(index: usize) -> Self {
        let path = (mode() == "poll").then(|| {
            let p = std::env::current_dir().unwrap().join(format!("log{index}"));
            std::fs::write(&p, b"").unwrap();
            p
        });
        Self {
            path,
            ..Self::default()
        }
    }

    pub async fn observe(&mut self, turn: usize) {
        if self.path.is_none() {
            return;
        }
        let mut observer = std::mem::take(self);
        *self = tokio::task::spawn_blocking(move || {
            let p = observer.path.as_ref().unwrap();
            let record = json!({
                "type":"token_usage_record",
                "payload":{
                    "thread_id":"s",
                    "response_id":format!("r{turn}"),
                    "usage":{"input_tokens":10,"output_tokens":4}
                }
            });
            writeln!(
                std::fs::OpenOptions::new().append(true).open(p).unwrap(),
                "{record}"
            )
            .unwrap();
            let reader = Transcript::open(Source::codex(p).expect_session("s")).unwrap();
            let batch = reader.poll(&observer.cursor, Limits::default()).unwrap();
            for event in &batch.events {
                observer.state.observe(event);
            }
            observer.cursor = batch.next;
            assert_eq!(observer.state.requests, turn as u64 + 1);
            observer
        })
        .await
        .unwrap();
    }
}
