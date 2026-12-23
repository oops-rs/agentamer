#![cfg(all(
    feature = "transcript-content",
    feature = "transcript-codex",
    feature = "transcript-claude",
    feature = "transcript-agy"
))]

use agentamer::transcript::*;
use serde_json::{Value, json};
use std::io::Write;
use tempfile::NamedTempFile;

const TIME: &str = "2026-12-13T02:00:00Z";
fn delivery(seq: u8) -> String {
    format!("[senate · demo · seq {seq} · from [senator::alex] · note]\n│ PRIVATE body\n")
}

fn read(source: Source) -> Vec<ContentRecord> {
    let transcript = Transcript::open(source).unwrap();
    let page = transcript.content().latest(Limits::default()).unwrap();
    assert!(page.earlier.is_none() && !page.pending);
    assert!(!format!("{:?}", page.records).contains("PRIVATE"));
    assert!(
        !serde_json::to_string(&page.next)
            .unwrap()
            .contains("PRIVATE")
    );
    page.records
}

fn lines(rows: &[Value], source: impl FnOnce(&std::path::Path) -> Source) -> Vec<ContentRecord> {
    let mut file = NamedTempFile::new().unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    read(source(file.path()))
}

#[test]
fn codex_mirror_is_not_a_second_delivery() {
    let rows = lines(
        &[
            json!({"type":"session_meta","payload":{"id":"demo"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":delivery(4)}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":delivery(4)}]}}),
            json!({"type":"response_item","payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"PRIVATE reasoning"}]}}),
            json!({"type":"response_item","payload":{"type":"message","thread_id":"child","role":"user","content":[{"type":"input_text","text":delivery(5)}]}}),
        ],
        |p| Source::codex(p),
    );
    let visible: Vec<_> = rows.iter().filter(|r| !r.blocks.is_empty()).collect();
    assert_eq!(visible.len(), 2);
    for record in &visible {
        assert_eq!(record.event.kind, Kind::Message(Role::User));
        assert_eq!(record.blocks, [Block::Text(delivery(4))]);
    }
    assert_eq!(visible[0].origin, ContentOrigin::CodexNotification);
    assert_eq!(visible[1].origin, ContentOrigin::Native);
}

#[test]
fn claude_consumed_prompts_survive_but_enqueue_does_not() {
    let rows = lines(
        &[
            json!({"type":"user","isMeta":true,"timestamp":TIME,"message":{"role":"user","content":delivery(4)}}),
            json!({"type":"attachment","timestamp":TIME,"attachment":{"type":"queued_command","prompt":delivery(5)}}),
            json!({"type":"attachment","timestamp":TIME,"attachment":{"type":"hook_additional_context","content":[delivery(6)]}}),
            json!({"type":"queue-operation","operation":"enqueue","content":delivery(7)}),
        ],
        |p| Source::claude(p),
    );
    assert_eq!(rows.len(), 4);
    for (r, (seq, role, origin)) in rows.iter().zip([
        (4, Role::Injected, ContentOrigin::Native),
        (5, Role::Unknown, ContentOrigin::ClaudeAttachment),
        (6, Role::Injected, ContentOrigin::ClaudeAttachment),
    ]) {
        assert_eq!(r.event.timestamp.as_deref(), Some(TIME));
        assert_eq!(r.event.kind, Kind::Message(role));
        assert_eq!(r.origin, origin);
        assert_eq!(r.blocks, [Block::Text(delivery(seq))]);
    }
    // Known, but not consumed: no message and none of its text.
    assert_eq!(rows[3].event.kind, Kind::Metadata);
    assert!(rows[3].blocks.is_empty());
}

#[test]
fn claude_main_clean_end_vetoes_earlier_drop_despite_sidechain_error() {
    let msg = "API Error: Connection lost mid-response.";
    let drop_row = json!({"type":"assistant","uuid":"drop","timestamp":TIME,"error":"server_error","isApiErrorMessage":true,
        "message":{"stop_reason":"stop_sequence","content":[{"type":"text","text":msg}]}});
    let mut child = drop_row.clone();
    child["isSidechain"] = json!(true);
    child["uuid"] = json!("child");
    let clean = json!({"type":"assistant","uuid":"ok","message":{"stop_reason":"end_turn","content":[
        {"type":"thinking","thinking":"PRIVATE reasoning"},{"type":"text","text":"PRIVATE answer"}]}});
    let rows = lines(&[drop_row, clean, child], |p| Source::claude(p));
    assert_eq!(rows.len(), 3);
    let mut main = rows.iter().rev().filter(|r| !r.event.sidechain);
    let end = main.next().unwrap();
    assert_eq!(end.event.kind, Kind::Message(Role::Assistant));
    assert_eq!(
        end.blocks,
        [
            Block::Text("PRIVATE answer".into()),
            Block::Stop("end_turn".into())
        ]
    );
    let error = main.next().unwrap();
    assert_eq!(error.event.kind, Kind::RuntimeError);
    assert_eq!(error.origin, ContentOrigin::ClaudeAssistantError);
    assert_eq!(error.event.timestamp.as_deref(), Some(TIME));
    assert_eq!(error.event.native_id.as_deref(), Some("drop"));
    assert_eq!(
        error.blocks,
        [
            Block::Error(msg.into()),
            Block::Stop("stop_sequence".into()),
            Block::ErrorClass("server_error".into())
        ]
    );
    assert_eq!(rows[2].event.kind, Kind::RuntimeError);
}

