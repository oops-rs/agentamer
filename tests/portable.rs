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

const T: Target = Target {
    scope: S,
    instance: 2,
    generation: 1,
};
struct Approved;
impl Policy for Approved {
    fn approve(&self, _: Target, item: &Item) -> bool {
        !matches!(item.body(),Body::Visible(_,s) if s.contains("SECRET"))
    }
}
fn plan(t: &HandoffIndex) -> Plan {
    t.plan(
        T,
        &Coverage::empty(T),
        Channel::Native,
        "now",
        Budget::default(),
        &Approved,
    )
    .expect("plan")
}

#[test]
fn authorized_local_tool_revisions_are_not_model_input() {
    let mut t = HandoffIndex::new(S);
    t.apply(item(1, "check files"), Mapping::Original);
    let before = plan(&t);
    // Synthetic UI-independent consumer folds by stable slot, separately
    // from the handoff projection. No storage or rendering is required.
    let mut local = std::collections::BTreeMap::new();
    for revision in [1, 2] {
        let mut result = item(2, "");
        let Item::V1 { slot, body, .. } = &mut result;
        slot.key.revision = revision;
        slot.turn = 1;
        *body = Body::Tool {
            call: 45,
            result: true,
            details: vec![
                Detail::Output(format!("local-output-{revision}")),
                Detail::Diff {
                    path: Some("local-file".into()),
                    before: None,
                    after: Some(format!("edit-{revision}")),
                    patch: None,
                },
            ],
        };
        let prior = local.insert(slot.key.id, result.clone());
        if let Some(old) = prior {
            assert_eq!(old.slot().key.revision, 1);
            assert!(old.body() != result.body());
        }
        assert_eq!(
            t.apply(result, Mapping::Original),
            if revision == 1 {
                Change::Inserted
            } else {
                Change::Revised
            }
        );
        let after = plan(&t);
        assert_eq!(after.encoded(), before.encoded());
        assert!(after.omitted().is_empty());
    }
    assert_eq!(local.len(), 1);
    assert_eq!(local[&2].slot().key.revision, 2);
}

#[test]
fn final_wire_budget_and_private_omissions() {
    let mut t = HandoffIndex::new(S);
    for (id, s) in [
        (1, "你好🇨🇳\n\"@/run"),
        (2, "SECRET"),
        (3, "ok"),
        (4, &"中".repeat(50000)[..]),
    ] {
        t.apply(item(id, s), Mapping::Original);
    }
    let prompt = " \n原样 👩‍💻\\\" \n";
    for channel in [Channel::Inline, Channel::Native] {
        let f = |budget| t.plan(T, &Coverage::empty(T), channel, prompt, budget, &Approved);
        let full = f(Budget::default()).expect("full");
        assert_eq!(full.selected().len(), 2);
        assert_eq!(full.omitted().len(), 1);
        let r = full.omitted()[0];
        assert_eq!(r.key.id, 4);
        assert!(t.resolve(r, T, &()).is_none());
        assert!(
            t.resolve(r, Target { generation: 2, ..T }, &Approved)
                .is_none()
        );
        assert_eq!(t.resolve(r, T, &Approved).expect("reauth").len(), 150000);
        for limit in 0..=full.bytes() + 20 {
            let budget = Budget {
                bytes: limit,
                tokens: limit,
                extra_bytes: 2,
                extra_tokens: 5,
            };
            let Ok(p) = f(budget) else { continue };
            assert_eq!(p.bytes(), p.encoded().len() + 2);
            assert_eq!(p.tokens(), p.encoded().len() + 5);
            assert!(p.bytes() <= limit && p.tokens() <= limit);
            assert!(!p.encoded().contains("SECRET") && !p.encoded().contains("/run"));
            let v: serde_json::Value = serde_json::from_str(p.encoded()).expect("wire");
            assert!(v["prompt"].as_str().expect("text").ends_with(prompt));
            if channel == Channel::Native {
                assert_eq!(v["prompt"], prompt)
            }
        }
        let denied = t
            .plan(
                T,
                &Coverage::empty(T),
                channel,
                prompt,
                Budget::default(),
                &(),
            )
            .expect("deny");
        assert!(denied.selected().is_empty() && denied.omitted().is_empty());
    }
    assert!(matches!(
        t.plan(
            T,
            &Coverage::empty(T),
            Channel::Unavailable,
            "now",
            Budget::default(),
            &Approved
        ),
        Err(PlanError::NeedsUserInput)
    ));
}
