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
    let mut expected = None;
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
        let payload = plan(&index);
        assert!(!payload.encoded().contains("imported"));
        assert_eq!(payload.selected().len(), 3);
        assert_eq!(
            payload.encoded(),
            expected.get_or_insert_with(|| payload.encoded().to_owned())
        );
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
    fn allow_inline(&self, _: Target) -> bool {
        true
    }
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
        let denied = t.plan(
            T,
            &Coverage::empty(T),
            channel,
            prompt,
            Budget::default(),
            &(),
        );
        if channel == Channel::Inline {
            assert!(matches!(denied, Err(PlanError::NeedsUserInput)));
            continue;
        }
        let denied = denied.expect("deny");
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

#[test]
fn crash_partial_ack_and_fences() {
    use Evidence::*;
    let mut index = HandoffIndex::new(S);
    index.apply(item(1, "a"), Mapping::Original);
    index.apply(item(2, "b"), Mapping::Original);
    let p = plan(&index);
    let mut r = Receipt::new(T);
    let initial = r.fence();
    let first = r.begin(initial, 3, &p).expect("reserve");
    assert_eq!(r.begin(initial, 3, &p), Err(Conflict::Stale));
    assert_eq!(
        r.advance(first, Partial(&[Key { id: 1, revision: 2 }])),
        Err(Conflict::Invalid)
    );
    let f = r
        .advance(first, Partial(&p.selected()[..1]))
        .expect("partial");
    assert_eq!(r.stage(), Stage::HistoryUnknown);
    assert_eq!(r.begin(f, 3, &p), Err(Conflict::Busy));
    r.advance(f, HistoryRefused)
        .expect("remaining proven absent");
    let remaining = index
        .plan(
            T,
            r.coverage(),
            Channel::Native,
            "now",
            Budget::default(),
            &Approved,
        )
        .expect("delta");
    assert_eq!(remaining.selected(), &p.selected()[1..]);
    r.begin(r.fence(), 3, &remaining).expect("explicit retry");
    r.advance(r.fence(), Lost).expect("missing");
    assert_eq!(r.stage(), Stage::HistoryUnknown);
    r.advance(r.fence(), Injected)
        .expect("positive reconciliation");
    r.advance(r.fence(), BeginTurn).expect("prepare turn");
    let saved = serde_json::to_string(&r).expect("store");
    assert!(!saved.contains("now"));
    let mut r: Receipt = serde_json::from_str(&saved).expect("crash recovery");
    r.advance(r.fence(), Lost).expect("turn unknown");
    assert_eq!(r.stage(), Stage::TurnUnknown);
    assert_eq!(r.begin(r.fence(), 3, &p), Err(Conflict::Busy));
    assert_eq!(r.advance(r.fence(), BeginTurn), Err(Conflict::Invalid));
    r.advance(r.fence(), Accepted).expect("confirmed consumed");
    r.advance(r.fence(), Finished(Outcome::Interrupted))
        .expect("end");
    assert_eq!(r.outcome(3), Some(Outcome::Interrupted));
    assert_eq!(r.begin(r.fence(), 3, &p), Err(Conflict::Duplicate));
    let mut new = Receipt::new(Target { generation: 2, ..T });
    assert_eq!(new.begin(new.fence(), 4, &p), Err(Conflict::Stale));
    let mut edit = item(1, "edited");
    let Item::V1 { slot, .. } = &mut edit;
    slot.key.revision = 2;
    index.apply(edit, Mapping::Original);
    let mut marker = item(5, "");
    let Item::V1 { body, .. } = &mut marker;
    *body = Body::Compaction;
    index.apply(marker, Mapping::Original);
    let d = index
        .plan(
            T,
            r.coverage(),
            Channel::Inline,
            "now",
            Budget::default(),
            &Approved,
        )
        .expect("edit");
    assert_eq!(d.selected(), &[Key { id: 1, revision: 2 }]);
    r.begin(r.fence(), 4, &d).expect("inline");
    r.advance(r.fence(), Lost).expect("lost inline");
    assert!(!r.coverage().contains(d.selected()[0]));
    r.advance(r.fence(), TurnRefused).expect("proven absent");
    assert!(!r.coverage().contains(d.selected()[0]));
    index.reset();
    assert!(matches!(
        index.plan(
            T,
            r.coverage(),
            Channel::Native,
            "",
            Budget::default(),
            &Approved
        ),
        Err(PlanError::Stale)
    ));
}

