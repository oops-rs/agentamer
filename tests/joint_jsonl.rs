#![cfg(all(
    feature = "transcript-content",
    any(feature = "transcript-codex", feature = "transcript-claude")
))]
use agentamer::transcript::*;
use std::io::Write;
use tempfile::NamedTempFile;

fn parity(file: &mut NamedTempFile, source: Source, rows: &[&str]) {
    let reader = Transcript::open(source).unwrap();
    let view = reader.content().reasoning_placeholders();
    let mut both = BothCursor::default();
    let mut m = Cursor::default();
    let mut c = ContentCursor::default();
    let limits = Limits {
        records: 2,
        bytes: 512,
        record_bytes: 256,
    };
    assert_eq!(view.at_end(limits).unwrap().line_boundary(), Some(0));
    let text = rows.join("\r\n");
    file.write_all(text.as_bytes()).unwrap();
    let edge = view.at_end(limits).unwrap();
    assert_eq!(
        edge.line_boundary(),
        Some((text.rfind('\n').unwrap() + 1) as u64)
    );
    for phase in 0..2 {
        for page in 0..100 {
            assert!(page < 99);
            let pair = view.poll_both(&both, limits).unwrap();
            let meta = reader.poll(&m, limits).unwrap();
            let content = view.poll(&c, limits).unwrap();
            assert_eq!(pair.metadata.events, meta.events);
            assert_eq!(pair.content.records, content.records);
            assert_eq!(pair.bytes_read, meta.bytes_read);
            assert_eq!(pair.bytes_read, content.bytes_read);
            assert_eq!(pair.more, content.more);
            assert_eq!(pair.metadata.pending, meta.pending);
            assert_eq!(pair.content.pending, content.pending);
            assert_eq!(
                pair.content.next.line_boundary(),
                content.next.line_boundary()
            );
            assert_eq!(
                pair.content
                    .earlier
                    .as_ref()
                    .and_then(ContentCursor::line_boundary),
                content
                    .earlier
                    .as_ref()
                    .and_then(ContentCursor::line_boundary)
            );
            assert_eq!(
                serde_json::to_value(&pair.metadata.next).unwrap(),
                serde_json::to_value(&meta.next).unwrap()
            );
            assert_eq!(
                serde_json::to_value(&pair.content.next).unwrap(),
                serde_json::to_value(&content.next).unwrap()
            );
            both = serde_json::from_slice(&serde_json::to_vec(&pair.next).unwrap()).unwrap();
            m = meta.next;
            c = content.next;
            if !pair.more {
                assert_eq!(pair.content.pending, phase == 0);
                break;
            }
        }
        if phase == 0 {
            file.write_all(b"\n").unwrap();
        }
    }
    assert_eq!(
        view.at_end(limits).unwrap().line_boundary(),
        Some(text.len() as u64 + 1)
    );
    assert_eq!(view.poll(&edge, limits).unwrap().records.len(), 1);
    assert!(matches!(
        reader.content().poll_both(&both, limits),
        Err(Error::Reset)
    ));
    file.as_file().set_len(0).unwrap();
    assert!(matches!(view.poll_both(&both, limits), Err(Error::Reset)));
}

