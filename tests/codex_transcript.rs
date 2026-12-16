#![cfg(feature = "transcript-codex")]
use agentamer::transcript::*;
use serde_json::{Value, json};
use std::io::Write;

fn fixture(records: &[Value]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for record in records {
        writeln!(file, "{record}").unwrap();
    }
    file
}

fn request(id: &str, total: u64) -> Value {
    json!({"type":"token_usage_record","payload":{
        "response_id":id,"thread_id":"thread","session_id":"root","turn_id":"turn",
        "usage":{"input_tokens":10,"cached_input_tokens":7,"cache_write_input_tokens":1,"output_tokens":4,"reasoning_output_tokens":2},
        "thread_token_usage":{"input_tokens":total}
    }})
}

fn snapshot(total: u64) -> Value {
    json!({"type":"event_msg","payload":{"type":"token_count","info":{
        "model_context_window":300,
        "last_token_usage":{"input_tokens":10,"output_tokens":4},
        "total_token_usage":{"input_tokens":total}
    }}})
}

fn scan(file: &tempfile::NamedTempFile, count: usize) -> Vec<Event> {
    let t = Transcript::open(Source::codex(file.path())).unwrap();
    let mut cursor = Cursor::default();
    let mut all = vec![];
    loop {
        let batch = t
            .poll(
                &cursor,
                Limits {
                    records: count,
                    ..Default::default()
                },
            )
            .unwrap();
        all.extend(batch.events);
        cursor = serde_json::from_slice(&serde_json::to_vec(&batch.next).unwrap()).unwrap();
        if !batch.more {
            break;
        }
    }
    all
}

#[test]
fn modern_spending_and_mirrors() {
    let file = fixture(&[
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn"}}),
        json!({"type":"turn_context","payload":{"model":"m1"}}),
        request("a", 10),
        snapshot(10),
        snapshot(10),
        json!({"type":"turn_context","payload":{"model":"m2"}}),
        request("b", 20),
        snapshot(20),
        json!({"type":"event_msg","payload":{"type":"turn_aborted"}}),
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        json!({"type":"token_usage_record","payload":{"thread_id":"other","usage":{"input_tokens":41},"response_id":"c"}}),
    ]);
    let events = scan(&file, 1);
    assert_eq!(events, scan(&file, 256));
    assert_eq!(events.len(), 11);
    assert_eq!(events[3].kind, Kind::Usage);
    assert_eq!(events[3].model.as_deref(), Some("m1"));
    assert_eq!(
        events[3].usage,
        Some(TokenUsage {
            input: Some(10),
            cached: Some(7),
            creation: Some(1),
            reasoning: Some(2),
            output: Some(4),
            ..Default::default()
        })
    );
    assert_eq!(events[4].kind, Kind::Snapshot);
    assert_eq!(events[4].context_window, Some(300));
    assert_eq!(events[5].usage, None);
    assert_eq!(events[7].request_id.as_deref(), Some("b"));
    assert_eq!(events[7].model.as_deref(), Some("m2"));
    assert_eq!(events[7].cumulative.unwrap().input, Some(20));
    assert_eq!(events[9].kind, Kind::TurnInterrupted);
    assert_eq!(events[10].kind, Kind::SessionResumed);
}

#[test]
fn legacy_snapshots_do_not_turn_estimates_into_requests() {
    let file = fixture(&[
        snapshot(10),
        snapshot(10),
        snapshot(20),
        snapshot(5),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":15}}}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":25},"last_token_usage":{"input_tokens":0,"output_tokens":0,"total_tokens":500}}}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":17}}}}),
    ]);
    let events = scan(&file, 1);
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            Kind::Usage,
            Kind::Snapshot,
            Kind::Usage,
            Kind::Usage,
            Kind::Snapshot,
            Kind::Snapshot,
            Kind::Snapshot
        ]
    );
    assert!(events[4].usage.is_none() && events[5].usage.is_none());
    assert_eq!(events[6].usage.unwrap().input, Some(17));
}

#[test]
fn consecutive_compactions_skip_replacement_and_notification() {
    let file = fixture(&[
        json!({"type":"compacted","payload":{"window_id":2,"message":"summary","replacement_history":[{"type":"message","role":"assistant","content":"x".repeat(2<<20)}]}}),
        json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
        json!({"type":"compacted","payload":{"window_id":"next","previous_window_id":2,"compaction_response_id":"response"}}),
        json!({"type":"compacted","payload":{"window_id":"next"}}),
        json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
    ]);
    let e = scan(&file, 1);
    assert_eq!(e.len(), 3);
    assert_eq!(e[0].kind, Kind::Compaction(CompactionKind::Full));
    assert_eq!(e[1].kind, Kind::Message(Role::Summary));
    assert_eq!(e[1].index, 1);
    assert_eq!(e[2].previous_window_id, e[0].window_id);
    assert_eq!(e[2].request_id.as_deref(), Some("response"));
}

