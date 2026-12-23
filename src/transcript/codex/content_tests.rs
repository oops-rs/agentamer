use super::*;
use serde_json::json;

// Default content keeps reasoning out entirely.
fn project(line: &[u8], base: Event, out: &mut Vec<ContentRecord>) -> Result<(), Diagnostic> {
    super::project(&jsonl::Line::new(line, None), base, out, false, false)
}

fn read(kind: &str, p: Value) -> Vec<ContentRecord> {
    let line = json!({"type":kind,"timestamp":"time","payload":p}).to_string();
    let mut out = vec![];
    project(
        line.as_bytes(),
        Event {
            position: 17,
            sidechain: true,
            ..Default::default()
        },
        &mut out,
    )
    .expect("valid synthetic rollout");
    assert!(out.iter().all(|r| r.event.position == 17
        && r.event.sidechain
        && r.event.timestamp.as_deref() == Some("time")));
    out
}

#[test]
fn ordered_content_and_privacy() {
    let msg = read(
        "response_item",
        json!({"type":"message","id":"a","turn_id":"t","parent_id":"p","role":"assistant","content":[
        {"type":"output_text","text":"hello"},{"type":"input_image","image_url":"https://example.invalid/x"},
        {"type":"reasoning_text","text":"hidden"},{"type":"input_image","image_url":"data:image/png;base64,hidden"}]}),
    );
    assert_eq!(
        msg[0].blocks,
        [
            Block::Text("hello".into()),
            Block::Attachment {
                reference: "https://example.invalid/x".into(),
                media_type: None
            },
            Block::Unsupported,
            Block::Unsupported
        ]
    );
    let e = &msg[0].event;
    assert_eq!(
        (
            &e.kind,
            e.native_id.as_deref(),
            e.turn_id.as_deref(),
            e.parent_id.as_deref()
        ),
        (
            &Kind::Message(Role::Assistant),
            Some("a"),
            Some("t"),
            Some("p")
        )
    );
    assert!(!format!("{msg:?}").contains("hello"));
    let reasoning = read(
        "response_item",
        json!({"type":"reasoning","summary":"hidden","content":"hidden","encrypted_content":"hidden"}),
    );
    assert!(reasoning[0].blocks.is_empty());
    for role in ["user", "assistant"] {
        let plain = read(
            "response_item",
            json!({"type":"message","role":role,"content":"plain"}),
        );
        assert_eq!(plain[0].blocks, [Block::Text("plain".into())]);
    }
}

#[test]
fn metadata_ablation_and_physical_replay() {
    let mut state = State::default();
    let mut meta = vec![];
    let mut content = vec![];
    for (i,line) in [
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"hello"}}"#,
        r#"{"type":"compacted","payload":{"message":"summary","window_id":"w","replacement_history":[{"content":"hidden"}]}}"#,
        r#"{"type":"compacted","payload":{"message":"summary","window_id":"w"}}"#,
    ].iter().enumerate(){
        let base=Event{position:i as u64,..Default::default()};
        parse(&jsonl::Line::new(line.as_bytes(),None),&mut state,base.clone(),&mut meta,None).expect("valid synthetic rollout");
        project(line.as_bytes(),base,&mut content).expect("valid synthetic rollout");
    }
    assert_eq!(meta.len(), 2);
    assert_eq!(content.len(), 5);
    assert_eq!(content[0].blocks, [Block::Text("hello".into())]);
    for i in [2, 4] {
        assert_eq!(content[i].blocks, [Block::Text("summary".into())]);
        assert_eq!(content[i].event.position, (i / 2) as u64);
    }
}

