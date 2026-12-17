#![cfg(feature = "transcript-codex")]

use agentamer::transcript::*;
use std::io::Write;
use tempfile::NamedTempFile;

const CHILD: &str = r#"{"type":"session_meta","payload":{"id":"c","source":{"subagent":{"thread_spawn":{"parent_thread_id":"r"}}}}}"#;
const SPARSE: &str = r#"{"type":"session_meta","payload":{"id":"c"}}"#;

fn open(file: &NamedTempFile) -> Transcript {
    Transcript::open(Source::codex(file.path()).expect_session("c")).unwrap()
}

fn limit(records: usize) -> Limits {
    Limits {
        records,
        ..Default::default()
    }
}

#[test]
fn sparse_resume_accounting_depends_on_checkpoint_scope() {
    for (header, child) in [(CHILD, true), (SPARSE, false)] {
        let mut file = NamedTempFile::new().unwrap();
        for line in [
            header,
            SPARSE,
            r#"{"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":5}}}"#,
            r#"{"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":6}}}"#,
        ] {
            writeln!(file, "{line}").unwrap();
        }
        let fresh = open(&file).context_snapshot().unwrap();
        assert_eq!(
            (fresh.excluded, fresh.requests),
            if child { (4, 0) } else { (0, 2) }
        );
        for split in 1..=3 {
            let prefix = open(&file).poll(&Cursor::default(), limit(split)).unwrap();
            assert_eq!(prefix.events.len(), split);
            for legacy in [false, true] {
                let mut state = ContextSnapshot::default();
                let mut saved = serde_json::to_value(&prefix.next).unwrap();
                // Reproduce 0.2's omitted-parent transition on both persisted halves.
                let lost = legacy && split >= 2 && child;
                assert_eq!(saved["codex"]["child"], child);
                if lost {
                    saved["codex"]["child"] = false.into();
                }
                for (i, mut event) in prefix.events.iter().cloned().enumerate() {
                    if lost && i > 0 {
                        event.sidechain = false;
                    }
                    state.observe(&event);
                }
                let bytes = serde_json::to_vec(&(saved, state)).unwrap();
                let (cursor, mut resumed): (Cursor, ContextSnapshot) =
                    serde_json::from_slice(&bytes).unwrap();
                let tail = open(&file).poll(&cursor, Limits::default()).unwrap();
                assert_eq!(tail.events.len(), 4 - split);
                for event in tail.events {
                    assert_eq!(event.sidechain, child && !lost);
                    resumed.observe(&event);
                }
                if lost {
                    assert_eq!((resumed.excluded, resumed.requests), (1, 2));
                } else {
                    assert!(resumed == fresh);
                }
            }
        }
    }
}

#[cfg(feature = "transcript-content")]
#[test]
fn filtering_and_mirrors_preserve_physical_coordinates() {
    let mut file = NamedTempFile::new().unwrap();
    let mut offsets = vec![];
    for line in [
        CHILD,
        SPARSE,
        r#"{"type":"event_msg","payload":{"type":"agent_reasoning","text":"PRIVATE"}}"#,
        r#"{"type":"response_item","payload":{"type":"reasoning","summary":"PRIVATE","content":"PRIVATE"}}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"same"}]}}"#,
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"same"}}"#,
        r#"{"type":"event_msg","payload":{"type":"task_complete","error":"failed"}}"#,
    ] {
        offsets.push(file.as_file().metadata().unwrap().len());
        writeln!(file, "{line}").unwrap();
    }
    let all = open(&file)
        .content()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap()
        .records;
    assert_eq!(
        all.iter()
            .map(|r| (r.event.position, r.event.index))
            .collect::<Vec<_>>(),
        [(0, 0), (1, 0), (3, 0), (4, 0), (5, 0), (6, 0), (6, 1)]
            .map(|(line, index)| (offsets[line], index))
    );
    assert!(all.iter().all(|r| r.event.sidechain));
    assert_eq!(all[2].event.kind, Kind::Metadata);
    assert!(all[2].blocks.is_empty());
    assert_eq!(all[3].origin, ContentOrigin::Native);
    assert_eq!(all[4].origin, ContentOrigin::CodexNotification);
    for record in &all[3..=4] {
        assert!(matches!(record.blocks.as_slice(),[Block::Text(s)] if s=="same"));
    }
    assert_eq!(all[5].event.kind, Kind::RuntimeError);
    assert_eq!(all[6].event.kind, Kind::TurnCompleted);

    let restart = |cursor: &ContentCursor| {
        let encoded = serde_json::to_string(cursor).unwrap();
        assert!(!encoded.contains("PRIVATE"));
        serde_json::from_str(&encoded).unwrap()
    };
    for size in 1..=3 {
        let mut forward = vec![];
        let mut next = ContentCursor::default();
        let mut reverse = vec![];
        let mut earlier = None;
        for _ in 0..=offsets.len() {
            let page = open(&file).content().poll(&next, limit(size)).unwrap();
            forward.extend(page.records);
            next = restart(&page.next);
            if !page.more {
                break;
            }
        }
        for _ in 0..=offsets.len() {
            let transcript = open(&file);
            let reader = transcript.content();
            let mut page = match earlier {
                None => reader.latest(limit(size)),
                Some(ref cursor) => reader.before(cursor, limit(size)),
            }
            .unwrap();
            page.records.append(&mut reverse);
            reverse = page.records;
            earlier = page.earlier.as_ref().map(restart);
            if earlier.is_none() {
                break;
            }
        }
        assert_eq!(forward, all);
        assert_eq!(reverse, all);
        assert!(earlier.is_none());
    }
}
