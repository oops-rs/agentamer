//! Exercise published APIs used by native hosts without launching a model.
use agentamer::{
    harness::{agy, claude, codex},
    process::{BoundProcess, inspect},
};

#[test]
fn process_binding_wire_and_scoped_conversation() {
    let actor = BoundProcess::capture(inspect(std::process::id()).unwrap().identity).unwrap();
    let wire = serde_json::to_value(&actor).unwrap();
    assert_eq!(wire.as_object().unwrap().len(), 3);
    assert_eq!(wire["pid"], std::process::id());
    assert!(wire["birth"].is_u64());
    assert!(wire["boot"].is_string());
    let restored: BoundProcess = serde_json::from_value(wire).unwrap();
    assert!(actor == restored && restored.live());

    let home = tempfile::tempdir().unwrap();
    let id = "01234567-89ab-4def-8123-456789abcdef";
    assert!(agy::valid_id(id) && claude::valid_id(id) && codex::valid_uuid(id));
    let db = agy::conversation_db_path(home.path(), id).unwrap();
    assert!(db.starts_with(home.path()) && !db.exists());
    assert!(agy::conversation_db_path(home.path(), "../invalid").is_none());
}
