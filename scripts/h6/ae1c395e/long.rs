// Test-only addition to timeline/comparison/parity.rs in a scratch export.
#[test]
fn h6_middle() {
    use std::collections::HashMap;
    let full = env!("H6_MODE") == "full";
    let dir = PathBuf::from(std::env::var_os("H6_OUTPUT").unwrap());
    for (runtime, ops) in [
        (Runtime::Claude, claude_lifecycle()),
        (Runtime::Codex, codex_lifecycle()),
    ] {
        let f = Fixture::new(runtime);
        for op in &ops[..10] {
            apply(&f, op);
        }
        // Whitespace preserves all slots, including the reply at seq 5.
        let mut old = vec![b' '; 1 << 20];
        old.extend(std::fs::read(&f.path).unwrap());
        assert_eq!(old.pop(), Some(b'\n'));
        old.extend(std::iter::repeat_n(b' ', 1 << 20));
        old.push(b'\n');
        std::fs::write(&f.path, &old).unwrap();
        std::fs::write(dir.join(format!("{runtime:?}-09.jsonl")), &old).unwrap();
        let mut live = Live::open(&f, true);
        let mut seen: BTreeMap<_, _> = live
            .poll(&f)
            .unwrap()
            .into_iter()
            .map(|item| (item.seq, item))
            .collect();
        let mut index = Index::open(f.home.path()).unwrap();
        let drain = |idx: &mut Index, fixture: &Fixture| {
            for _ in 0..8 {
                if !idx.refresh_one(&fixture.session).unwrap().1 {
                    return;
                }
            }
            panic!("refresh did not finish");
        };
        drain(&mut index, &f);
        let reply = |idx: &Index| {
            documents(idx, "documents")
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d[0] == 5)
                .map(|d| d[3].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(reply(&index), ["FIRST REPLY"]);
        drop(index);
        apply(&f, &ops[10]);
        let new = std::fs::read(&f.path).unwrap();
        assert!(new.len() > old.len());
        assert_eq!(&old[..4096], &new[..4096]);
        assert_eq!(&old[old.len() - 4096..], &new[old.len() - 4096..old.len()]);
        std::fs::write(dir.join(format!("{runtime:?}-10.jsonl")), &new).unwrap();
        let fresh = state(&f, true);
        let other = Fixture::new(runtime);
        std::fs::write(&other.path, &new).unwrap();
        let mut clean = Index::open(other.home.path()).unwrap();
        drain(&mut clean, &other);
        assert_eq!(reply(&clean), ["first reply"]);
        let mut index = Index::open(f.home.path()).unwrap();
        let watch = live.poll(&f);
        let (changed, more) = index.refresh_one(&f.session).unwrap();
        println!(
            "{runtime:?} full={full} bytes={}→{} watch={:?} changed={changed} more={more} search={:?}",
            old.len(),
            new.len(),
            watch.as_ref().err(),
            reply(&index)
        );
        assert!(!more);
        if full {
            assert_eq!(watch.unwrap_err(), "error");
            assert!(
                documents(&index, "documents")
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        } else {
            for item in watch.unwrap() {
                seen.insert(item.seq, item);
            }
            assert_ne!(seen.into_values().collect::<Vec<_>>(), fresh);
            assert_eq!(reply(&index), ["FIRST REPLY"]);
            // Simulate an external generation change on an untrusted mutable file.
            index
                .remove(std::slice::from_ref(&f.session.session_id))
                .unwrap();
        }
        drop(index);
        let mut index = Index::open(f.home.path()).unwrap();
        drain(&mut index, &f);
        assert_eq!(
            documents(&index, "documents"),
            documents(&clean, "documents")
        );
        assert_eq!(
            documents(&index, "stat_points"),
            documents(&clean, "stat_points")
        );
        assert_eq!(reply(&index), ["first reply"]);
        let allowed = HashMap::from([(f.session.session_id.as_str(), true)]);
        let denied = HashMap::new();
        for grants in [&allowed, &denied, &allowed] {
            let permit = grants.contains_key(f.session.session_id.as_str());
            assert_eq!(
                index
                    .search("first reply", None, None, 10, grants)
                    .unwrap()
                    .hits
                    .len(),
                usize::from(permit)
            );
            // Model host enforcement before opening either projection.
            let snapshot =
                permit.then(|| (state(&f, true), Live::open(&f, true).poll(&f).unwrap()));
            if let Some((page, updates)) = snapshot {
                assert_eq!(page, fresh);
                assert_eq!(updates, fresh);
            } else {
                assert!(!permit);
            }
        }
    }
}
