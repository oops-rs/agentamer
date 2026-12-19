#![cfg(feature = "portable-transcript")]
use agentamer::portable::*;

const S: Scope = Scope {
    conversation: 1,
    branch: 1,
    epoch: 1,
};
fn item(id: Id, text: &str) -> Item {
    Item::V1 {
        slot: Slot {
            scope: S,
            key: Key { id, revision: 1 },
            order: id,
            turn: id,
            completion: Completion::Completed,
        },
        origin: Origin {
            source: 1,
            generation: 1,
            position: id,
            index: 0,
        },
        body: Body::Visible(Speaker::User, text.into()),
    }
}

#[test]
fn versioned_private_ir() {
    let mut record = item(1, "hello");
    let Item::V1 { body, .. } = &mut record;
    *body = Body::Local(serde_json::json!({"authorized_local":[1,2]}));
    let mut json = serde_json::to_value(&record).expect("encode");
    assert!(serde_json::from_value::<Item>(json.clone()).expect("decode") == record);
    json["version"] = "V2".into();
    assert!(serde_json::from_value::<Item>(json).is_err());
}

#[test]
fn rebuild_mirrors_edits_and_quarantine() {
    let mut t = HandoffIndex::new(S);
    let a = item(1, "same");
    let mut b = item(2, "same");
    t.apply(a.clone(), Mapping::Original);
    t.apply(b.clone(), Mapping::Original);
    let mut mirror = a.clone();
    let Item::V1 { origin, .. } = &mut mirror;
    origin.position = 8;
    assert_eq!(t.apply(mirror, Mapping::Mirror), Change::Folded);
    let Item::V1 { slot, .. } = &mut b;
    slot.key.revision = 2;
    slot.completion = Completion::Interrupted;
    assert_eq!(t.apply(b, Mapping::Original), Change::Revised);
    assert_eq!(t.apply(item(2, "same"), Mapping::Original), Change::Ignored);
    let mut foreign = item(3, "foreign");
    let Item::V1 { slot, .. } = &mut foreign;
    slot.scope.branch = 2;
    t.apply(foreign, Mapping::Original);
    t.apply(item(4, "copy"), Mapping::Imported);
    assert_eq!(t.slot_count().expect("ok"), 2);
    assert_eq!(
        t.apply(item(1, "changed"), Mapping::Original),
        Change::Quarantined
    );
    assert!(t.slot_count().is_none());
    let scope = t.reset().expect("epoch");
    assert_eq!(t.apply(a, Mapping::Original), Change::Ignored);
    assert_eq!(scope.epoch, 2);
    assert_eq!(t.slot_count().expect("empty"), 0);
}

#[cfg(feature = "transcript-codex")]
#[test]
fn reader_pagination_and_unknown_mapping() {
    use agentamer::transcript::*;
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new().expect("temp");
    for text in ["你好", "hello", "hello", "imported"] {
        writeln!(file,"{}",serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":text}})).expect("fixture");
    }
    let source = Transcript::open(Source::codex(file.path())).expect("open");
    for records in [1, 2, 20] {
        let mut index = HandoffIndex::new(S);
        let mut cursor = ContentCursor::default();
        let mut id = 0;
        loop {
            let page = source
                .content()
                .poll(
                    &cursor,
                    Limits {
                        records,
                        ..Default::default()
                    },
                )
                .expect("read");
            for r in page.records {
                id += 1;
                index.observe(
                    item(id, "").slot(),
                    1,
                    1,
                    &r,
                    if id == 4 {
                        Mapping::Imported
                    } else {
                        Mapping::Original
                    },
                );
            }
            cursor = page.next;
            if !page.more {
                break;
            }
        }
        assert_eq!(index.slot_count(), Some(3));
        assert_eq!(
            index.apply(item(6, "?"), Mapping::Unknown),
            Change::Quarantined
        );
    }
}