#[test]
fn agy_response_and_modified_reply_exclude_query_and_thinking() {
    // Synthetic length-delimited fields with one-byte lengths.
    fn field(key: &[u8], data: &[u8]) -> Vec<u8> {
        assert!(data.len() < 128);
        [key, &[data.len() as u8], data].concat()
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("agy_schema.sql")).unwrap();
    let user = [field(&[10], b"query"), field(&[18], delivery(4).as_bytes())].concat();
    let planner = [
        field(&[10], b"draft"),
        field(&[26], b"PRIVATE thinking"),
        field(&[66], b"PRIVATE final"),
    ]
    .concat();
    for (idx, kind, body) in [
        (0, 14, field(&[154, 1], &user)),
        (1, 15, field(&[162, 1], &planner)),
    ] {
        let payload = [vec![8, kind, 32, 3], body].concat();
        db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES(?,?,3,X'1804',?,0)",rusqlite::params![idx,kind,payload]).unwrap();
    }
    // Same literal envelope in query only must stay distinguishable.
    let query = field(&[154, 1], &field(&[10], delivery(4).as_bytes()));
    let payload = [vec![8, 14, 32, 3], query].concat();
    db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) VALUES(2,14,3,X'1804',?,0)",[payload]).unwrap();
    let rows = read(Source::agy_database(path).expect_session("demo"));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].blocks, [Block::Query(delivery(4))]);
    assert_eq!(rows[0].event.kind, Kind::Message(Role::User));
    assert_eq!(rows[0].blocks, [Block::Text(delivery(4))]);
    assert_eq!(rows[1].event.kind, Kind::Message(Role::Assistant));
    assert_eq!(rows[1].blocks, [Block::Text("PRIVATE final".into())]);
}

#[test]
fn identical_error_text_does_not_merge_system_and_assistant_or_mask_stop() {
    let rows = lines(
        &[
            json!({"type":"system","subtype":"api_error","message":"PRIVATE"}),
            json!({"type":"assistant","isApiErrorMessage":true,"error":"end_turn","message":{"content":"PRIVATE","stop_reason":"stop_sequence"}}),
        ],
        |p| Source::claude(p),
    );
    assert_eq!(rows[0].origin, ContentOrigin::ClaudeSystem);
    assert_eq!(rows[1].origin, ContentOrigin::ClaudeAssistantError);
    assert_eq!(
        rows[1].blocks,
        [
            Block::Error("PRIVATE".into()),
            Block::Stop("stop_sequence".into()),
            Block::ErrorClass("end_turn".into())
        ]
    );
    assert!(rows.iter().all(|r| r.event.kind == Kind::RuntimeError));
}

#[test]
fn unknown_final_fragment_does_not_swallow_an_explicit_stop_or_leak_payload() {
    let rows = lines(
        &[
            json!({"type":"assistant","uuid":"end","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"answer"},{"type":"future","value":"PRIVATE"}]}}),
            json!({"type":"assistant","uuid":"fail","isApiErrorMessage":true,"error":"server_error","message":{"content":[{"type":"future","value":"PRIVATE"}]}}),
        ],
        |p| Source::claude(p),
    );
    let stops = rows
        .iter()
        .flat_map(|r| &r.blocks)
        .filter(|b| matches!(b,Block::Stop(s) if s=="end_turn"))
        .count();
    assert_eq!(stops, 1);
    assert!(rows.iter().any(|r| r.event.kind == Kind::RuntimeError
        && r.blocks == [Block::ErrorClass("server_error".into())]));
    assert_eq!(
        rows.iter()
            .filter(
                |r| matches!(r.event.kind, Kind::Diagnostic(_)) && r.blocks == [Block::Unsupported]
            )
            .count(),
        2
    );
}
