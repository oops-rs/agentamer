// Compiled unchanged by an external host against both versions.
use agentamer::{
    acp::{Config, PermissionMode, Policy},
    harness::{agy, claude, codex},
    transcript::{ContextSnapshot, Cursor, Limits, Source, Transcript},
};
use std::fs;

fn fixtures() {
    let db = rusqlite::Connection::open("agy.db").unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    let mut rollout = String::new();
    let mut messages = String::new();
    for i in 1..=3u8 {
        rollout.push_str(&format!(
            r#"{{"type":"token_usage_record","payload":{{"session_id":"root","response_id":"r{i}","usage":{{"input_tokens":10,"output_tokens":4}}}}}}
"#
        ));
        messages.push_str(&format!(
            r#"{{"type":"assistant","sessionId":"root","uuid":"u{i}","message":{{"id":"m{i}","usage":{{"input_tokens":10,"output_tokens":4}},"content":"hello"}}}}
"#
        ));
        // Generation metadata with nested usage stats and a distinct response ID.
        let data = vec![
            10u8,
            11,
            34,
            9,
            16,
            10,
            24,
            4,
            48,
            24,
            90,
            1,
            b'a' + i,
            18,
            1,
            i,
        ];
        db.execute(
            "INSERT INTO gen_metadata(idx,data) VALUES (?,?)",
            (i - 1, data),
        )
        .unwrap();
    }
    fs::write("codex.jsonl", rollout).unwrap();
    fs::write("claude.jsonl", messages).unwrap();
}

fn main() {
    let baseline = std::env::args().nth(1).unwrap() == "baseline";
    if baseline {
        fixtures();
    }
    let id = "01234567-89ab-4def-8123-456789abcdef";
    assert!(agy::valid_id(id) && claude::valid_id(id) && codex::valid_uuid(id));
    println!("{}", codex::command_hash("Stop", "echo synthetic", 10));
    let mut config = Config::new(std::env::current_dir().unwrap());
    config.policy = Policy::new(PermissionMode::ReadOnly);
    let _spawn = agentamer::acp::spawn;

    for (name, source) in [
        ("codex", Source::codex("codex.jsonl")),
        ("claude", Source::claude("claude.jsonl")),
        ("agy", Source::agy_database("agy.db")),
    ] {
        let source = source.fingerprints([7; 32]);
        let open = || Transcript::open(source.clone()).unwrap();
        let limits = Limits {
            records: 1,
            ..Default::default()
        };
        #[cfg(feature = "addon")]
        let _page = addon::read(&open()).latest(Limits::default()).unwrap();
        let checkpoint = format!("{name}.json");
        let first = open().poll(&Cursor::default(), limits).unwrap();
        assert!(first.more && !first.events.is_empty());
        let mut prefix = ContextSnapshot::default();
        for event in &first.events {
            prefix.observe(event);
        }
        let wire = serde_json::to_vec(&(first.next, prefix)).unwrap();
        if baseline {
            fs::write(&checkpoint, &wire).unwrap();
        }
        assert_eq!(fs::read(&checkpoint).unwrap(), wire);
        let (mut cursor, mut summary): (Cursor, ContextSnapshot) =
            serde_json::from_slice(&fs::read(checkpoint).unwrap()).unwrap();
        for _ in 0..8 {
            let batch = open().poll(&cursor, limits).unwrap();
            for event in &batch.events {
                summary.observe(event);
            }
            summary.pending = batch.pending;
            cursor = batch.next;
            if !batch.more {
                break;
            }
        }
        let tail = open().poll(&cursor, limits).unwrap();
        assert!(tail.events.is_empty() && !tail.more && !tail.pending);
        assert_eq!(summary.requests, 3, "{name}");
        assert_eq!(summary.diagnostics, 0);
        assert!(summary == open().context_snapshot().unwrap());
        println!("{name} {}", serde_json::to_string(&summary).unwrap());
    }
}