#[test]
fn hundred_round_trips_each() {
    use Evidence::*;
    for route in [&[0, 1, 0][..], &[0, 1, 2, 0][..]] {
        let mut index = HandoffIndex::new(S);
        let mut targets = (0..3)
            .map(|instance| Receipt::new(Target { instance, ..T }))
            .collect::<Vec<_>>();
        let mut seen = [const { std::collections::BTreeSet::new() }; 3];
        let mut executions = std::collections::BTreeSet::new();
        let mut n = 0;
        for _ in 0..100 {
            for &i in route {
                let r = &mut targets[i];
                let channel = if i == 0 {
                    Channel::Native
                } else {
                    Channel::Inline
                };
                let p = index
                    .plan(
                        r.fence().target,
                        r.coverage(),
                        channel,
                        "same",
                        Budget::default(),
                        &Approved,
                    )
                    .expect("plan");
                assert_eq!(p.selected().len(), n as usize - seen[i].len());
                for k in p.selected() {
                    assert!(seen[i].insert(k.id))
                }
                n += 1;
                r.begin(r.fence(), n, &p).expect("reserve");
                if r.stage() == Stage::HistoryPending {
                    r.advance(r.fence(), Injected).expect("history");
                    r.advance(r.fence(), BeginTurn).expect("start");
                }
                assert!(executions.insert(n));
                r.advance(r.fence(), Accepted).expect("accept");
                r.advance(r.fence(), Finished(Outcome::Completed))
                    .expect("end");
                assert_eq!(r.begin(r.fence(), n, &p), Err(Conflict::Duplicate));
                let native = item(n, "same");
                r.confirm_native(r.fence(), &[native.slot().key])
                    .expect("native");
                seen[i].insert(n);
                index.apply(native, Mapping::Original);
                let mut copy = item(n, "imported");
                let Item::V1 { origin, .. } = &mut copy;
                origin.source = 99;
                index.apply(copy, Mapping::Imported);
            }
        }
        assert_eq!(executions.len(), 100 * route.len());
    }
}

#[test]
fn negative_controls_and_estimator() {
    let mut t = HandoffIndex::new(S);
    t.apply(item(1, "small"), Mapping::Original);
    t.apply(item(2, &"大".repeat(8000)), Mapping::Original);
    assert_eq!(plan(&t).selected(), &[Key { id: 1, revision: 1 }]);
    struct Estimate;
    impl Policy for Estimate {
        fn allow_inline(&self, _: Target) -> bool {
            true
        }
        fn approve(&self, _: Target, _: &Item) -> bool {
            true
        }
        fn tokens(&self, s: &str) -> Option<usize> {
            Some(s.len().div_ceil(3))
        }
    }
    let p = t
        .plan(
            T,
            &Coverage::empty(T),
            Channel::Native,
            "raw",
            Budget::default(),
            &Estimate,
        )
        .expect("estimate");
    assert_eq!(p.selected().len(), 2);
    assert_eq!(p.tokens(), p.bytes().div_ceil(3));
    for budget in [
        Budget {
            extra_tokens: usize::MAX,
            ..Default::default()
        },
        Budget {
            bytes: 1,
            ..Default::default()
        },
    ] {
        assert!(matches!(
            t.plan(
                T,
                &Coverage::empty(T),
                Channel::Native,
                "raw",
                budget,
                &Estimate
            ),
            Err(PlanError::PromptTooLarge)
        ));
    }
    let mut r = Receipt::new(T);
    r.confirm_native(
        r.fence(),
        &[Key {
            id: 11,
            revision: 1,
        }],
    )
    .expect("confirm");
    assert_eq!(r.begin(r.fence(), 5, &p), Err(Conflict::Stale));
    let mut replacement = item(3, "replaced");
    let Item::V1 { origin, .. } = &mut replacement;
    origin.generation += 1;
    assert_eq!(t.apply(replacement, Mapping::Original), Change::Quarantined);
    assert!(matches!(
        t.plan(
            T,
            &Coverage::empty(T),
            Channel::Inline,
            "raw",
            Budget::default(),
            &Estimate
        ),
        Err(PlanError::Quarantined)
    ));
}

