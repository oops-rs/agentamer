use super::*;
use serde_json::json;

// Default content keeps reasoning out entirely.
fn project(line: &[u8], base: Event, out: &mut Vec<ContentRecord>) -> Result<(), Diagnostic> {
    super::project(&jsonl::Line::new(line, None), base, out, false, false)
}

fn read(row: Value) -> Vec<ContentRecord> {
    let mut out = vec![];
    project(
        &serde_json::to_vec(&row).unwrap(),
        Event {
            runtime: Runtime::Claude,
            position: 99,
            ..Default::default()
        },
        &mut out,
    )
    .unwrap();
    out
}

#[test]
fn replay_and_thinking_ablation() {
    let mut row = json!({"type":"assistant","uuid":"a","parentUuid":"p","turnId":"t","sessionId":"sid","isSidechain":false,"message":{"id":"m","content":"visible","stop_reason":"end_turn"}});
    let plain = read(row.clone());
    row["message"]["content"] = json!([{"type":"thinking","thinking":"secret"},{"type":"text","text":"visible"},{"type":"redacted_thinking","data":"secret"}]);
    let mut out = read(row.clone());
    assert_eq!(plain, out);
    project(
        &serde_json::to_vec(&row).unwrap(),
        Event {
            runtime: Runtime::Claude,
            position: 100,
            ..Default::default()
        },
        &mut out,
    )
    .unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].blocks, out[1].blocks);
    assert_eq!(out[1].event.position, 100);
    assert_eq!(
        out[0].blocks,
        [
            Block::Text("visible".into()),
            Block::Stop("end_turn".into())
        ]
    );
    let e = &out[0].event;
    assert!(!e.sidechain);
    row["isSidechain"] = json!(true);
    assert!(read(row)[0].event.sidechain);
    assert_eq!(
        (
            e.native_id.as_deref(),
            e.parent_id.as_deref(),
            e.turn_id.as_deref(),
            e.request_id.as_deref()
        ),
        (Some("a"), Some("p"), Some("t"), Some("m"))
    );
}

#[test]
fn single_result_ablation() {
    let mut row = json!({"type":"user","toolUseResult":{"stdout":"out","stderr":"err","interrupted":true,"exitCode":1},"message":{"content":[{"type":"tool_result","tool_use_id":"c","content":[{"type":"text","text":"fallback"},{"type":"thinking","thinking":"secret"}]}]}});
    let one = read(row.clone());
    assert_eq!(
        one[0].blocks,
        [Block::Output("out".into()), Block::Stderr("err".into())]
    );
    assert_eq!(one[0].event.status, Some(Status::Interrupted));
    assert_eq!(one[0].event.exit_code, Some(1));
    row["message"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"tool_result","tool_use_id":"d","is_error":true,"content":"failed"}));
    let two = read(row);
    assert_eq!(two[0].blocks, [Block::Output("fallback".into())]);
    assert_eq!(two[0].event.status, Some(Status::Unknown));
    assert_eq!(two[1].event.status, Some(Status::Failure));
    assert_eq!(two[1].event.call_id.as_deref(), Some("d"));
}

#[test]
fn calls_and_attachments() {
    let input = json!({"command":"echo foo"});
    let rows = read(json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"a","name":"Bash","input":input},
        {"type":"tool_use","id":"b","name":"Edit","input":{"file_path":"f","old_string":"x","new_string":"y"}},
        {"type":"document","source":{"file_id":"ref","media_type":"application/pdf"}},
        {"type":"image","source":{"type":"base64","data":"secret"}},
        {"type":"future","text":"secret"}
    ]}}));
    assert_eq!(
        rows[0].blocks,
        [
            Block::Arguments(input.to_string()),
            Block::Command("echo foo".into())
        ]
    );
    assert_eq!(
        rows[1].blocks[1],
        Block::Diff {
            path: Some("f".into()),
            before: Some("x".into()),
            after: Some("y".into()),
            patch: None
        }
    );
    assert_eq!(
        rows[2].blocks,
        [Block::Attachment {
            reference: "ref".into(),
            media_type: Some("application/pdf".into())
        }]
    );
    assert_eq!(rows[3].blocks, [Block::Unsupported]);
    assert_eq!(
        rows[4].event.kind,
        Kind::Diagnostic(Diagnostic::UnknownRecord)
    );
    assert_eq!(rows[4].blocks, [Block::Unsupported]);
}

