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

#[cfg(feature = "transcript-claude")]
#[test]
fn pinned_claude_skips_only_the_unconfirmed_prefix() {
    let mut file = NamedTempFile::new().unwrap();
    let leading = [
        r#"{"type":"assistant","uuid":"u","requestId":"q","message":{"id":"m","content":"hidden","usage":{"input_tokens":99}}}"#,
        r#"{"type":"user","isSidechain":true,"sessionId":"other","message":{"content":"child"}}"#,
        r#"{"type":"summary","summary":"unidentified"}"#,
    ].join("\n") + "\n";
    file.write_all(leading.as_bytes()).unwrap();
    let reader = Transcript::open(Source::claude(file.path()).expect_session("s")).unwrap();
    let view = reader.content();
    let limits = Limits::default();
    let initial = view.poll_both(&BothCursor::default(), limits).unwrap();
    assert!(initial.metadata.events.is_empty() && initial.content.records.is_empty());
    assert_eq!(initial.content.next.session_id(), None);
    assert_eq!(
        initial.content.next.line_boundary(),
        Some(leading.len() as u64)
    );
    let first = r#"{"type":"user","sessionId":"s","uuid":"u","message":{"content":"own"}}"#;
    writeln!(file, "{first}").unwrap();
    let after = file.as_file().metadata().unwrap().len();
    let trailing = r#"{"type":"user","message":{"content":"after"}}"#;
    writeln!(file, "{trailing}").unwrap();
    let saved = serde_json::from_slice(&serde_json::to_vec(&initial.next).unwrap()).unwrap();
    let page = view.poll_both(&saved, limits).unwrap();
    assert_eq!(page.metadata.events.len(), 2);
    assert_eq!(page.metadata.events[0].kind, Kind::Message(Role::User));
    assert_eq!(page.metadata.events[0].position, leading.len() as u64);
    assert_eq!(
        page.metadata.events,
        reader.poll(&Cursor::default(), limits).unwrap().events
    );
    let records = page.content.records;
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].blocks, [Block::Text("own".into())]);
    assert_eq!(records[1].blocks, [Block::Text("after".into())]);
    assert_eq!(
        view.poll(&ContentCursor::default(), limits)
            .unwrap()
            .records,
        records
    );
    assert_eq!(view.latest(limits).unwrap().records, records);
    let one = Limits {
        records: 1,
        ..limits
    };
    let last = view.latest(one).unwrap();
    assert_eq!(last.records, records[1..]);
    let root = view.before(&last.earlier.unwrap(), one).unwrap();
    assert_eq!(root.records, records[..1]);
    let earlier = root.earlier.unwrap();
    assert_eq!(earlier.session_id(), None);
    assert!(view.before(&earlier, limits).unwrap().records.is_empty());
    let seek = view.at_line(after, limits).unwrap();
    assert_eq!(view.poll(&seek, limits).unwrap().records, records[1..]);
    let unpinned = Transcript::open(Source::claude(file.path())).unwrap();
    assert!(
        unpinned
            .content()
            .poll(&ContentCursor::default(), limits)
            .unwrap()
            .records
            .len()
            > 2
    );
    let wrong = Transcript::open(Source::claude(file.path()).expect_session("other")).unwrap();
    assert!(matches!(
        wrong.content().latest(one),
        Err(Error::SessionMismatch)
    ));
    assert!(matches!(
        wrong.content().poll_both(&BothCursor::default(), limits),
        Err(Error::SessionMismatch)
    ));
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_seek_does_not_guess_beyond_the_probe_budget() {
    let mut file = NamedTempFile::new().unwrap();
    let row = r#"{"type":"user","message":{"content":"anonymous"}}"#;
    for _ in 0..4 {
        writeln!(file, "{row}").unwrap();
    }
    let first = r#"{"type":"user","sessionId":"s","message":{"content":"own"}}"#;
    writeln!(file, "{first}").unwrap();
    let reader = Transcript::open(Source::claude(file.path()).expect_session("s")).unwrap();
    let view = reader.content();
    let limits = Limits {
        records: 1,
        bytes: 128,
        record_bytes: 100,
    };
    assert!(matches!(view.latest(limits), Err(Error::InvalidLimits)));
    assert!(matches!(view.at_end(limits), Err(Error::InvalidLimits)));
    let mut edge = ContentCursor::default();
    for _ in 0..4 {
        let page = view.poll(&edge, limits).unwrap();
        assert!(page.records.is_empty() && page.more);
        edge = page.next;
    }
    assert_eq!(
        view.poll(&edge, limits).unwrap().records,
        view.latest(Limits::default()).unwrap().records
    );
}