#[cfg(feature = "transcript-codex")]
#[test]
fn codex_independent_projections() {
    let mut f = NamedTempFile::new().unwrap();
    let source = Source::codex(f.path()).expect_session("c");
    let compact = r#"{"type":"compacted","payload":{"window_id":"w","message":"summary"}}"#;
    parity(
        &mut f,
        source,
        &[
            r#"{"type":"session_meta","payload":{"id":"c","thread_source":"subagent"}}"#,
            r#"{"type":"turn_context","payload":{"model":"m","turn_id":"t"}}"#,
            r#"{"type":"response_item","payload":{"thread_id":"b","type":"message"}}"#,
            r#"{"type":"token_usage_record","payload":{"response_id":"r","usage":{"input_tokens":5}}}"#,
            compact,
            compact,
            "bad",
            &"x".repeat(1500),
            r#"{"type":"session_meta","payload":{"id":"c"}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning"}}"#,
        ],
    );
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_independent_projections() {
    let mut f = NamedTempFile::new().unwrap();
    let source = Source::claude(f.path()).expect_session("c");
    let item = r#"{"type":"assistant","uuid":"x","sessionId":"c","message":{"id":"r","usage":{"input_tokens":5},"content":[{"type":"text","text":"abc"}]}}"#;
    parity(
        &mut f,
        source,
        &[item, item, "bad", &"x".repeat(1500), item],
    );
}

#[cfg(feature = "transcript-codex")]
#[test]
fn expected_thread_precedes_headerless_rows_in_both_directions() {
    let mut f = NamedTempFile::new().unwrap();
    for id in [r#""foreign""#, "null", r#""ours""#] {
        writeln!(f,r#"{{"type":"response_item","payload":{{"thread_id":{id},"type":"message","role":"user","content":[]}}}}"#).unwrap();
    }
    let t = Transcript::open(Source::codex(f.path()).expect_session("ours")).unwrap();
    let v = t.content();
    let l = Limits::default();
    let filtered = v
        .poll_both(&BothCursor::default(), Limits { records: 1, ..l })
        .unwrap();
    assert!(filtered.content.records.is_empty() && filtered.metadata.events.is_empty());
    assert_eq!(filtered.content.next.session_id(), Some("ours"));
    assert_eq!(filtered.metadata.next.session_id(), Some("ours"));
    let p = v.poll_both(&BothCursor::default(), l).unwrap();
    assert_eq!(p.metadata.events.len(), 2);
    assert_eq!(p.content.records.len(), 2);
    for e in p
        .metadata
        .events
        .iter()
        .chain(p.content.records.iter().map(|r| &r.event))
    {
        assert_eq!(e.session_id.as_deref(), Some("ours"));
        assert!(e.position > 0);
    }
    assert_eq!(v.latest(l).unwrap().records, p.content.records);
    let saved = v.at_line(p.metadata.events[0].position, l).unwrap();
    assert_eq!(v.poll(&saved, l).unwrap().records, p.content.records);
    writeln!(
        f,
        r#"{{"type":"session_meta","payload":{{"id":"foreign"}}}}"#
    )
    .unwrap();
    assert!(matches!(
        v.poll_both(&p.next, l),
        Err(Error::SessionMismatch)
    ));
}

#[test]
fn oversized_drain_recovers_only_a_bounded_prefix() {
    let mut f = NamedTempFile::new().unwrap();
    #[cfg(feature = "transcript-codex")]
    let (source, prefix) = (
        Source::codex(f.path()),
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"call","output":""#,
    );
    #[cfg(not(feature = "transcript-codex"))]
    let (source, prefix) = (
        Source::claude(f.path()),
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call","content":""#,
    );
    writeln!(f, "{}{}", prefix, "x".repeat(8000)).unwrap();
    writeln!(f, "bad").unwrap();
    let t = Transcript::open(source).unwrap();
    let v = t.content();
    let l = Limits {
        bytes: 300,
        record_bytes: 110,
        records: 4,
    };
    let mut pair = BothCursor::default();
    let mut reverse = v.latest(l).unwrap();
    let mut records = Vec::new();
    loop {
        let page = v.poll_both(&pair, l).unwrap();
        assert_eq!(page.metadata.events.len(), page.content.records.len());
        for (m, r) in page.metadata.events.iter().zip(&page.content.records) {
            assert_eq!(m.call_id, r.event.call_id);
        }
        records.extend(page.content.records);
        if !page.more {
            break;
        }
        assert_eq!(page.content.next.line_boundary(), None);
        pair = serde_json::from_slice(&serde_json::to_vec(&page.next).unwrap()).unwrap();
    }
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].event.position, 0);
    assert_eq!(
        records[0].event.kind,
        Kind::Diagnostic(Diagnostic::Oversized)
    );
    assert_eq!(records[0].event.call_id.as_deref(), Some("call"));
    assert_eq!(records[1].event.call_id, None);
    while let Some(earlier) = reverse.earlier {
        reverse = v.before(&earlier, l).unwrap();
    }
    assert_eq!(reverse.records[0], records[0]);
}
