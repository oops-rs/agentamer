#![cfg(feature = "transcript-claude")]
use agentamer::transcript::*;
use serde_json::{Value, json};
use std::io::Write;

fn scan(rows: &[Value], records: usize, fingerprint: bool) -> Vec<Event> {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    let mut source = Source::claude(file.path());
    if fingerprint {
        source = source.fingerprints([7; 32]);
    }
    let reader = Transcript::open(source).unwrap();
    let mut cursor = Cursor::default();
    let mut events = vec![];
    loop {
        let batch = reader
            .poll(
                &cursor,
                Limits {
                    records,
                    ..Default::default()
                },
            )
            .unwrap();
        events.extend(batch.events);
        cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next).unwrap()).unwrap();
        if !batch.more {
            break;
        }
    }
    events
}

#[test]
fn golden_blocks_and_usage() {
    let rows = [
        json!({"type":"user","sessionId":"session","uuid":"a","message":{"content":"é"}}),
        json!({"type":"assistant","parentUuid":"a","uuid":"b","message":{"id":"m","model":"example",
         "usage":{"input_tokens":20,"cache_creation_input_tokens":10,"cache_read_input_tokens":7,"output_tokens":3,"output_tokens_details":{"thinking_tokens":0}},
         "content":[{"type":"thinking","thinking":"PRIVATE"},{"type":"text","text":"ok"},{"type":"tool_use","name":"Read","id":"call","input":{"path":"PRIVATE"}}]}}),
        json!({"type":"user","uuid":"c","toolUseResult":{"exitCode":0},"message":{"content":[{"type":"tool_result","tool_use_id":"call","content":[{"type":"text","text":"PRIVATE"}]}]}}),
        json!({"type":"assistant","uuid":"d","message":{"id":"m","usage":{"output_tokens":8},"content":[{"type":"text","text":"more"}]}}),
    ];
    let e = scan(&rows, 1, false);
    assert_eq!(e, scan(&rows, 16, false));
    assert_eq!(e.len(), 7);
    assert_eq!(e[0].bytes, Some(2));
    assert_eq!(e[1].kind, Kind::Usage);
    assert_eq!(e[1].parent_id.as_deref(), Some("a"));
    assert_eq!(
        e[1].usage,
        Some(TokenUsage {
            input: Some(37),
            creation: Some(10),
            cached: Some(7),
            uncached: Some(20),
            output: Some(3),
            reasoning: Some(0),
            ..Default::default()
        })
    );
    assert_eq!(e[2].kind, Kind::Message(Role::Assistant));
    assert_eq!(e[3].kind, Kind::ToolCall);
    assert_eq!(e[3].call_id, e[4].call_id);
    assert_eq!(e[4].status, Some(Status::Success));
    assert_eq!(e[4].bytes, Some(7));
    assert_eq!(e[5].request_id, e[1].request_id);
    assert_eq!(e[5].usage.unwrap().input, None);
    assert!(e.iter().all(|e| e.fingerprint.is_none()));
    assert!(!format!("{e:?}").contains("PRIVATE"));
    let keyed = scan(&rows, 2, true);
    assert!(keyed[3].fingerprint.is_some());
    assert!(keyed[4].fingerprint.is_some());
}

#[test]
fn evidence_does_not_promote_summary_or_error_to_generation() {
    let rows = [
        json!({"type":"system","sessionId":"s","uuid":"x","subtype":"compact_boundary"}),
        json!({"type":"system","uuid":"x","subtype":"compact_boundary"}),
        json!({"type":"user","isCompactSummary":true,"message":{"content":"summary"}}),
        json!({"type":"system","subtype":"microcompact_boundary"}),
        json!({"type":"assistant","message":{"id":"a","model":"<synthetic>","usage":{"output_tokens":999},"content":"injected"}}),
        json!({"type":"assistant","isApiErrorMessage":true,"message":{"id":"b","usage":{"output_tokens":999}}}),
        json!({"type":"assistant","isSidechain":true,"message":{"id":"c","usage":{"output_tokens":999}}}),
        json!({"type":"user","isMeta":true,"message":{"content":"injected"}}),
        json!({"type":"attachment","attachment":{"type":"hook_additional_context","content":["a","b"]}}),
        json!({"type":"user","toolUseResult":{"interrupted":true},"message":{"content":[{"type":"tool_result","tool_use_id":"call","is_error":true}]}}),
    ];
    let e = scan(&rows, 1, false);
    assert_eq!(
        e.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            Kind::Compaction(CompactionKind::Full),
            Kind::Metadata,
            Kind::Message(Role::Summary),
            Kind::Compaction(CompactionKind::Micro),
            Kind::Message(Role::Injected),
            Kind::RuntimeError,
            Kind::Usage,
            Kind::Message(Role::Injected),
            Kind::Message(Role::Injected),
            Kind::ToolResult
        ]
    );
    assert!(e[6].sidechain);
    assert_eq!(e[8].bytes, Some(3));
    assert_eq!(e[9].status, Some(Status::Interrupted));
}

