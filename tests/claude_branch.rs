#![cfg(all(feature = "transcript-claude", feature = "transcript-content"))]
use agentamer::transcript::*;
use serde_json::json;
use std::io::Write;

#[test]
fn physical_branch_evidence() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for row in [
        json!({"type":"user","uuid":"root","message":{"content":"start"}}),
        json!({"type":"assistant","parentUuid":"root","uuid":"a","message":{"content":"left"}}),
        json!({"type":"assistant","parentUuid":"root","uuid":"b","isSidechain":true,"message":{"content":"right"}}),
        json!({"type":"summary","leafUuid":"a","summary":"same"}),
        json!({"type":"summary","leafUuid":"PRIVATE-leaf","parentUuid":"root","summary":[{"type":"thinking","thinking":"PRIVATE"},{"type":"text","text":"same"},{"type":"redacted_thinking","data":"PRIVATE"}],"message":{"usage":{"output_tokens":10}}}),
        json!({"type":"user","isCompactSummary":true,"isMeta":true,"message":{"content":"same","usage":{"output_tokens":10}}}),
        json!({"type":"system","subtype":"compact_boundary"}),
        json!({"type":"future","isSidechain":true,"leafUuid":"b","content":"PRIVATE"}),
        json!({"type":"summary","leafUuid":"bad\nid","summary":"same"}),
        json!({"type":"user","isCompactSummary":false,"message":{"content":"same"}}),
    ] {
        writeln!(file, "{row}").unwrap();
    }
    let reader = Transcript::open(Source::claude(file.path())).unwrap();
    let metadata = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    assert_eq!(metadata.events.len(), 10);
    assert_eq!(
        metadata.events[3].kind,
        Kind::Diagnostic(Diagnostic::UnknownRecord)
    );
    assert_eq!(metadata.events[3].parent_id, None);
    assert_eq!(metadata.events[5].kind, Kind::Message(Role::Summary));
    assert!(metadata.events.iter().all(|e| e.usage.is_none()));
    let view = reader.content();
    let all = view
        .poll(&ContentCursor::default(), Limits::default())
        .unwrap();
    let r = &all.records;
    assert_eq!(r.len(), 10);
    assert!(
        r.windows(2)
            .all(|p| p[0].event.position < p[1].event.position)
    );
    assert_eq!(r[1].event.parent_id.as_deref(), Some("root"));
    assert_eq!(r[2].event.parent_id, r[1].event.parent_id);
    assert!(r[2].event.sidechain && r[7].event.sidechain);
    assert_eq!(r[3].event.parent_id.as_deref(), Some("a"));
    assert_eq!(r[4].event.parent_id.as_deref(), Some("root"));
    for item in &r[3..6] {
        assert_eq!(item.event.kind, Kind::Message(Role::Summary));
        assert_eq!(item.blocks, [Block::Text("same".into())]);
    }
    assert!(r.iter().all(|item| item.event.usage.is_none()));
    assert_eq!(r[6].event.kind, Kind::Compaction(CompactionKind::Full));
    assert_eq!(r[7].blocks, [Block::Unsupported]);
    assert_eq!(r[9].origin, ContentOrigin::Native);
    assert!(!format!("{r:?}").contains("PRIVATE"));
    let one = Limits {
        records: 1,
        ..Default::default()
    };
    let mut cursor = ContentCursor::default();
    for item in r {
        let page = view.poll(&cursor, one).unwrap();
        assert_eq!(page.records, std::slice::from_ref(item));
        let encoded = serde_json::to_string(&page.next).unwrap();
        assert!(!encoded.contains("PRIVATE"));
        cursor = serde_json::from_str(&encoded).unwrap();
    }
    let mut page = view.latest(one).unwrap();
    for item in r.iter().rev() {
        assert_eq!(page.records, std::slice::from_ref(item));
        if let Some(edge) = page.earlier {
            page = view.before(&edge, one).unwrap();
        } else {
            assert_eq!(item, &r[0]);
            break;
        }
    }
    assert_eq!(r[3].origin, ContentOrigin::ClaudeSummary);
    assert_eq!(r[4].origin, ContentOrigin::ClaudeSummary);
    assert_eq!(r[5].origin, ContentOrigin::ClaudeCompactSummary);
    assert_eq!(r[3].leaf_id.as_deref(), Some("a"));
    assert_eq!(r[4].leaf_id.as_deref(), Some("PRIVATE-leaf"));
    assert_eq!(r[5].leaf_id, None);
    assert_eq!(r[7].leaf_id.as_deref(), Some("b"));
    assert_eq!(r[8].leaf_id, None);
    assert_eq!(r[8].event.parent_id, None);
}

#[test]
fn non_sidechain_siblings_can_reuse_a_tool_id_without_selecting_a_leaf() {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    let mut offsets = Vec::new();
    for row in [
        json!({"type":"user","uuid":"root","message":{"content":"start"}}),
        json!({"type":"assistant","uuid":"left","parentUuid":"root","message":{"content":[{"type":"thinking","thinking":"DO-NOT-EXPORT"},{"type":"tool_use","id":"tool","name":"test","input":{}}]}}),
        json!({"type":"user","uuid":"one","parentUuid":"left","message":{"content":[{"type":"tool_result","tool_use_id":"tool","content":"first"}]}}),
        json!({"type":"assistant","uuid":"private","parentUuid":"root","message":{"content":[{"type":"redacted_thinking","data":"DO-NOT-EXPORT"}]}}),
        json!({"type":"assistant","uuid":"right","parentUuid":"root","message":{"content":[{"type":"tool_use","id":"tool","name":"test","input":{}}]}}),
        json!({"type":"user","uuid":"two","parentUuid":"right","message":{"content":[{"type":"tool_result","tool_use_id":"tool","content":"second"}]}}),
        json!({"type":"summary","leafUuid":"one","summary":"earlier branch"}),
    ] {
        offsets.push(f.as_file().metadata().unwrap().len());
        writeln!(f, "{row}").unwrap();
    }
    let t = Transcript::open(Source::claude(f.path())).unwrap();
    let page = t.content().latest(Limits::default()).unwrap();
    let records = &page.records;
    assert_eq!(records.len(), 7);
    assert!(records.iter().all(|r| !r.event.sidechain));
    assert!(records[3].blocks.is_empty());
    for (r, offset) in records.iter().zip(offsets) {
        assert_eq!((r.event.position, r.event.index), (offset, 0));
    }
    for i in [1, 4] {
        assert_eq!(records[i].event.kind, Kind::ToolCall);
        assert_eq!(records[i].event.call_id.as_deref(), Some("tool"));
        assert_eq!(records[i + 1].event.call_id, records[i].event.call_id);
        assert_eq!(records[i + 1].event.parent_id, records[i].event.native_id);
    }
    assert_eq!(records[2].blocks, [Block::Output("first".into())]);
    assert_eq!(records[5].blocks, [Block::Output("second".into())]);
    assert_eq!(records[6].leaf_id, records[2].event.native_id);
    assert!(
        !serde_json::to_string(&page.next)
            .unwrap()
            .contains("DO-NOT-EXPORT")
    );
    assert!(!format!("{records:?}").contains("DO-NOT-EXPORT"));
    assert_eq!(t.context_snapshot().unwrap().compactions, 0);
}
