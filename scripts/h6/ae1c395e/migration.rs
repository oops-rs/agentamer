// Run twice against the same synthetic path and unchanged inode.
// A separate example crate supplies agentamer, serde_json and no SDK defaults.
use agentamer::transcript::*;
use std::{fs, path::PathBuf};
fn main() {
    let dir = PathBuf::from(std::env::var_os("H6_CASES").unwrap());
    let capture = std::env::args().nth(1).unwrap() == "save";
    for name in ["Claude", "Codex"] {
        for long in [false, true] {
            let path = if long {
                dir.join(format!("long/{name}-09.jsonl"))
            } else {
                dir.join(format!(
                    "baseline/{}-lifecycle/step-09.jsonl",
                    name.to_lowercase()
                ))
            };
            let state = dir.join(format!("{name}-{long}.cursor"));
            let source = if name == "Claude" {
                Source::claude(path)
            } else {
                Source::codex(path)
            };
            let t = Transcript::open(source).unwrap();
            let view = t.content();
            let limits = Limits::default();
            if capture {
                let old = view.poll_both(&BothCursor::default(), limits).unwrap();
                assert!(!old.more);
                let bytes = serde_json::to_vec(&old.next).unwrap();
                let restored = serde_json::from_slice(&bytes).unwrap();
                assert!(
                    view.poll_both(&restored, limits)
                        .unwrap()
                        .content
                        .records
                        .is_empty()
                );
                fs::write(state, bytes).unwrap();
            } else {
                let old = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
                assert!(matches!(view.poll_both(&old, limits), Err(Error::Reset)));
                let new = view.poll_both(&BothCursor::default(), limits).unwrap();
                assert!(!new.content.records.is_empty());
                assert!(
                    view.poll_both(&new.next, limits)
                        .unwrap()
                        .content
                        .records
                        .is_empty()
                );
            }
            println!("{name} long={long} capture={capture} ok");
        }
    }
}