#[cfg(feature = "transcript-codex")]
#[test]
fn native_exclusions_survive_permissive_text_policy() {
    use agentamer::transcript::*;
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new().expect("file");
    writeln!(
        f,
        r#"{{"type":"response_item","payload":{{"type":"message","role":"user","content":"xyz"}}}}"#
    )
    .expect("write");
    let reader = Transcript::open(Source::codex(f.path())).expect("open");
    let mut record = reader
        .content()
        .latest(Limits::default())
        .expect("read")
        .records
        .pop()
        .expect("record");
    let mut t = HandoffIndex::new(S);
    record.origin = ContentOrigin::CodexNotification;
    assert_eq!(
        t.observe(item(1, "").slot(), 1, 1, &record, Mapping::Original),
        Change::Ignored
    );
    record.origin = ContentOrigin::Native;
    for role in [Role::Unknown, Role::Injected, Role::System, Role::Summary] {
        record.event.kind = Kind::Message(role);
        assert_eq!(
            t.observe(item(1, "").slot(), 1, 1, &record, Mapping::Original),
            Change::Ignored
        );
    }
    record.event.kind = Kind::Message(Role::Assistant);
    for block in [
        Block::ReasoningSummary("thinking".into()),
        Block::Query("unverified".into()),
        Block::Arguments("tool".into()),
        Block::Attachment {
            reference: "file".into(),
            media_type: None,
        },
        Block::Unsupported,
    ] {
        record.blocks = vec![Block::Text("visible".into()), block];
        assert_eq!(
            t.observe(item(1, "").slot(), 1, 1, &record, Mapping::Original),
            Change::Ignored
        );
    }
    assert!(plan(&t).selected().is_empty());
    assert!(plan(&t).omitted().is_empty());
    t.apply(item(2, "approved"), Mapping::Original);
    let reference = Omission {
        target: T,
        key: Key { id: 2, revision: 1 },
    };
    assert!(t.resolve(reference, T, &Approved).is_some());
    record.event.position = 77;
    assert_eq!(
        t.observe(item(3, "").slot(), 1, 2, &record, Mapping::Original),
        Change::Quarantined
    );
    assert!(t.resolve(reference, T, &Approved).is_none());
    assert!(matches!(
        t.plan(
            T,
            &Coverage::empty(T),
            Channel::Native,
            "",
            Budget::default(),
            &Approved
        ),
        Err(PlanError::Quarantined)
    ));
}

#[test]
fn stale_ack_and_foreign_target_do_not_advance() {
    let mut index = HandoffIndex::new(S);
    index.apply(item(1, "history"), Mapping::Original);
    let mut r = Receipt::new(T);
    let p = plan(&index);
    let pending = r.begin(r.fence(), 1, &p).expect("begin");
    let mut wrong = pending;
    wrong.target.instance += 1;
    assert_eq!(r.advance(wrong, Evidence::Injected), Err(Conflict::Stale));
    assert_eq!(
        r.advance(pending, Evidence::Accepted),
        Err(Conflict::Invalid)
    );
    assert_eq!(r.fence(), pending);
    let unknown = r.advance(pending, Evidence::Lost).expect("lost");
    assert_eq!(r.advance(pending, Evidence::Injected), Err(Conflict::Stale));
    assert_eq!(r.begin(unknown, 2, &p), Err(Conflict::Busy));
    assert!(!r.coverage().contains(p.selected()[0]));
    r.advance(unknown, Evidence::HistoryRefused).expect("proof");
    assert_eq!(r.begin(r.fence(), 2, &p), Err(Conflict::Stale));
    let retry = index
        .plan(
            T,
            r.coverage(),
            Channel::Inline,
            "x",
            Budget::default(),
            &Approved,
        )
        .expect("new attempt");
    let sent = r.begin(r.fence(), 1, &retry).expect("begin");
    let running = r.advance(sent, Evidence::Accepted).expect("ack");
    assert!(r.coverage().contains(p.selected()[0]));
    assert_eq!(
        r.advance(running, Evidence::TurnRefused),
        Err(Conflict::Invalid)
    );
    let stored = serde_json::to_vec(&r).expect("save");
    let mut recovered: Receipt = serde_json::from_slice(&stored).expect("recover");
    assert_eq!(recovered.begin(running, 1, &retry), Err(Conflict::Busy));
    recovered
        .advance(running, Evidence::Finished(Outcome::Failed))
        .expect("failed");
    assert_eq!(
        recovered.begin(recovered.fence(), 1, &retry),
        Err(Conflict::Duplicate)
    );
}