#[test]
fn malformed_usage_does_not_wrap_or_invent_zero_cache() {
    let rows = [
        json!({"type":"assistant","sessionId":"s","message":{"id":"a","usage":{"input_tokens":u64::MAX,"cache_read_input_tokens":1,"cache_creation_input_tokens":0}}}),
        json!({"type":"assistant","requestId":"r","message":{"id":"b","usage":{"input_tokens":12}}}),
        json!({"type":"assistant","requestId":"r","message":{"id":"c","usage":{"output_tokens":5}}}),
        json!({"type":"assistant","message":{"usage":{"output_tokens":1}}}),
        json!({"type":"assistant","message":{"content":vec![json!({"type":"text"});257]}}),
    ];
    let e = scan(&rows, 2, false);
    assert_eq!(e[0].kind, Kind::Diagnostic(Diagnostic::Overflow));
    assert_eq!(e[1].request_id.as_deref(), Some("r"));
    assert_eq!(e[2].request_id, e[1].request_id);
    assert_eq!(e[1].usage.unwrap().input, None);
    assert_eq!(e[1].usage.unwrap().uncached, Some(12));
    assert_eq!(e[3].kind, Kind::Diagnostic(Diagnostic::MissingIdentity));
    assert_eq!(e[4].kind, Kind::Diagnostic(Diagnostic::Oversized));
}

#[test]
fn same_range_different_evidence() {
    let mut rows = vec![json!({"type":"system","sessionId":"session","subtype":"informational"})];
    for (id, result) in [
        ("a", json!({"content":"old","is_error":false})),
        ("b", json!({"content":"old","is_error":false})),
        ("c", json!({"content":"new","is_error":false})),
        ("d", json!({"content":"failure","is_error":true})),
        ("e", json!({})),
    ] {
        if id == "b" {
            rows.push(json!({"type":"system","subtype":"compact_boundary"}));
        }
        rows.push(json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","id":id,"input":{"file_path":"sample","offset":10,"limit":4}}]}}));
        let mut block = result;
        block["type"] = json!("tool_result");
        block["tool_use_id"] = json!(id);
        rows.push(json!({"type":"user","message":{"content":[block]}}));
    }
    let events = scan(&rows, 1, true);
    let calls: Vec<_> = events.iter().filter(|e| e.kind == Kind::ToolCall).collect();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.kind == Kind::ToolResult)
        .collect();
    assert_eq!(calls.len(), 5);
    assert_eq!(results.len(), 5);
    assert!(calls[0].fingerprint.is_some());
    for (call, result) in calls.iter().zip(&results) {
        assert_eq!(call.fingerprint, calls[0].fingerprint);
        assert_eq!(call.call_id, result.call_id);
        assert_eq!(call.tool_name.as_deref(), Some("Read"));
    }
    assert_eq!(results[0].fingerprint, results[1].fingerprint);
    assert_ne!(results[0].fingerprint, results[2].fingerprint);
    assert_eq!(results[3].status, Some(Status::Failure));
    assert_eq!(results[4].status, Some(Status::Unknown));
    assert_eq!(results[4].fingerprint, None);
}

#[test]
fn aggregate_streaming_resume_retry_and_sidechain() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let reader = Transcript::open(Source::claude(file.path()).expect_session("s")).unwrap();
    let mut state = ContextSnapshot::default();
    let mut cursor = Cursor::default();
    for (request, id, output, side) in [
        ("r1", "m1", 3, false),
        ("r1", "m2", 5, false),
        ("r1", "m2", 5, false),
        ("r2", "m3", 5, false),
        ("r3", "m4", 900, true),
    ] {
        let record = json!({"sessionId":"s","type":"assistant","message":{"id":id,"usage":{"input_tokens":20,"cache_creation_input_tokens":10,"cache_read_input_tokens":7,"output_tokens":output}},"requestId":request,"isSidechain":side});
        writeln!(file, "{record}").unwrap();
        let batch = reader.poll(&cursor, Limits::default()).unwrap();
        for event in &batch.events {
            state.observe(event);
        }
        cursor = batch.next;
    }
    let full = reader.context_snapshot().unwrap();
    for snapshot in [&state, &full] {
        assert_eq!(snapshot.requests, 2);
        assert_eq!(snapshot.recorded.input, Some(74));
        assert_eq!(snapshot.recorded.output, Some(10));
        assert_eq!(snapshot.recorded.cached, Some(14));
        assert_eq!(snapshot.recorded.creation, Some(20));
        assert_eq!(snapshot.last_request.unwrap().input, Some(37));
        assert_eq!(snapshot.last_request.unwrap().output, Some(5));
    }
}

