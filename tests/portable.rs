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