#[test]
fn partial_gap_preserves_positive_evidence_and_blocks_backfill() {
    let mut t = HandoffIndex::new(S);
    for i in 1..=3 {
        let mut v = item(i, "history");
        let Item::V1 { slot, .. } = &mut v;
        slot.order = 4 - i; // ID sorting must not substitute for wire order.
        t.apply(v, Mapping::Original);
    }
    let p = plan(&t);
    let mut r = Receipt::new(T);
    let f = r.begin(r.fence(), 7, &p).expect("reserve");
    let mut r: Receipt =
        serde_json::from_slice(&serde_json::to_vec(&r).expect("save")).expect("restore");
    let f = r
        .advance(f, Evidence::Partial(&p.selected()[..1]))
        .expect("prefix");
    assert_eq!(r.stage(), Stage::HistoryUnknown);
    let f = r
        .advance(f, Evidence::Partial(&p.selected()[2..]))
        .expect("gap");
    assert_eq!(r.stage(), Stage::HistoryGap);
    assert!(r.coverage().contains(p.selected()[2]));
    assert!(!r.coverage().contains(p.selected()[1]));
    assert_eq!(
        r.advance(f, Evidence::HistoryRefused),
        Err(Conflict::Invalid)
    );
    assert_eq!(r.advance(f, Evidence::BeginTurn), Err(Conflict::Invalid));
    assert_eq!(r.begin(f, 8, &p), Err(Conflict::Busy));
}

