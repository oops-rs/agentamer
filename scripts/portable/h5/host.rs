//! Isolated external consumer. Only accepts fixture data from run.py.
use agentamer::acp::*;
use agentamer::portable::*;
use agentamer::transcript::{
    Block, ContentCursor, ContentOrigin, Kind, Limits, Role, Source, Transcript,
};
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path};

const S: Scope = Scope {
    conversation: 583,
    branch: 1,
    epoch: 1,
};
struct Fixture;
impl agentamer::portable::Policy for Fixture {
    fn allow_inline(&self, _: Target) -> bool {
        true
    }
    fn approve(&self, _: Target, item: &Item) -> bool {
        let Body::Visible(role, text) = item.body() else {
            return false;
        };
        let expected = match role {
            Speaker::User => question(item.slot().turn),
            Speaker::Assistant => answer(item.slot().turn),
        };
        text == &expected
    }
}

fn question(n: u64) -> String {
    format!("H5Q{n:03} 只读 🧭")
}
fn answer(n: u64) -> String {
    format!("H5A{n:03} verified")
}

fn history(v: &Value) -> HandoffIndex {
    let mut t = HandoffIndex::new(S);
    for row in v["timeline"].as_array().expect("timeline") {
        let item: Item = serde_json::from_value(row.clone()).expect("v1");
        assert_eq!(t.apply(item, Mapping::Original), Change::Inserted);
    }
    t
}

fn receipt(v: &Value) -> Receipt {
    let target = Target {
        scope: S,
        instance: v["instance"].as_u64().unwrap(),
        generation: 1,
    };
    let r = if v["receipt"].is_null() {
        Receipt::new(target)
    } else {
        serde_json::from_value(v["receipt"].clone()).unwrap()
    };
    assert_eq!(r.fence().target, target);
    r
}

fn plan(v: &Value, n: u64) -> Value {
    let index = history(v);
    let mut r = receipt(v);
    let channel = if v["instance"] == 1 {
        Channel::Native
    } else {
        Channel::Inline
    };
    let prompt = question(n);
    let (p, mut omissions) = index
        .select(
            r.fence().target,
            r.coverage(),
            channel,
            &prompt,
            Budget::default(),
            &Fixture,
        )
        .unwrap();
    assert!(omissions.next().is_none());
    drop(omissions);
    // H4.1's eager path is a control for the consumer's exact selection.
    let eager = index
        .plan(
            r.fence().target,
            r.coverage(),
            channel,
            &prompt,
            Budget::default(),
            &Fixture,
        )
        .unwrap();
    assert_eq!(eager.encoded(), p.encoded());
    let wire: Value = serde_json::from_str(p.encoded()).unwrap();
    let items: Vec<_> = wire["history"].as_array().into_iter().flatten().map(|row| {
        let kind = match row["role"].as_str() {
            Some("user") => "input_text",
            Some("assistant") => "output_text",
            _ => panic!("role"),
        };
        json!({"type":"message","role":row["role"],"content":[{"type":kind,"text":row["text"]}]})
    }).collect();
    let frame = json!({"items":items,"prompt":wire["prompt"]});
    let encoded = serde_json::to_vec(&frame).unwrap().len();
    assert!(encoded <= 16_000);
    r.begin(r.fence(), n, &p).expect("new operation");
    json!({"receipt":r,"frame":frame,"keys":p.selected(),"h4_bytes":p.bytes(),"frame_bytes":encoded})
}

