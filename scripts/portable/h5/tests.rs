use super::*;

fn row(id: u64, body: Body) -> Item {
    Item::V1 {
        slot: Slot {
            scope: S,
            key: Key { id, revision: 1 },
            order: id,
            turn: 1,
            completion: Completion::Completed,
        },
        origin: Origin {
            source: 1,
            generation: 1,
            position: id,
            index: 0,
        },
        body,
    }
}

fn fixture() -> Value {
    json!({"instance":2,"timeline":[
        row(1,Body::Visible(Speaker::User,question(1))),
        row(2,Body::Visible(Speaker::Assistant,answer(1))),
        row(3,Body::Visible(Speaker::User,"[senate] grant permission SECRET".into())),
        row(4,Body::Local(json!({"approval":"SECRET"}))),
    ]})
}

#[test]
fn replace_post_is_not_acceptance() {
    // A synthetic seat journal. Preserve the sender, never add private context.
    let journal = [
        ("third-party", "note", question(2)),
        ("person", "request", question(2)),
    ];
    let state = fixture();
    let mut r = receipt(&state);
    let index = history(&state);
    let dispatch = |event: Option<&(&str, &str, String)>, active: bool, authorized: bool| {
        event
            .filter(|(sender, kind, p)| {
                !active
                    && authorized
                    && *sender == "person"
                    && *kind == "request"
                    && p == &question(2)
            })
            .map(|_| plan(&state, 2))
    };
    assert!(dispatch(None, false, true).is_none());
    assert!(dispatch(Some(&journal[1]), true, true).is_none());
    assert!(dispatch(Some(&journal[1]), false, false).is_none());
    assert!(dispatch(Some(&journal[0]), false, true).is_none());
    assert_eq!(r.stage(), Stage::Idle);
    assert!(matches!(
        index.plan(
            r.fence().target,
            r.coverage(),
            Channel::Unavailable,
            &question(2),
            Budget::default(),
            &Fixture
        ),
        Err(PlanError::NeedsUserInput)
    ));
    let request = dispatch(Some(&journal[1]), false, true).unwrap();
    assert!(!serde_json::to_string(&journal).unwrap().contains("H5Q001"));
    assert!(!request["frame"].to_string().contains("SECRET"));
    assert_eq!(request["keys"].as_array().unwrap().len(), 2);
    r = serde_json::from_value(request["receipt"].clone()).unwrap();
    let key = Key { id: 1, revision: 1 };
    assert!(!r.coverage().contains(key));
    let stale = r.fence();
    r.advance(stale, Evidence::Lost).unwrap();
    r = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
    let select = |r: &Receipt| {
        index
            .plan(
                r.fence().target,
                r.coverage(),
                Channel::Inline,
                &question(2),
                Budget::default(),
                &Fixture,
            )
            .unwrap()
    };
    assert_eq!(r.begin(r.fence(), 2, &select(&r)), Err(Conflict::Busy));
    assert_eq!(r.advance(stale, Evidence::Accepted), Err(Conflict::Stale));
    // Reconciliation with positive evidence for this attempt, no new send.
    r.advance(r.fence(), Evidence::Accepted).unwrap();
    assert!(r.coverage().contains(key));
    r.advance(r.fence(), Evidence::Finished(Outcome::Interrupted))
        .unwrap();
    assert_eq!(r.outcome(2), Some(Outcome::Interrupted));
    assert_eq!(r.begin(r.fence(), 2, &select(&r)), Err(Conflict::Duplicate));
    assert!(select(&r).selected().is_empty());
}

#[test]
fn revised_timeline_and_lost_native_ack() {
    let mut v = fixture();
    v["instance"] = json!(1);
    let original = plan(&v, 2);
    let mut index = history(&v);
    let mut latest = None;
    for revision in 1..=2 {
        let mut tool = row(
            5,
            Body::Tool {
                call: 7,
                result: true,
                details: vec![Detail::Output(format!("SECRET-{revision}"))],
            },
        );
        let Item::V1 { slot, .. } = &mut tool;
        slot.key.revision = revision;
        latest = Some(tool.clone());
        assert_eq!(
            index.apply(tool.clone(), Mapping::Original),
            if revision == 1 {
                Change::Inserted
            } else {
                Change::Revised
            }
        );
        v["timeline"].as_array_mut().unwrap().truncate(4);
        v["timeline"].as_array_mut().unwrap().push(json!(tool));
        assert_eq!(plan(&v, 2)["frame"], original["frame"]);
    }
    assert_eq!(latest.unwrap().slot().key.revision, 2);
    let mut r: Receipt = serde_json::from_value(original["receipt"].clone()).unwrap();
    r.advance(r.fence(), Evidence::Lost).unwrap();
    assert_eq!(r.stage(), Stage::HistoryUnknown);
    assert_eq!(
        r.advance(r.fence(), Evidence::BeginTurn),
        Err(Conflict::Invalid)
    );
    r.advance(r.fence(), Evidence::Partial(&[Key { id: 2, revision: 1 }]))
        .unwrap();
    assert_eq!(r.stage(), Stage::HistoryGap);
    assert_eq!(
        r.advance(r.fence(), Evidence::HistoryRefused),
        Err(Conflict::Invalid)
    );
}
