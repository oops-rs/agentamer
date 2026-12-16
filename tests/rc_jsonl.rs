#![cfg(all(feature = "transcript-content", feature = "transcript-codex"))]

use agentamer::transcript::*;
use std::io::Write;
use tempfile::NamedTempFile;

fn restart(cursor: &ContentCursor) -> ContentCursor {
    let encoded = serde_json::to_string(cursor).unwrap();
    assert!(!encoded.contains("PRIVATE"));
    serde_json::from_str(&encoded).unwrap()
}

#[test]
fn codex_child_scope_survives_resume_without_parent() {
    let mut file = NamedTempFile::new().unwrap();
    for line in [
        r#"{"type":"session_meta","payload":{"id":"child","parent_thread_id":"root"}}"#,
        r#"{"type":"session_meta","payload":{"id":"child"}}"#,
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"PRIVATE"}}"#,
    ] {
        writeln!(file, "{line}").unwrap();
    }
    let transcript = Transcript::open(Source::codex(file.path()).expect_session("child")).unwrap();
    let reader = transcript.content();
    let one = Limits {
        records: 1,
        ..Limits::default()
    };
    let all = reader
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    assert_eq!(all.records.len(), 3);
    assert_eq!(all.records[1].event.kind, Kind::SessionResumed);
    let last = reader.latest(one).unwrap();
    assert!(last.records[0].event.sidechain);
    assert!(all.records[2].event.sidechain);
    assert!(!format!("{:?}", all.records).contains("PRIVATE"));

    let mut next = ContentCursor::default();
    let mut earlier = None;
    for i in 0..3 {
        let forward = reader.poll(&next, one).unwrap();
        let backward = match earlier {
            None => reader.latest(one),
            Some(ref cursor) => reader.before(cursor, one),
        }
        .unwrap();
        assert_eq!(forward.records, all.records[i..=i]);
        assert_eq!(backward.records, all.records[2 - i..=2 - i]);
        next = restart(&forward.next);
        earlier = backward.earlier.as_ref().map(restart);
    }
    assert!(earlier.is_none());
}