#[test]
fn lazy_selection_matches_eager_and_rechecks_revisions() {
    let mut t = HandoffIndex::new(S);
    let mut r = Receipt::new(T);
    for i in 1..=500 {
        let mut v = item(i, if i % 5 == 0 { "SECRET" } else { "可见" });
        let Item::V1 { slot, .. } = &mut v;
        if i == 11 {
            slot.completion = Completion::Interrupted
        }
        if i % 7 == 0 {
            r.confirm_native(r.fence(), &[slot.key]).expect("native");
        }
        t.apply(v, Mapping::Original);
    }
    for c in [Channel::Inline, Channel::Native] {
        let eager = t
            .plan(T, r.coverage(), c, "next", Budget::default(), &Approved)
            .expect("eager");
        let (payload, lazy) = t
            .select(T, r.coverage(), c, "next", Budget::default(), &Approved)
            .expect("lazy");
        assert_eq!(payload.encoded(), eager.encoded());
        assert!(payload.selected().contains(&Key {
            id: 11,
            revision: 1
        }));
        let omitted = lazy.collect::<Vec<_>>();
        assert_eq!(omitted, eager.omitted());
        let expected: Vec<_> = (1..=500).filter(|i| i % 5 != 0 && i % 7 != 0).collect();
        assert_eq!(expected.len(), 343);
        assert!(omitted.iter().all(|o| o.target == T && o.key.revision == 1));
        assert!(omitted.windows(2).all(|w| w[0].key.id < w[1].key.id));
        assert!(payload.selected().windows(2).all(|w| w[0].id < w[1].id));
        let mut all: Vec<_> = payload
            .selected()
            .iter()
            .map(|k| k.id)
            .chain(omitted.iter().map(|o| o.key.id))
            .collect();
        all.sort_unstable();
        assert_eq!(all, expected);
        let mut copy: Receipt =
            serde_json::from_slice(&serde_json::to_vec(&r).expect("save")).expect("restore");
        let (ready, mut iter) = t
            .select(T, copy.coverage(), c, "next", Budget::default(), &Approved)
            .expect("selection");
        assert_eq!(iter.next(), omitted.first().copied());
        drop(iter);
        let f = copy.begin(copy.fence(), 8, &ready).expect("reserve");
        if c == Channel::Native {
            copy.advance(f, Evidence::Injected).expect("injected");
        } else {
            copy.advance(f, Evidence::Accepted).expect("accepted");
        }
        assert!(omitted.iter().all(|o| !copy.coverage().contains(o.key)));
        assert!(
            payload
                .selected()
                .iter()
                .all(|k| copy.coverage().contains(*k))
        );
        assert!(
            eager
                .omitted()
                .iter()
                .all(|o| o.key.id % 5 != 0 && o.key.id % 7 != 0)
        );
    }
    let reference = t
        .plan(
            T,
            r.coverage(),
            Channel::Native,
            "",
            Budget::default(),
            &Approved,
        )
        .expect("plan")
        .omitted()[0];
    let mut v = item(reference.key.id, "");
    let Item::V1 { slot, body, .. } = &mut v;
    slot.key.revision += 1;
    *body = Body::Local(serde_json::Value::Null);
    assert_eq!(t.apply(v, Mapping::Original), Change::Revised);
    assert!(t.resolve(reference, T, &Approved).is_none());
    let mut edit = item(11, "corrected");
    let Item::V1 { slot, .. } = &mut edit;
    slot.key.revision += 1;
    t.apply(edit, Mapping::Original);
    let (payload, _) = t
        .select(
            T,
            r.coverage(),
            Channel::Native,
            "next",
            Budget::default(),
            &Approved,
        )
        .expect("selection");
    assert!(!payload.selected().iter().any(|k| k.id == 11));
}

#[test]
fn host_cas_and_snapshot_boundaries() {
    let mut t = HandoffIndex::new(S);
    t.apply(item(1, "inherited"), Mapping::Original);
    let mut marker = item(2, "");
    let Item::V1 { body, .. } = &mut marker;
    *body = Body::Compaction;
    t.apply(marker, Mapping::Original);
    let mut sibling = item(3, "foreign");
    let Item::V1 { slot, .. } = &mut sibling;
    slot.scope.branch += 1;
    assert_eq!(t.apply(sibling, Mapping::Original), Change::Ignored);
    let mut store = Receipt::new(T);
    let before = plan(&t);
    assert_eq!(before.selected().len(), 1);
    assert!(!before.encoded().contains("foreign"));
    let bytes = serde_json::to_vec(&store).expect("persist");
    let mut won = 0;
    for operation in [1, 2] {
        let mut attempt: Receipt = serde_json::from_slice(&bytes).expect("load");
        let expected = attempt.fence();
        attempt
            .begin(expected, operation, &before)
            .expect("local transition");
        if store.fence() == expected {
            store = attempt;
            won += 1;
        }
    }
    assert_eq!(won, 1);
    let old = serde_json::to_string(&store)
        .expect("encode")
        .replace("pending_in_wire_order", "pending");
    assert!(serde_json::from_str::<Receipt>(&old).is_err());
    store
        .advance(store.fence(), Evidence::Injected)
        .expect("injected");
    // Native retention is uncertain after compaction. The host fences off
    // the old target and refuses to send its already prepared user turn.
    let current = Target {
        generation: T.generation + 1,
        ..T
    };
    assert_ne!(store.fence().target, current);
    let fresh = Receipt::new(current);
    assert!(!fresh.coverage().contains(before.selected()[0]));
    assert!(matches!(
        t.plan(
            current,
            store.coverage(),
            Channel::Native,
            "",
            Budget::default(),
            &Approved
        ),
        Err(PlanError::Stale)
    ));
    let mut redaction = item(1, "");
    let Item::V1 { body, slot, .. } = &mut redaction;
    slot.key.revision += 1;
    *body = Body::Local(serde_json::Value::Null);
    t.apply(redaction, Mapping::Original);
    let now = plan(&t);
    assert_ne!(before.selected(), now.selected());
    assert!(now.selected().is_empty());
    t.reset();
    assert_ne!(before.target().scope, t.scope());
}

