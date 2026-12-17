//! Optional cross-repository fixture replay. Use only synthetic exports.
#![cfg(all(
    feature = "transcript-reasoning-summaries",
    feature = "transcript-codex",
    feature = "transcript-claude",
    feature = "transcript-agy"
))]

use agentamer::transcript::*;
use std::{fs, path::PathBuf};

fn compare(reader: &Transcript, name: &str, session: &str, headerless_rows: Option<usize>) {
    let view = reader.content().reasoning_summaries();
    let limit = Limits::default();
    let meta = reader.poll(&Cursor::default(), limit).unwrap();
    let content = view.poll(&ContentCursor::default(), limit).unwrap();
    assert!(
        !meta.more && !content.more,
        "fixture exceeds reference page"
    );
    let mut events = Vec::new();
    let mut records = Vec::new();
    let mut cursor = BothCursor::default();
    for _ in 0..256 {
        let page = view
            .poll_both(
                &cursor,
                Limits {
                    records: 1,
                    ..limit
                },
            )
            .unwrap();
        events.extend(page.metadata.events);
        records.extend(page.content.records);
        let encoded = serde_json::to_string(&page.next).unwrap();
        assert!(!encoded.contains("CANARY-HIDDEN") && !encoded.contains("VISIBLE-"));
        cursor = serde_json::from_str(&encoded).unwrap();
        if !page.more {
            assert_eq!(page.content.pending, content.pending);
            assert_eq!(page.metadata.pending, meta.pending);
            assert_eq!(
                page.content.next.line_boundary(),
                content.next.line_boundary()
            );
            if let Some(rows) = headerless_rows {
                let prompts: &[&str] = match rows {
                    3 => &[], // 8e226571 contains only foreign rows.
                    5 => &["own thread prompt", "unscoped prompt"],
                    _ => panic!("unknown headerless fixture"),
                };
                assert_eq!(events.len(), prompts.len());
                assert_eq!(records.len(), prompts.len());
                for ((event, record), prompt) in events.iter().zip(&records).zip(prompts) {
                    assert_eq!(record.blocks, [Block::Text((*prompt).into())]);
                    assert_eq!(record.event.position, event.position);
                    assert_eq!(record.event.session_id.as_deref(), Some(session));
                    assert_eq!(event.session_id.as_deref(), Some(session));
                }
                assert_eq!(view.latest(limit).unwrap().records, records);
                assert_eq!(page.content.next.session_id(), Some(session));
                assert_eq!(page.metadata.next.session_id(), Some(session));
            }
            assert_eq!(events, meta.events);
            assert_eq!(records, content.records);
            for r in &records {
                for block in &r.blocks {
                    if let Block::ReasoningSummary(s) = block {
                        assert_eq!(r.event.runtime, Runtime::Codex);
                        assert_eq!(s, "VISIBLE-SUMMARY codex");
                    }
                }
            }
            return;
        }
    }
    panic!("failed to drain {name}");
}

#[test]
#[ignore = "requires SENATE_PARITY_DIR exported from Senate 8e226571 or 02681471"]
fn replay_senate_snapshots() {
    let root = PathBuf::from(std::env::var_os("SENATE_PARITY_DIR").unwrap());
    for (name, count) in [
        ("codex-headerless", 1),
        ("codex-scope", 3),
        ("codex-lifecycle", 13),
        ("claude-lifecycle", 13),
        ("agy-lifecycle", 7),
    ] {
        let dir = root.join(name);
        let expected: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("expected.json")).unwrap()).unwrap();
        assert_eq!(expected["steps"].as_array().unwrap().len(), count);
        let session = expected["session_id"].as_str().unwrap();
        for n in 0..count {
            let path = dir.join(format!("step-{n:02}"));
            let source = match name {
                "agy-lifecycle" => Source::agy_database(path.with_extension("db")),
                "claude-lifecycle" => Source::claude(path.with_extension("jsonl")),
                _ => Source::codex(path.with_extension("jsonl")),
            };
            compare(
                &Transcript::open(source.expect_session(session)).unwrap(),
                name,
                session,
                (name == "codex-headerless").then(|| {
                    fs::read_to_string(path.with_extension("jsonl"))
                        .unwrap()
                        .lines()
                        .count()
                }),
            );
        }
    }
}
