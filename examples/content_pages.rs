//! Self-contained evidence consumer. Only temporary synthetic files are opened.
//! Keep identifiers, payloads, and correlation state in the authorized application.
use agentamer::transcript::*;
use std::io::Write;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let one = Limits {
        records: 1,
        ..Limits::default()
    };
    let path = home.path().join("rollout");
    let mut file = std::fs::File::create(&path)?;
    file.write_all(br#"{"type":"session_meta","payload":{"id":"thread"}}
{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c","arguments":"{\"cmd\":\"echo fixture\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":{"content":"fixture","exit_code":0}}}
"#)?;
    let codex = Transcript::open(Source::codex(path).expect_session("thread"))?;
    let reader = codex.content();
    let tail = reader.latest(one)?;
    let previous = reader.before(tail.earlier.as_ref().ok_or("missing prior call")?, one)?;
    let result = &tail.records[0];
    let call = &previous.records[0];
    assert!(call.event.call_id.is_some() && call.event.call_id == result.event.call_id);
    assert!(
        call.blocks
            .iter()
            .any(|b| matches!(b,Block::Command(s) if s=="echo fixture"))
    );
    assert!(
        result.event.exit_code == Some(0)
            && matches!(result.blocks.as_slice(),[Block::Output(s)] if s=="fixture")
    );

    let saved = serde_json::to_vec(&tail.next)?;
    file.write_all(
        br#"{"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"end"}}
"#,
    )?;
    let live = reader.poll(&serde_json::from_slice(&saved)?, one)?;
    assert!(live.records[0].event.kind == Kind::TurnInterrupted);
    assert!(reader.poll(&live.next, one)?.records.is_empty());

    let path = home.path().join("conversation");
    std::fs::write(&path,br#"{"type":"attachment","sessionId":"conversation","attachment":{"type":"queued_command","prompt":"notice"}}
{"type":"assistant","sessionId":"conversation","uuid":"failure","isApiErrorMessage":true,"error":"server_error","message":{"content":"unavailable"}}
{"type":"assistant","sessionId":"conversation","uuid":"reply","parentUuid":"failure","message":{"content":"ok","stop_reason":"end_turn"}}
"#)?;
    let claude = Transcript::open(Source::claude(path).expect_session("conversation"))?;
    let mut cursor = ContentCursor::default();
    let mut observed = (false, false, false);
    loop {
        let batch = claude.content().poll(&cursor, one)?;
        for record in batch.records {
            if record.event.sidechain {
                continue;
            }
            for block in record.blocks {
                match block {
                    Block::Text(s)
                        if record.origin == ContentOrigin::ClaudeAttachment && s == "notice" =>
                    {
                        observed.0 = true
                    }
                    Block::Error(s) if s == "unavailable" => observed.1 = true,
                    Block::Stop(reason)
                        if reason == "end_turn"
                            && record.event.parent_id.as_deref() == Some("failure") =>
                    {
                        observed.2 = true
                    }
                    _ => {}
                }
            }
        }
        cursor = batch.next;
        if !batch.more {
            break;
        }
    }
    assert_eq!(observed, (true, true, true));

    let path = home.path().join("demo.db");
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(include_str!("../tests/agy_schema.sql"))?;
    // step.type=14, status=3, user_input.user_response="hello"
    db.execute_batch(
        "INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format)
        VALUES (8,14,3,X'1804',X'080E20039A0107120568656C6C6F',0)",
    )?;
    drop(db);
    let agy = Transcript::open(Source::agy_database(path).expect_session("demo"))?;
    let page = agy.content().latest(one)?;
    assert!(matches!(page.records[0].blocks.as_slice(),[Block::Text(s)] if s=="hello"));
    assert_eq!(page.records[0].event.position, 16);
    println!(
        "Verified tool correlation, replay, live continuation, recovery evidence and SQLite content"
    );
    Ok(())
}