#[test]
fn host_must_revalidate_frozen_selection_even_without_a_receipt_change() {
    let mut index = HandoffIndex::new(S);
    index.apply(item(1, "allowed before revocation"), Mapping::Original);
    let frozen = plan(&index);
    let mut receipt = Receipt::new(T);
    let expected = receipt.fence();
    // Host-side illustrative dispatch guard. In production the source
    // and policy snapshot check must share the host's dispatch lease.
    let allowed = |fresh: &Selection| {
        fresh.target() == frozen.target()
            && fresh.selected() == frozen.selected()
            && fresh.encoded() == frozen.encoded()
    };
    let current = |t: &HandoffIndex| {
        t.plan(
            T,
            receipt.coverage(),
            Channel::Native,
            "now",
            Budget::default(),
            &(),
        )
    };
    assert!(allowed(&plan(&index)));
    assert!(!allowed(&current(&index).expect("denied")));
    assert_eq!(receipt.fence(), expected);
    let mut corrected = item(1, "edited");
    let Item::V1 { slot, .. } = &mut corrected;
    slot.key.revision += 1;
    index.apply(corrected, Mapping::Original);
    assert!(!allowed(&plan(&index)));
    index.apply(item(2, "unknown"), Mapping::Unknown);
    assert!(matches!(current(&index), Err(PlanError::Quarantined)));
    index.reset();
    assert!(matches!(current(&index), Err(PlanError::Stale)));
    // The receipt by itself has no visibility into a host revocation.
    assert!(receipt.begin(expected, 1, &frozen).is_ok());
}

#[test]
fn approval_alone_cannot_enable_inline_or_restore_draft_receipts() {
    struct Display;
    impl Policy for Display {
        fn approve(&self, _: Target, _: &Item) -> bool {
            true
        }
    }
    let mut t = HandoffIndex::new(S);
    t.apply(item(1, "approved"), Mapping::Original);
    let r = Receipt::new(T);
    assert!(matches!(
        t.plan(
            T,
            r.coverage(),
            Channel::Inline,
            "next",
            Budget::default(),
            &Display
        ),
        Err(PlanError::NeedsUserInput)
    ));
    let mut value = serde_json::to_value(&r).unwrap();
    value.as_object_mut().unwrap().remove("schema");
    assert!(serde_json::from_value::<Receipt>(value).is_err());
}

