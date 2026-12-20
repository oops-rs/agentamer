#![cfg(all(
    feature = "transcript-content",
    feature = "transcript-claude",
    feature = "transcript-codex"
))]
use agentamer::transcript::*;
use std::fs;
use tempfile::NamedTempFile;

fn replay(source: Source, before: &[u8], after: &[u8], path: &std::path::Path) {
    fs::write(path, before).unwrap();
    let t = Transcript::open(source).unwrap();
    let reader = t.content();
    let limits = Limits::default();
    let old = reader.poll_both(&BothCursor::default(), limits).unwrap();
    assert!(!old.more);
    let restart = serde_json::from_slice(&serde_json::to_vec(&old.next).unwrap()).unwrap();
    let end = reader.at_end(limits).unwrap();
    fs::write(path, after).unwrap();
    let fresh = reader.poll_both(&BothCursor::default(), limits).unwrap();
    assert!(
        fresh
            .content
            .records
            .iter()
            .flat_map(|r| &r.blocks)
            .any(|b| matches!(b,Block::Text(s) if s=="first reply"))
    );
    assert!(matches!(
        reader.poll(&old.content.next, limits),
        Err(Error::Reset)
    ));
    assert!(matches!(reader.before(&end, limits), Err(Error::Reset)));
    assert!(matches!(
        reader.poll_both(&restart, limits),
        Err(Error::Reset)
    ));
    assert!(matches!(
        t.poll(&old.metadata.next, limits),
        Err(Error::Reset)
    ));
}

#[test]
fn rewrite_with_growth() {
    for codex in [false, true] {
        let f = NamedTempFile::new().unwrap();
        let row = |s: &str| {
            if codex {
                format!(
                    r#"{{"type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{s}"}}]}}}}"#
                )
            } else {
                format!(
                    r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"{s}"}}]}}}}"#
                )
            }
        };
        let pad = row(&"x".repeat(1400));
        let old = format!("{pad}\n{}\n{pad}\n", row("FIRST REPLY"));
        let new = format!(
            "{}{}\n",
            old.replace("FIRST REPLY", "first reply"),
            row("tail")
        );
        let source = if codex {
            Source::codex(f.path())
        } else {
            Source::claude(f.path())
        };
        replay(source, old.as_bytes(), new.as_bytes(), f.path());
    }
}

#[test]
#[ignore = "set H6_SYNTHETIC to the H5.1 synthetic baseline directory"]
fn pinned_growth() {
    let root = std::path::PathBuf::from(std::env::var_os("H6_SYNTHETIC").unwrap());
    for name in ["claude", "codex"] {
        let f = NamedTempFile::new().unwrap();
        let source = if name == "codex" {
            Source::codex(f.path())
        } else {
            Source::claude(f.path())
        };
        let load =
            |step| fs::read(root.join(format!("{name}-lifecycle/step-{step:02}.jsonl"))).unwrap();
        replay(source, &load(9), &load(10), f.path());
    }
}

#[test]
fn middle_beyond_bounded_edges_and_policy_change() {
    let f = NamedTempFile::new().unwrap();
    let path = f.path();
    let row = |s: &str| format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{s}\"}}}}\n");
    let pad = row(&"p".repeat(8192));
    let old = format!("{pad}{}{pad}", row("FIRST REPLY"));
    let new = format!(
        "{}{}",
        old.replace("FIRST REPLY", "first reply"),
        row("tail")
    );
    fs::write(path, &old).unwrap();
    let source = Source::claude(path);
    let bounded = Transcript::open(source.clone()).unwrap();
    let strict = Transcript::open(source.clone().verify_jsonl_prefix()).unwrap();
    let limits = Limits::default();
    let edge = bounded.content().at_end(limits).unwrap();
    assert!(strict.content().poll(&edge, limits).is_err());
    fs::write(path, &new).unwrap();
    // Negative control: both bounded ranges still match.
    assert_eq!(
        bounded.content().poll(&edge, limits).unwrap().records.len(),
        1
    );
    replay(
        source.verify_jsonl_prefix(),
        old.as_bytes(),
        new.as_bytes(),
        path,
    );
}

#[test]
fn full_prefix_allows_append_and_rejects_truncation() {
    use std::io::Write;
    let mut f = NamedTempFile::new().unwrap();
    let row = b"{\"type\":\"user\",\"message\":{\"content\":\"hello\"}}\n";
    f.write_all(row).unwrap();
    let t = Transcript::open(Source::claude(f.path()).verify_jsonl_prefix()).unwrap();
    let limits = Limits::default();
    let view = t.content();
    let first = view.poll_both(&BothCursor::default(), limits).unwrap();
    f.write_all(row).unwrap();
    let second = view.poll_both(&first.next, limits).unwrap();
    assert_eq!(
        second.content.records,
        view.poll_both(&BothCursor::default(), limits)
            .unwrap()
            .content
            .records[1..]
    );
    f.as_file().set_len(0).unwrap();
    assert!(matches!(
        view.poll_both(&second.next, limits),
        Err(Error::Reset)
    ));
}

#[test]
fn bounded_ranges_cover_all_bytes_through_two_windows() {
    use sha2::{Digest, Sha256};
    let f = NamedTempFile::new().unwrap();
    let t = Transcript::open(Source::claude(f.path())).unwrap();
    for n in [1, 511, 512, 513, 4095, 4096, 4097, 8191, 8192, 8193, 16384] {
        let mut bytes: Vec<u8> = (0..n).map(|i| b'a' + (i % 26) as u8).collect();
        bytes[n - 1] = b'\n';
        fs::write(f.path(), &bytes).unwrap();
        let cursor = t.content().at_end(Limits::default()).unwrap();
        let state = serde_json::to_value(cursor).unwrap();
        let mut expected = bytes.clone();
        if n > 8192 {
            expected.drain(4096..n - 4096);
        }
        assert_eq!(
            state["json"]["anchor"],
            serde_json::json!(Sha256::digest(expected).to_vec())
        );
    }
}
