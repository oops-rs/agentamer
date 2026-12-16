//! The host can correlate observations while keeping the two metrics separate.
use agentamer::{acp::*, transcript::*};
use serde_json::json;

#[test]
fn occupancy_does_not_create_a_request_or_prove_compaction() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let request = json!({"type":"token_usage_record","payload":{
        "thread_id":"native","response_id":"unique","usage":{"input_tokens":50}
    }});
    std::fs::write(file.path(), format!("{request}\n")).unwrap();
    let reader = Transcript::open(Source::codex(file.path()).expect_session("native")).unwrap();
    let history = reader.context_snapshot().unwrap();
    let mut calls = Default::default();
    let mut occupancy = None;
    for n in [80, 20] {
        let update = json!({"sessionUpdate":"usage_update","size":100,"used":n});
        if let Some(AcpMetadata::Usage { size, used }) =
            parse_update(&update, &mut calls).map(|e| e.metadata())
        {
            occupancy = Some((used, size));
        }
    }
    assert_eq!(occupancy, Some((20, 100)));
    assert_eq!(history.requests, 1);
    assert_eq!(history.last_request.unwrap().input, Some(50));
    assert_eq!(history.compactions, 0);
}