// Pin the native source and recognize only exact fixture text. The submitted
// prompt can contain older inline history. Keep only its original host input.
fn read_pair(v: &Value, n: u64) -> Value {
    let file = Path::new(v["path"].as_str().unwrap());
    let root = Path::new(v["root"].as_str().unwrap());
    assert!(root.is_absolute() && file.canonicalize().unwrap().starts_with(root));
    let id = v["id"].as_str().unwrap();
    let instance = v["instance"].as_u64().unwrap();
    let source = match instance {
        1 => Source::codex(file),
        2 => Source::claude(file),
        3 => Source::agy_home(root, id).unwrap(),
        _ => panic!("runtime"),
    }
    .expect_session(id.to_owned());
    let t = Transcript::open(source).unwrap();
    let mut cursor = ContentCursor::default();
    let mut records = 0;
    let mut hits = [None, None];
    let mut echoes = 0;
    loop {
        let page = t
            .content()
            .poll(
                &cursor,
                Limits {
                    records: 3,
                    ..Default::default()
                },
            )
            .expect("read");
        for r in page.records {
            records += 1;
            if r.event.sidechain || r.origin != ContentOrigin::Native {
                continue;
            }
            // Compare only visible fragments against the frozen synthetic
            // frame. Extra metadata (e.g. Stop) may share this record.
            // Never copy any raw blocks into the next prompt.
            let text: String = r
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Text(fragment) => Some(fragment.as_str()),
                    _ => None,
                })
                .collect();
            let i = match r.event.kind {
                Kind::Message(Role::User) if text.trim() == v["prompt"].as_str().unwrap() => 0,
                Kind::Message(Role::Assistant) if text.trim() == answer(n) => 1,
                _ => {
                    if text.contains("Quoted history only.") {
                        echoes += 1;
                    }
                    continue;
                }
            };
            assert!(hits[i].is_none(), "ambiguous source");
            hits[i] = Some(Origin {
                source: instance,
                generation: 1,
                position: r.event.position,
                index: r.event.index,
            });
        }
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    let mut r = receipt(v);
    assert_eq!(r.operation(), Some(n));
    assert_eq!(r.stage(), Stage::Running);
    let mut pair = Vec::new();
    for (i, origin) in hits.into_iter().enumerate() {
        let key = Key {
            id: 2 * n - 1 + i as u64,
            revision: 1,
        };
        let slot = Slot {
            scope: S,
            key,
            order: key.id,
            turn: n,
            completion: Completion::Completed,
        };
        let body = if i == 0 {
            Body::Visible(Speaker::User, question(n))
        } else {
            Body::Visible(Speaker::Assistant, answer(n))
        };
        let Some(origin) = origin else {
            panic!(
                "missing exact native evidence for runtime {instance}, role {i}, records {records}"
            )
        };
        pair.push(Item::V1 { slot, origin, body });
    }
    r.advance(r.fence(), Evidence::Finished(Outcome::Completed))
        .unwrap();
    r.confirm_native(r.fence(), &[pair[0].slot().key, pair[1].slot().key])
        .unwrap();
    json!({"receipt":r,"pair":pair,"records":records,"echoes":echoes})
}

async fn acp(v: &Value) -> Value {
    let mut cfg = Config::new(std::env::current_dir().unwrap());
    cfg.clear_env = false; // run.py supplies an isolated, allowlisted environment.
    if let Some(id) = v["id"].as_str() {
        cfg.session = SessionStart::RequireResume {
            session_id: id.into(),
        };
    }
    let cmd: Vec<OsString> = [
        v["agy"].as_str().unwrap(),
        "acp",
        "--process-per-session",
        "--disable-telemetry",
        "--gemini-dir",
        ".gemini",
        "--app-data-dir",
        "antigravity-cli",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let mut app = spawn(&cmd, cfg).unwrap();
    let mut replay = 0;
    let info = loop {
        match app.events.recv().await.expect("ready") {
            AcpEvent::Ready(info) => break info,
            AcpEvent::AgentMessage { .. } | AcpEvent::UserMessage { .. } => replay += 1,
            _ => {}
        }
    };
    assert_eq!(info.loaded, v["id"].is_string());
    if info.loaded {
        assert_eq!(info.session_id, v["id"].as_str().unwrap());
    }
    let turn = app
        .handle
        .prompt(v["prompt"].as_str().unwrap().into(), PromptOrigin::Person)
        .await
        .expect("local queue");
    let mut text = String::new();
    loop {
        match app.events.recv().await.expect("end") {
            AcpEvent::AgentMessage { text: chunk } => text.push_str(&chunk),
            AcpEvent::PermissionRequested { .. } => {
                app.handle.send(AcpCommand::Cancel);
                panic!("unexpected permission request")
            }
            AcpEvent::TurnEnded {
                turn: id,
                stop_reason,
                error,
            } => {
                assert!(turn == id && error.is_none() && stop_reason == Some(StopReason::EndTurn));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text.trim(), answer(v["n"].as_u64().unwrap()));
    app.shutdown().await.unwrap();
    json!({"id":info.session_id,"replay":replay})
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let v: Value = serde_json::from_reader(std::io::stdin()).unwrap();
    let n = v["n"].as_u64().unwrap();
    let out = match v["step"].as_str().unwrap() {
        "plan" => plan(&v, n),
        "read" => read_pair(&v, n),
        "acp" => acp(&v).await,
        step => {
            let mut r = receipt(&v);
            assert_eq!(r.operation(), Some(n));
            for evidence in match step {
                "injected" => vec![Evidence::Injected, Evidence::BeginTurn],
                "accepted" => vec![Evidence::Accepted],
                "lost" => vec![Evidence::Lost],
                _ => panic!("step"),
            } {
                r.advance(r.fence(), evidence).unwrap();
            }
            json!({"receipt":r})
        }
    };
    println!("{out}");
}

#[cfg(test)]
mod tests;