#[test]
fn retry_requires_refusal_and_a_fresh_attempt_fence() {
    let mut t = HandoffIndex::new(S);
    t.apply(item(1, "approved"), Mapping::Original);
    let mut r = Receipt::new(T);
    let first = r.begin(r.fence(), 7, &plan(&t)).unwrap();
    r.advance(first, Evidence::Lost).unwrap();
    assert_eq!(r.begin(r.fence(), 7, &plan(&t)), Err(Conflict::Busy));
    r.advance(r.fence(), Evidence::HistoryRefused).unwrap();
    assert_eq!(r.begin(r.fence(), 7, &plan(&t)), Err(Conflict::Stale));
    let fresh = t
        .plan(
            T,
            r.coverage(),
            Channel::Native,
            "now",
            Budget::default(),
            &Approved,
        )
        .unwrap();
    r.begin(r.fence(), 7, &fresh).unwrap();
    assert_eq!(r.advance(first, Evidence::Injected), Err(Conflict::Stale));
    assert_eq!(r.stage(), Stage::HistoryPending);
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_rows_classify_once_before_selection_or_omission() {
    use agentamer::transcript::{ContentCursor, Kind, Limits, Source, Transcript};
    use serde_json::json;
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new().expect("file");
    let text = |s: &str| json!({"type":"text","text":s});
    for content in [
        json!([text("safe<system-reminder>"),text("INTERNAL</system-reminder>"),{"type":"image","source":{"path":"PRIVATE"}}]),
        json!([
            text("safe<system-reminder>"),
            text("INTERNAL</system-reminder>tail")
        ]),
        json!("hello"),
        json!([text("HIDDEN-SIBLING"),{"type":"thinking","thinking":"INTERNAL"}]),
        json!([text("echo"), text("copy")]),
        json!([
            text("safe<system-reminder>a<system-rem"),
            text("inder>b</system-reminder>PRIVATE</system-reminder>tail")
        ]),
        json!([text("PRIVATE</system-reminder>")]),
        json!([text("PRIVATE<system-reminder>")]),
    ] {
        writeln!(file,"{}",json!({"type":"user","sessionId":"fixture","cwd":"/PRIVATE","message":{"role":"user","content":content}})).expect("write");
    }
    for subtype in ["compact_boundary", "microcompact_boundary"] {
        writeln!(
            file,
            "{}",
            json!({"type":"system","subtype":subtype,"sessionId":"fixture","content":"PRIVATE"})
        )
        .expect("write");
    }
    let t = Transcript::open(Source::claude(file.path()).expect_session("fixture".to_owned()))
        .expect("open");
    for records in [1, 50] {
        let mut view = HandoffIndex::new(S);
        let mut cursor = ContentCursor::default();
        let mut id = 0;
        let mut paused = false;
        loop {
            let mut page = t
                .content()
                .poll(
                    &cursor,
                    Limits {
                        records,
                        ..Default::default()
                    },
                )
                .expect("read");
            for group in page
                .records
                .chunk_by_mut(|a, b| a.event.position == b.event.position)
            {
                id += 1;
                let slot = item(id, "").slot();
                if id == 2 {
                    group.reverse();
                    assert_eq!(
                        HandoffIndex::new(S).observe_row(slot, 1, 1, group, Mapping::Original),
                        Change::Quarantined
                    );
                    group.reverse();
                }
                if id == 1 {
                    assert_eq!(group.len(), 3);
                    for r in group.iter() {
                        let mut isolated = HandoffIndex::new(S);
                        assert_eq!(
                            isolated.observe(slot, 1, 1, r, Mapping::Original),
                            Change::Quarantined
                        );
                        assert!(isolated.slot_count().is_none());
                    }
                }
                if matches!(group[0].event.kind, Kind::Compaction(_)) {
                    paused = true;
                }
                let mapping = if id == 5 {
                    Mapping::Imported
                } else {
                    Mapping::Original
                };
                let result = view.observe_row(slot, 1, 1, group, mapping);
                assert_eq!(
                    result,
                    if matches!(id, 1 | 4..=8) {
                        Change::Ignored
                    } else {
                        Change::Inserted
                    }
                );
            }
            cursor = page.next;
            if !page.more {
                break;
            }
        }
        assert_eq!(id, 10);
        assert!(paused);
        assert_eq!(view.slot_count(), Some(4));
        // Only a fresh target after the boundary. No retention assumed.
        let target = Target { generation: 2, ..T };
        for channel in [Channel::Inline, Channel::Native] {
            let coverage = Coverage::empty(target);
            let plan = view
                .plan(
                    target,
                    &coverage,
                    channel,
                    "now",
                    Budget::default(),
                    &Approved,
                )
                .expect("plan");
            assert_eq!(
                plan.selected().iter().map(|k| k.id).collect::<Vec<_>>(),
                [2, 3]
            );
            assert!(plan.encoded().contains("safetail") && plan.encoded().contains("hello"));
            for private in ["INTERNAL", "PRIVATE", "HIDDEN-SIBLING", "echo", "reminder"] {
                assert!(!plan.encoded().contains(private));
            }
            let small = view
                .plan(
                    target,
                    &coverage,
                    channel,
                    "now",
                    Budget {
                        bytes: 40,
                        ..Budget::default()
                    },
                    &Approved,
                )
                .expect("small");
            assert_eq!(
                small.omitted().iter().map(|o| o.key.id).collect::<Vec<_>>(),
                [2, 3]
            );
            assert_eq!(
                view.resolve(small.omitted()[0], target, &Approved),
                Some("safetail")
            );
        }
    }
}
