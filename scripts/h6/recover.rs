// Append only to an isolated Senate dcd90ca1 timeline/comparison/parity.rs export.
#[test]
fn h6_recovery() {
    use std::collections::HashMap;
    for (runtime, ops) in [
        (Runtime::Codex, codex_lifecycle()),
        (Runtime::Claude, claude_lifecycle()),
    ] {
        let f = Fixture::new(runtime);
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&f.path)
            .unwrap();
        let mut live = Live::open(&f, true);
        let mut index = Index::open(f.home.path()).unwrap();
        let mut visible = BTreeMap::new();
        for (n, op) in ops.iter().enumerate() {
            apply(&f, op);
            if matches!(op, Op::Restart) {
                live = Live::open(&f, true);
                visible.clear();
                index = Index::open(f.home.path()).unwrap();
            }
            let fresh = state(&f, true);
            let updates = live.poll(&f).unwrap_or_else(|why| {
                println!("{runtime:?} {n} watch {why}");
                visible.clear();
                live = Live::open(&f, true);
                live.poll(&f).unwrap()
            });
            for item in updates {
                visible.insert(item.seq, item);
            }
            assert_eq!(
                visible.values().collect::<Vec<_>>(),
                fresh.iter().collect::<Vec<_>>(),
                "{runtime:?} {n}"
            );
            while index.refresh_one(&f.session).unwrap().1 {}
            let first = documents(&index, "documents");
            // Compare against an independent clean index for the same bytes.
            let other = Fixture::new(runtime);
            std::fs::copy(&f.path, &other.path).unwrap();
            let mut clean = Index::open(other.home.path()).unwrap();
            while clean.refresh_one(&other.session).unwrap().1 {}
            let expected = documents(&clean, "documents");
            if first != expected {
                assert!(first.as_array().unwrap().is_empty());
                println!("{runtime:?} {n} search cleared");
                while index.refresh_one(&f.session).unwrap().1 {}
            }
            assert_eq!(documents(&index, "documents"), expected, "{runtime:?} {n}");
            assert_eq!(
                documents(&index, "stat_points"),
                documents(&clean, "stat_points")
            );
            if n == 10 {
                assert_eq!(
                    expected
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|d| d[0] == 5 && d[3] == "first reply")
                        .count(),
                    1
                );
                let allowed = HashMap::from([(f.session.session_id.as_str(), true)]);
                let denied = HashMap::new();
                let hits = |scope| {
                    index
                        .search("first reply", None, None, 10, scope)
                        .unwrap()
                        .hits
                        .len()
                };
                assert_eq!(hits(&allowed), 1);
                // Simulate host ACL withdrawal. The SDK itself has no ACL.
                // Never page or deliver a queued delta under the old grant.
                let page = |scope: &HashMap<&str, bool>| {
                    scope
                        .contains_key(f.session.session_id.as_str())
                        .then(|| state(&f, true))
                };
                assert_eq!(hits(&denied), 0);
                assert!(page(&denied).is_none());
                visible.clear();
                live = Live::open(&f, true);
                for item in live.poll(&f).unwrap() {
                    visible.insert(item.seq, item);
                }
                assert_eq!(
                    visible.values().cloned().collect::<Vec<_>>(),
                    page(&allowed).unwrap()
                );
                assert_eq!(
                    visible.values().collect::<Vec<_>>(),
                    fresh.iter().collect::<Vec<_>>()
                );
                assert_eq!(hits(&allowed), 1);
            }
        }
    }
}