#[test]
fn roles_and_errors() {
    for (flag, role) in [
        ("isCompactSummary", Role::Summary),
        ("isMeta", Role::Injected),
        ("isVisibleInTranscriptOnly", Role::Injected),
        ("other", Role::User),
    ] {
        let row = read(json!({"type":"user",(flag):true,"message":{"content":"msg"}}));
        assert_eq!(row[0].event.kind, Kind::Message(role));
        assert_eq!(row[0].blocks, [Block::Text("msg".into())]);
    }
    let err = read(
        json!({"type":"assistant","isApiErrorMessage":true,"error":"limit","message":{"content":"failed"}}),
    );
    assert_eq!(err[0].event.kind, Kind::RuntimeError);
    assert_eq!(
        err[0].blocks,
        [
            Block::Error("failed".into()),
            Block::ErrorClass("limit".into())
        ]
    );
}

#[test]
fn rejects_bad_envelopes_before_emitting() {
    for (row, expected) in [
        (json!({"isSidechain":1}), Diagnostic::Malformed),
        (json!({"sessionId":"../bad"}), Diagnostic::MissingIdentity),
        (
            json!({"type":"user","message":{"content":vec!["x";257]}}),
            Diagnostic::Oversized,
        ),
    ] {
        let mut out = vec![];
        assert_eq!(
            project(
                &serde_json::to_vec(&row).unwrap(),
                Event::default(),
                &mut out
            ),
            Err(expected)
        );
        assert!(out.is_empty());
    }
}

#[cfg(feature = "transcript-reasoning-summaries")]
#[test]
fn summary_models_follow_the_documented_id_form() {
    for id in [
        "claude-sonnet-4-0",
        "claude-sonnet-4-20250514",
        "claude-opus-4-1-20250805",
        "claude-haiku-4-5-20251001",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-opus-5-6",
        "claude-sonnet-5-6",
        "claude-fable-5-2",
        "claude-mythos-5",
        "claude-newfamily-12-10",
    ] {
        assert!(super::summarizes_thinking(id), "{id}");
    }
    for id in [
        "",
        "<synthetic>",
        "claude-3-7-sonnet-20250219",
        "claude-3-5-haiku-latest",
        "claude-sonnet-3-7",
        "claude-sonnet-4-6-proxy",
        "claude-sonnet-4-6-20251001-v1",
        "claude-sonnet-4-6-1",
        "claude-sonnet-20250514",
        "claude-sonnet-4-99999999",
        "claude-sonnet-04",
        "claude-sonnet-+5",
        "claude-sonnet-",
        "claude--5",
        "Claude-opus-5",
        "claude-opus-5 ",
        "anthropic/claude-opus-5",
        "us.anthropic.claude-opus-5",
        "glm-5",
        "deepseek-reasoner",
    ] {
        assert!(!super::summarizes_thinking(id), "{id}");
    }
}

#[test]
fn metadata_counts_images_as_messages() {
    let row = json!({"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","data":"PRIVATE"}}]}}).to_string();
    let mut out = vec![];
    super::super::parse(
        &jsonl::Line::new(row.as_bytes(), None),
        &mut Default::default(),
        Event::default(),
        &mut out,
        None,
    )
    .unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(
        (&out[0].kind, out[0].bytes),
        (&Kind::Message(Role::User), None)
    );
}

#[test]
fn internal_rows_are_metadata_without_contents() {
    let text = "PRIVATE";
    for row in [
        json!({"type":"last-prompt","leafUuid":"leaf","lastPrompt":text}),
        json!({"type":"api-request-blob","hash":"h","message":{"role":"user","content":text}}),
        json!({"type":"queue-operation","operation":"enqueue","content":text}),
        json!({"type":"system","subtype":"turn_duration","uuid":"u","parentUuid":"p","durationMs":1}),
        json!({"type":"system","subtype":"local_command","uuid":"u","parentUuid":"p","content":text}),
        json!({"type":"attachment","uuid":"u","parentUuid":"p","attachment":{"type":"environment","content":text},"rendered":[text]}),
    ] {
        let rows = read(row.clone());
        assert_eq!(rows.len(), 1, "{row}");
        assert_eq!(rows[0].event.kind, Kind::Metadata, "{row}");
        assert!(rows[0].blocks.is_empty(), "{row}");
        // Consumers still need these rows to follow the parent chain.
        assert_eq!(
            rows[0].event.parent_id.as_deref(),
            row["parentUuid"].as_str()
        );
        assert_eq!(rows[0].leaf_id.as_deref(), row["leafUuid"].as_str());
    }
    for row in [
        json!({"type":"api-request-v2"}),
        json!({"type":"system","subtype":"future"}),
    ] {
        assert_eq!(
            read(row)[0].event.kind,
            Kind::Diagnostic(Diagnostic::UnknownRecord)
        );
    }
    // An unlisted attachment can hold input, so it stays visible as unsupported.
    let other = read(json!({"type":"attachment","attachment":{"type":"future"}}));
    assert_eq!(other[0].event.kind, Kind::Message(Role::Unknown));
    assert_eq!(other[0].blocks, [Block::Unsupported]);
}
