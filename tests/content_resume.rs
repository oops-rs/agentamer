#![cfg(all(
    feature = "transcript-content",
    any(feature = "transcript-codex", feature = "transcript-claude")
))]
use agentamer::transcript::*;
use serde_json::{Value, json};
use std::io::Write;
use tempfile::NamedTempFile;

fn write(lines: &[Value]) -> (NamedTempFile, Vec<u64>) {
    let mut file = NamedTempFile::new().unwrap();
    let mut starts = vec![];
    let mut offset = 0;
    for line in lines {
        let text = format!("{line}\n");
        starts.push(offset);
        offset += text.len() as u64;
        file.write_all(text.as_bytes()).unwrap();
    }
    file.flush().unwrap();
    (file, starts)
}

fn texts(records: &[ContentRecord]) -> Vec<(u64, String)> {
    records
        .iter()
        .flat_map(|r| {
            r.blocks.iter().filter_map(move |b| match b {
                Block::Text(t) => Some((r.event.position, t.clone())),
                _ => None,
            })
        })
        .collect()
}

#[cfg(feature = "transcript-claude")]
fn claude(text: &str) -> Value {
    json!({"type":"user","sessionId":"sid","message":{"content":text}})
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_resumes_at_a_saved_line_boundary() {
    let (file, starts) = write(&[claude("one"), claude("two"), claude("three")]);
    let reader = Transcript::open(Source::claude(file.path()).expect_session("sid")).unwrap();
    let view = reader.content();
    let cursor = view.at_line(starts[1], Limits::default()).unwrap();
    // Persist and restore like any other content cursor.
    let cursor: ContentCursor =
        serde_json::from_slice(&serde_json::to_vec(&cursor).unwrap()).unwrap();
    let page = view.poll(&cursor, Limits::default()).unwrap();
    assert_eq!(
        texts(&page.records),
        [(starts[1], "two".into()), (starts[2], "three".into())]
    );
    assert_eq!(page.next.session_id(), Some("sid"));
    let start = view.at_line(0, Limits::default()).unwrap();
    assert_eq!(
        view.poll(&start, Limits::default()).unwrap().records.len(),
        3
    );
    let end = file.as_file().metadata().unwrap().len();
    let tail = view.at_line(end, Limits::default()).unwrap();
    assert!(
        view.poll(&tail, Limits::default())
            .unwrap()
            .records
            .is_empty()
    );
    for bad in [starts[1] + 1, end + 1] {
        assert!(matches!(
            view.at_line(bad, Limits::default()),
            Err(Error::InvalidCursor)
        ));
    }
    // A cursor still binds to the bytes before it.
    let mut rewrite = std::fs::OpenOptions::new()
        .write(true)
        .open(file.path())
        .unwrap();
    rewrite.write_all(b" ").unwrap();
    assert!(matches!(
        view.poll(&cursor, Limits::default()),
        Err(Error::Reset)
    ));
}

#[cfg(feature = "transcript-codex")]
#[test]
fn codex_resume_keeps_the_header_scope() {
    let (file, starts) = write(&[
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":"one"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":"two"}}),
    ]);
    let reader = Transcript::open(Source::codex(file.path()).expect_session("thread")).unwrap();
    let view = reader.content();
    let cursor = view.at_line(starts[2], Limits::default()).unwrap();
    assert_eq!(cursor.session_id(), Some("thread"));
    let page = view.poll(&cursor, Limits::default()).unwrap();
    assert_eq!(texts(&page.records), [(starts[2], "two".into())]);
    assert_eq!(page.records[0].event.session_id.as_deref(), Some("thread"));
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_reasoning_placeholders_keep_ordinals_without_content() {
    let row = json!({"type":"assistant","sessionId":"sid","message":{"id":"m","stop_reason":"end_turn","content":[
        {"type":"thinking","thinking":"SECRET","signature":"SIGNATURE"},
        {"type":"text","text":"visible"},
        {"type":"redacted_thinking","data":"SECRET"},
        {"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}]}});
    let (file, _) = write(&[row]);
    let reader = Transcript::open(Source::claude(file.path())).unwrap();
    let plain = reader
        .content()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    let kinds =
        |records: &[ContentRecord]| records.iter().map(|r| r.event.kind).collect::<Vec<_>>();
    assert_eq!(
        kinds(&plain.records),
        [Kind::Message(Role::Assistant), Kind::ToolCall]
    );
    let page = reader
        .content()
        .reasoning_placeholders()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    assert_eq!(
        kinds(&page.records),
        [
            Kind::Reasoning,
            Kind::Message(Role::Assistant),
            Kind::Reasoning,
            Kind::ToolCall
        ]
    );
    assert_eq!(
        page.records
            .iter()
            .map(|r| r.event.index)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    for hidden in [&page.records[0], &page.records[2]] {
        assert!(hidden.blocks.is_empty());
        assert_eq!(hidden.event.bytes, None);
        assert_eq!(hidden.event.fingerprint, None);
    }
    // The stop reason stays on the last visible record.
    assert!(
        page.records[3]
            .blocks
            .contains(&Block::Stop("end_turn".into()))
    );
    let debug = format!("{:?} {:?}", page.records, page.records[0].event);
    assert!(!debug.contains("SECRET") && !debug.contains("SIGNATURE"));
}

#[cfg(feature = "transcript-codex")]
#[test]
fn codex_reasoning_placeholder_marks_the_line() {
    let (file, starts) = write(&[
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        json!({"type":"response_item","payload":{"type":"reasoning","id":"rs","summary":[{"type":"summary_text","text":"SECRET"}],"content":[{"type":"reasoning_text","text":"SECRET"}],"encrypted_content":"SECRET"}}),
        json!({"type":"event_msg","payload":{"type":"agent_reasoning","text":"SECRET"}}),
    ]);
    let reader = Transcript::open(Source::codex(file.path())).unwrap();
    let plain = reader
        .content()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    assert!(
        plain
            .records
            .iter()
            .all(|r| r.event.kind != Kind::Reasoning)
    );
    let page = reader
        .content()
        .reasoning_placeholders()
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    let hidden: Vec<_> = page
        .records
        .iter()
        .filter(|r| r.event.kind == Kind::Reasoning)
        .collect();
    assert_eq!(hidden.len(), 1);
    assert_eq!(hidden[0].event.position, starts[1]);
    assert!(hidden[0].blocks.is_empty());
    assert_eq!(hidden[0].event.bytes, None);
    assert!(!format!("{:?}", page.records).contains("SECRET"));
}

#[cfg(feature = "transcript-claude")]
#[test]
fn placeholder_setting_is_bound_into_cursors() {
    let row = json!({"type":"assistant","sessionId":"sid","message":{"content":[
        {"type":"thinking","thinking":"SECRET"},{"type":"text","text":"visible"}]}});
    let (file, _) = write(&[row.clone(), row]);
    let reader = Transcript::open(Source::claude(file.path())).unwrap();
    let one = Limits {
        records: 1,
        ..Limits::default()
    };
    let plain = reader.content();
    let marked = reader.content().reasoning_placeholders();
    // Indexes within a line differ, so a projection cannot switch midway.
    let first = plain.poll(&ContentCursor::default(), one).unwrap();
    assert!(matches!(marked.poll(&first.next, one), Err(Error::Reset)));
    let first = marked.poll(&ContentCursor::default(), one).unwrap();
    assert!(matches!(plain.poll(&first.next, one), Err(Error::Reset)));
    assert_eq!(marked.poll(&first.next, one).unwrap().records.len(), 2);
    let edge = marked.at_line(0, one).unwrap();
    assert!(matches!(plain.poll(&edge, one), Err(Error::Reset)));
}