#[test]
fn subagent_tools_and_private_output() {
    let file = fixture(&[
        json!({"type":"session_meta","payload":{"id":"child","parent_thread_id":"thread","session_id":"thread"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"edit","call_id":"c","input":"private"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c","output":"Chunk ID: 123\nProcess exited with code 12\nOutput:\nprivate"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"d","output":{"content":[{"type":"input_text","text":"π"}]}}}),
    ]);
    let e = scan(&file, 1);
    assert!(
        e.iter()
            .all(|x| x.sidechain && x.session_id.as_deref() == Some("child"))
    );
    assert_eq!(e[1].call_id, e[2].call_id);
    assert_eq!(e[1].bytes, Some(7));
    assert_eq!(e[2].exit_code, Some(12));
    assert_eq!(e[2].status, Some(Status::Failure));
    assert_eq!(e[3].status, Some(Status::Unknown));
    assert_eq!(e[3].bytes, Some(2));
    assert_eq!(e[3].fingerprint, None);
    assert!(!format!("{e:?}").contains("private"));
}

#[test]
fn malformed_thread_id_and_counter_are_diagnostic() {
    let file = fixture(&[
        json!({"type":"session_meta","payload":{"id":"../bad"}}),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":-1}}}}),
        snapshot(50),
    ]);
    let events = scan(&file, 1);
    assert_eq!(
        events[0].kind,
        Kind::Diagnostic(Diagnostic::MissingIdentity)
    );
    assert_eq!(events[1].kind, Kind::Diagnostic(Diagnostic::Malformed));
    assert_eq!(events[2].kind, Kind::Usage);
}

#[test]
fn recorded_requests_are_not_cumulative_counters() {
    let file = fixture(&[
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        request("a", 10),
        request("a", 10),
        snapshot(10),
        json!({"type":"compacted","payload":{"window_id":1}}),
        json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
        request("b", 20),
        snapshot(20),
        request("c", 10),
    ]);
    let s = Transcript::open(Source::codex(file.path()))
        .unwrap()
        .context_snapshot()
        .unwrap();
    assert_eq!(s.requests, 3);
    assert_eq!(s.recorded.input, Some(30));
    assert_eq!(s.recorded.cached, Some(21));
    assert_eq!(s.reported.unwrap().input, Some(10));
    assert_eq!(s.counter_resets, 1);
    assert_eq!(s.compactions, 1);
    assert_eq!(s.since_compaction, 2);
    let boundary = s.last_compaction.as_ref().unwrap();
    assert_eq!((boundary.before, boundary.after), (Some(10), Some(10)));
}

#[test]
fn more_complete_counter_fields_do_not_establish_a_new_request() {
    let mut expanded = snapshot(10);
    expanded["payload"]["info"]["total_token_usage"]["output_tokens"] = json!(4);
    let file = fixture(&[snapshot(10), expanded, snapshot(10)]);
    let events = scan(&file, 1);
    assert_eq!(events.iter().filter(|e| e.kind == Kind::Usage).count(), 1);
}

#[test]
fn old_response_replay_cannot_rewind_the_following_metadata() {
    let mut a = request("a", 20);
    a["payload"]["model"] = json!("m1");
    let mut b = request("b", 40);
    b["payload"]["model"] = json!("m2");
    let file = fixture(&[
        a.clone(),
        b,
        a,
        json!({"type":"event_msg","payload":{"type":"task_complete"}}),
    ]);
    let events = scan(&file, 1);
    assert_eq!(events.last().unwrap().model.as_deref(), Some("m2"));
    let s = Transcript::open(Source::codex(file.path()))
        .unwrap()
        .context_snapshot()
        .unwrap();
    assert_eq!(s.requests, 2);
    assert_eq!(s.model.as_deref(), Some("m2"));
    assert_eq!(s.model_changes, 1);
    assert_eq!(s.counter_resets, 0);
    assert_eq!(s.reported.unwrap().input, Some(40));
}

#[test]
fn dense_payload_is_bounded_but_replacement_history_is_skipped() {
    let elements = vec![0; 500000];
    let file = fixture(&[
        json!({"type":"response_item","payload":{"type":"message","content":elements}}),
        json!({"type":"compacted","payload":{"window_id":1,"replacement_history":elements}}),
    ]);
    let events = scan(&file, 1);
    assert_eq!(events[0].kind, Kind::Diagnostic(Diagnostic::Oversized));
    assert_eq!(events[1].kind, Kind::Compaction(CompactionKind::Full));
}

#[test]
fn child_resume_cannot_charge_root_even_after_cursor_restart() {
    for child in [false, true] {
        let mut first = json!({"type":"session_meta","payload":{"id":"thread"}});
        if child {
            first["payload"]["parent_thread_id"] = json!("parent");
        }
        let file = fixture(&[
            first,
            json!({"type":"session_meta","payload":{"id":"thread"}}),
            request("one", 10),
        ]);
        let events = scan(&file, 1);
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|e| e.sidechain == child));
        let t = Transcript::open(Source::codex(file.path())).unwrap();
        assert_eq!(t.context_snapshot().unwrap().requests, u64::from(!child));
    }
}
