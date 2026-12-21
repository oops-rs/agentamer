// Copy into tests/ only in a scratch extraction. Uses transferred synthetic files.
use agentamer::transcript::*;
use std::fs;
#[test]
fn persisted_anchors() {
    let root = std::path::PathBuf::from(std::env::var_os("H6_CASES").unwrap());
    for name in ["Claude", "Codex"] {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path();
        for long in [false, true] {
            let read = |n| {
                let p = if long {
                    root.join(format!("long/{name}-{n:02}.jsonl"))
                } else {
                    root.join(format!(
                        "baseline/{}-lifecycle/step-{n:02}.jsonl",
                        name.to_lowercase()
                    ))
                };
                fs::read(p).unwrap()
            };
            for full in [false, true] {
                let src = if name == "Claude" {
                    Source::claude(path)
                } else {
                    Source::codex(path)
                };
                let src = if full { src.verify_jsonl_prefix() } else { src };
                let limits = Limits::default();
                fs::write(path, read(9)).unwrap();
                let old = Transcript::open(src.clone())
                    .unwrap()
                    .content()
                    .poll_both(&BothCursor::default(), limits)
                    .unwrap();
                assert!(!old.more);
                let bytes = serde_json::to_vec(&old.next).unwrap();
                drop(old);
                fs::write(path, read(10)).unwrap();
                let t = Transcript::open(src).unwrap();
                let v = t.content();
                let resumed = v.poll_both(&serde_json::from_slice(&bytes).unwrap(), limits);
                if !long || full {
                    assert!(matches!(resumed, Err(Error::Reset)));
                } else {
                    assert!(resumed.is_ok());
                }
                let page = v.poll_both(&BothCursor::default(), limits).unwrap();
                assert!(!page.more);
                let texts = page
                    .content
                    .records
                    .iter()
                    .flat_map(|r| &r.blocks)
                    .filter_map(|b| match b {
                        Block::Text(s) => Some(s.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert!(texts.contains(&"first reply"));
                assert!(!texts.contains(&"FIRST REPLY"));
            }
        }
    }
}