#[test]
fn optional_request_id_preserves_generation_and_distinct_retry() {
    for ids in [[None, Some("r")], [Some("r"), None]] {
        let mut rows = Vec::new();
        for (id, m) in [
            (ids[0], "x"),
            (ids[1], "x"),
            (Some("r"), "y"),
            (Some("retry"), "x"),
            (None, "x"),
        ] {
            rows.push(json!({"type":"assistant","sessionId":"s","requestId":id,"message":{"id":m,"usage":{"input_tokens":10,"cache_creation_input_tokens":1,"cache_read_input_tokens":3,"output_tokens":1}}}));
        }
        let events = scan(&rows, 1, false);
        assert_eq!(events, scan(&rows, 10, false));
        let mut state = ContextSnapshot::default();
        for (i, event) in events.iter().enumerate() {
            state.observe(event);
            let n = if i < 3 { 1 } else { 2 };
            assert_eq!(state.requests, n);
            assert_eq!(state.recorded.input, Some(14 * n));
        }
    }
}

#[test]
fn reference_survives_missing_message_and_provider_ids() {
    let both = json!({"type":"assistant","requestRef":"ref","message":{"id":"msg","usage":{"input_tokens":10,"cache_creation_input_tokens":2,"cache_read_input_tokens":8}}});
    let only =
        json!({"type":"assistant","requestRef":"ref","message":{"usage":{"output_tokens":2}}});
    for rows in [[both.clone(), only.clone()], [only, both]] {
        let events = scan(&rows, 1, false);
        assert_eq!(events, scan(&rows, 10, false));
        assert_eq!(events[0].request_id, events[1].request_id);
        let mut state = ContextSnapshot::default();
        for event in events {
            state.observe(&event);
        }
        assert_eq!(state.requests, 1);
        assert_eq!(state.recorded.input, Some(20));
        assert_eq!(state.recorded.output, Some(2));
    }
}

#[test]
fn partial_updates_recompute_cache_inclusive_totals() {
    let rows = [
        json!({"type":"assistant","message":{"id":"m","usage":{"input_tokens":10,"cache_creation_input_tokens":2,"cache_read_input_tokens":8}}}),
        json!({"type":"system","subtype":"compact_boundary"}),
        json!({"type":"assistant","message":{"id":"m","usage":{"input_tokens":20,"output_tokens":2}}}),
        json!({"type":"assistant","message":{"id":"m","usage":{"cache_read_input_tokens":-1,"output_tokens":11}}}),
        json!({"type":"assistant","message":{"id":"m","usage":{"cache_read_input_tokens":u64::MAX}}}),
    ];
    let events = scan(&rows, 1, false);
    let mut state = ContextSnapshot::default();
    for event in &events[..4] {
        state.observe(event);
    }
    assert_eq!(state.requests, 1);
    assert_eq!(state.recorded.input, Some(30));
    assert_eq!(state.recorded.output, Some(2));
    assert_eq!(state.last_compaction.as_ref().unwrap().before, Some(30));
    assert_eq!(events[3].kind, Kind::Diagnostic(Diagnostic::Malformed));
    state.observe(&events[4]);
    assert_eq!(state.recorded.input, None);
    assert_eq!(state.diagnostics, 2);
}

#[test]
fn argument_key_order_is_not_read_identity() {
    let records=[r#"{"file":"example","range":{"line":1,"limit":2}}"#,r#"{"range":{"limit":2,"line":1},"file":"example"}"#]
      .map(|input|json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":serde_json::from_str::<Value>(input).unwrap()}]}}));
    let events = scan(&records, 1, true);
    assert!(events[0].fingerprint.is_some());
    assert_eq!(events[0].fingerprint, events[1].fingerprint);
}
