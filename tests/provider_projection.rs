#![cfg(all(
    feature = "transcript-content",
    any(
        feature = "transcript-codex",
        all(
            feature = "transcript-claude",
            feature = "transcript-reasoning-summaries"
        )
    )
))]
use agentamer::transcript::*;
use serde_json::json;
use std::io::Write;
use tempfile::NamedTempFile;

#[cfg(feature = "transcript-reasoning-summaries")]
fn check(reader: Transcript, expected: &[Option<&str>]) {
    let placeholders = reader.content().reasoning_placeholders();
    let summaries = reader.content().reasoning_summaries();
    let plain = placeholders
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    let page = summaries
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    assert_eq!(plain.records.len(), page.records.len());
    for (a, b) in plain.records.iter().zip(&page.records) {
        assert_eq!(a.event, b.event);
        if a.event.kind == Kind::Reasoning {
            assert!(a.blocks.is_empty());
            assert!(b.event.bytes.is_none() && b.event.fingerprint.is_none());
        } else {
            assert_eq!(a.blocks, b.blocks);
        }
    }
    let actual: Vec<_> = page
        .records
        .iter()
        .filter(|r| r.event.kind == Kind::Reasoning)
        .map(|r| match r.blocks.as_slice() {
            [] => None,
            [Block::ReasoningSummary(s)] => Some(s.as_str()),
            _ => panic!("unexpected reasoning block"),
        })
        .collect();
    assert_eq!(actual, expected);
    assert!(!format!("{:?}", page.records).contains("CANARY"));
    assert!(
        !serde_json::to_string(&page.next)
            .unwrap()
            .contains("CANARY")
    );
    assert!(matches!(
        placeholders.poll(&page.next, Limits::default()),
        Err(Error::Reset)
    ));
}

#[cfg(all(
    feature = "transcript-reasoning-summaries",
    feature = "transcript-claude"
))]
#[test]
fn claude_requires_known_assistant_model_per_message() {
    let mut file = NamedTempFile::new().unwrap();
    for model in [
        Some("claude-sonnet-4-6"),
        None,
        Some("claude-3-7-sonnet-20250219"),
        Some("claude-sonnet-4-6-proxy"),
    ] {
        let mut row = json!({"sessionId":"sid","type":"assistant","message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"CANARY-summary","signature":"CANARY-signature"},
            {"type":"text","text":"ok"},
            {"type":"thinking","thinking":""},
            {"type":"redacted_thinking","thinking":"CANARY-hidden","data":"CANARY-data"}]}});
        if let Some(id) = model {
            row["message"]["model"] = json!(id);
        }
        writeln!(file, "{row}").unwrap();
    }
    let mut expected = [None; 12];
    expected[0] = Some("CANARY-summary");
    check(
        Transcript::open(Source::claude(file.path())).unwrap(),
        &expected,
    );
}

#[cfg(all(
    feature = "transcript-reasoning-summaries",
    feature = "transcript-codex"
))]
#[test]
fn codex_joins_only_summary_text() {
    let mut file = NamedTempFile::new().unwrap();
    for summary in [
        json!([{"type":"summary_text","text":"CANARY-a"},{"type":"reasoning_text","text":"CANARY-raw"},{"type":"summary_text","text":"b"}]),
        json!([]),
    ] {
        let row = json!({"type":"response_item","payload":{"type":"reasoning","summary":summary,"content":[{"type":"reasoning_text","text":"CANARY-raw"}],"encrypted_content":"CANARY-hidden"}});
        writeln!(file, "{row}").unwrap();
    }
    check(
        Transcript::open(Source::codex(file.path())).unwrap(),
        &[Some("CANARY-a\nb"), None],
    );
}

#[cfg(feature = "transcript-codex")]
#[test]
fn codex_shell_preserves_raw_blocks_and_strict_exit_detection() {
    let mut file = NamedTempFile::new().unwrap();
    let header = "Chunk ID: abc\nProcess exited with code 2\nFinal output:\n";
    let bare = "Process exited with code 0\nok";
    for output in [
        json!(format!("{header}body")),
        json!(bare),
        json!([{"type":"input_text","text":"Chunk ID: x\nOutput:"},{"type":"input_text","text":"fragment"}]),
        json!("Chunk ID: c\nOutput:\nkeep\nFinal output:\nmore"),
        json!("Chunk ID: c\n1\n2\n3\n4\n5\n6\n7\nOutput:\nbody"),
        json!("Chunk ID: c\r\nFinal output:\r\nkeep\r\nOutput:\r\nmore"),
        json!("Chunk ID: c\n\nOutput:\nbody"),
    ] {
        let row = json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":output}});
        writeln!(file, "{row}").unwrap();
    }
    let reader = Transcript::open(Source::codex(file.path())).unwrap();
    let rows = reader
        .content()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap()
        .records;
    assert_eq!(rows[0].codex_shell_output().as_deref(), Some("body"));
    assert_eq!(rows[0].event.exit_code, Some(2));
    assert_eq!(rows[0].blocks, [Block::Output(format!("{header}body"))]);
    assert_eq!(rows[1].codex_shell_output().as_deref(), Some(bare));
    assert_eq!(rows[1].event.exit_code, None);
    assert_eq!(rows[2].codex_shell_output().as_deref(), Some("fragment"));
    assert_eq!(
        rows[3].codex_shell_output().as_deref(),
        Some("keep\nFinal output:\nmore")
    );
    assert_eq!(
        rows[5].codex_shell_output().as_deref(),
        Some("keep\r\nOutput:\r\nmore")
    );
    for row in [&rows[4], &rows[6]] {
        assert!(row.codex_shell_output().unwrap().starts_with("Chunk ID:"));
    }
}