#[test]
fn tools_and_status() {
    let args = r#"{"cmd":"echo hello"}"#;
    let call = read(
        "response_item",
        json!({"type":"function_call","name":"exec_command","call_id":"c","arguments":args}),
    );
    assert_eq!(
        call[0].blocks,
        [
            Block::Arguments(args.into()),
            Block::Command("echo hello".into())
        ]
    );
    let result = read(
        "response_item",
        json!({"type":"function_call_output","call_id":"c","output":{"content":[{"type":"input_text","text":"out"}],"stderr":"err","exit_code":2}}),
    );
    assert_eq!(result[0].event.call_id.as_deref(), Some("c"));
    assert_eq!(result[0].event.status, Some(Status::Failure));
    assert_eq!(
        result[0].blocks,
        [Block::Output("out".into()), Block::Stderr("err".into())]
    );
    let command = read(
        "event_msg",
        json!({"type":"item_completed","item":{"type":"CommandExecution","id":"i","command":["echo","a b"],"aggregated_output":"a b","exit_code":0}}),
    );
    assert_eq!(command[0].event.exit_code, Some(0));
    assert_eq!(
        command[0].blocks,
        [
            Block::Command(r#"["echo","a b"]"#.into()),
            Block::Output("a b".into())
        ]
    );
    let diff = read(
        "event_msg",
        json!({"type":"item_completed","item":{"type":"FileChange","id":"i","changes":{"file":{"type":"update","unified_diff":"+line"}}}}),
    );
    assert_eq!(
        diff[0].blocks,
        [Block::Diff {
            path: Some("file".into()),
            before: None,
            after: None,
            patch: Some("+line".into())
        }]
    );
}

#[test]
fn failures_and_filtering() {
    let failed = read(
        "event_msg",
        json!({"type":"task_complete","error":{"message":"oops","codex_error_info":{"limit":{}}},"stop_reason":"error"}),
    );
    assert_eq!(
        failed[0].blocks,
        [
            Block::Error("oops".into()),
            Block::ErrorClass("limit".into())
        ]
    );
    assert_eq!(failed[1].blocks, [Block::Stop("error".into())]);
    let abort = read(
        "event_msg",
        json!({"type":"turn_aborted","reason":"interrupt"}),
    );
    assert_eq!(abort[0].event.status, Some(Status::Interrupted));
    assert_eq!(abort[0].blocks, [Block::Stop("interrupt".into())]);
    let mut out = vec![];
    project(br#"{"type":"event_msg","payload":{"thread_id":"other","type":"user_message","message":"hidden"}}"#,Event{session_id:Some("here".into()),..Default::default()},&mut out).expect("valid synthetic rollout");
    assert_eq!(
        project(
            br#"{"type":"response_item","payload":{"type":"unknown"}}"#,
            Event::default(),
            &mut out
        ),
        Err(Diagnostic::UnknownRecord)
    );
    assert_eq!(
        project(
            br#"{"type":"response_item","payload":{"type":"message","type":"reasoning"}}"#,
            Event::default(),
            &mut out
        ),
        Err(Diagnostic::Malformed)
    );
    assert!(out.is_empty());
}

#[test]
fn freeform_patch_has_ordered_paths_and_lossless_sections() {
    for (patch, expected) in [
        (
            "*** Begin Patch\n*** Update File: a b.rs\n@@\n+*** Delete File: ignored\n*** End Patch",
            vec![Some("a b.rs")],
        ),
        (
            "*** Begin Patch\r\n*** Add File: 新.txt\r\n+ok\r\n*** Delete File: old\r\n*** Update File: src/a\r\n*** Move to: dst\r\n*** End Patch\r\n",
            vec![Some("新.txt"), Some("old"), Some("src/a")],
        ),
        (
            "*** Begin Patch\n*** End Patch\n*** Add File: ignored",
            vec![None],
        ),
    ] {
        let records = read(
            "response_item",
            json!({"type":"custom_tool_call","name":"apply_patch","call_id":"p","input":patch}),
        );
        assert_eq!(records.len(), 1);
        let blocks = &records[0].blocks;
        assert_eq!(blocks[0], Block::Arguments(patch.into()));
        let mut body = String::new();
        let paths: Vec<_> = blocks[1..]
            .iter()
            .map(|block| {
                let Block::Diff {
                    path,
                    patch: Some(part),
                    ..
                } = block
                else {
                    panic!()
                };
                body.push_str(part);
                path.as_deref()
            })
            .collect();
        assert_eq!(paths, expected);
        assert_eq!(body, patch);
    }
}

#[test]
fn mcp_calls_and_internal_items() {
    let item = |ty: &str, item: Value| read("event_msg", json!({"type":ty,"item":item}));
    let call = json!({"type":"McpToolCall","id":"c","server":"senate","tool":"ask",
        "arguments":{"command":"not a shell","query":"q"},"status":"completed",
        "result":{"content":[{"type":"text","text":"answer"}],"isError":false}});
    let rows = item("item_completed", call.clone());
    assert_eq!(rows.len(), 1);
    let e = &rows[0].event;
    assert_eq!(e.kind, Kind::ToolResult);
    assert_eq!(e.tool_name.as_deref(), Some("mcp__senate__ask"));
    assert_eq!(e.tool_category(), Some(ToolCategory::Mcp));
    assert_eq!((e.call_id.as_deref(), e.bytes), (Some("c"), Some(6)));
    assert_eq!(e.status, Some(Status::Success));
    // Server-defined arguments never become a shell command.
    assert_eq!(
        rows[0].blocks,
        [
            Block::Arguments(call["arguments"].to_string()),
            Block::Output("answer".into())
        ]
    );
    let mut failed = call.clone();
    failed["result"]["isError"] = json!(true);
    assert_eq!(
        item("item_completed", failed.clone())[0].event.status,
        Some(Status::Failure)
    );
    failed["result"] = Value::Null;
    failed["status"] = json!("failed");
    failed["error"] = json!({"message":"down"});
    let rows = item("item_completed", failed);
    assert_eq!(rows[0].event.status, Some(Status::Failure));
    assert_eq!(rows[0].blocks[1..], [Block::Error("down".into())]);
    let mut started = call;
    started["status"] = json!("in_progress");
    let rows = item("item_started", started);
    assert_eq!(rows[0].event.kind, Kind::ToolCall);
    assert_eq!(rows[0].event.status, None);
    assert_eq!(rows[0].blocks.len(), 1);

    let image = item(
        "item_completed",
        json!({"type":"ImageView","id":"i","path":"/a.png"}),
    );
    assert_eq!(image[0].event.tool_name.as_deref(), Some("view_image"));
    assert!(
        matches!(&image[0].blocks[..], [Block::Attachment { reference, .. }] if reference == "/a.png")
    );

    for rows in [
        item(
            "item_completed",
            json!({"type":"ContextCompaction","id":"x"}),
        ),
        item(
            "item_completed",
            json!({"type":"Extension","kind":"clock.sleep","id":"x"}),
        ),
        read(
            "event_msg",
            json!({"type":"raw_response_completed","token_usage":{"input_tokens":9}}),
        ),
        read(
            "response_item",
            json!({"type":"compaction","encrypted_content":"PRIVATE"}),
        ),
        read(
            "response_item",
            json!({"type":"additional_tools","role":"developer","tools":["PRIVATE"]}),
        ),
        read(
            "response_item",
            json!({"type":"configuration_update","reasoning":{"effort":"PRIVATE"}}),
        ),
    ] {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event.kind, Kind::Metadata);
        assert!(rows[0].event.usage.is_none() && rows[0].blocks.is_empty());
    }
}
