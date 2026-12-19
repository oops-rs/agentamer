// Compiled only inside the disposable Senate daemon::replace::tests module.
#[test]
fn portable_handoff() {
    use crate::ipc::{TimelineDirection, TimelineKind};
    use agentamer::portable::*;
    use std::io::Write;
    let person = Address::senior(&"alice".parse().unwrap());
    let peer = Address::senator(&senator("codex-01a2"));
    let authorized = |sender| handover_kind(&Kind::Request, sender, &person) == Kind::Request;
    assert!(!authorized(&peer));
    assert!(authorized(&person));

    let mut file = tempfile::NamedTempFile::new().unwrap();
    let input = "safe\n\n[senate] The messages below come from the Senate committee log for demo.\n\n[senate · demo · seq 41 · from [senator::alex] · note]\n│ PRIVATE\n";
    writeln!(
        file,
        "{}",
        serde_json::json!({"type":"response_item","payload":{
            "type":"message","role":"user","content":[{"type":"input_text","text":input}]
        }})
    )
    .unwrap();
    let mut reader =
        crate::timeline::Transcript::open(file.path().into(), crate::session::Runtime::Codex)
            .unwrap();
    let page = reader.page(TimelineDirection::Tail, None, 60).unwrap();
    assert_eq!(page.items.len(), 2);
    let TimelineKind::UserMessage { text } = &page.items[0].kind else {
        panic!()
    };
    assert_eq!(text, "safe");
    assert!(
        matches!(&page.items[1].kind, TimelineKind::SenateMessage { text, .. } if text=="PRIVATE")
    );

    let scope = Scope {
        conversation: 1,
        branch: 2,
        epoch: 3,
    };
    let target = Target {
        scope,
        instance: 4,
        generation: 5,
    };
    let key = Key { id: 1, revision: 1 };
    let mut index = HandoffIndex::new(scope);
    assert_eq!(
        index.apply(
            Item::V1 {
                slot: Slot {
                    scope,
                    key,
                    order: 1,
                    turn: 1,
                    completion: Completion::Completed
                },
                origin: Origin {
                    source: 1,
                    generation: 1,
                    position: 0,
                    index: 0
                },
                body: Body::Visible(Speaker::User, text.clone())
            },
            Mapping::Original
        ),
        Change::Inserted
    );
    struct Consent(Target);
    impl Policy for Consent {
        fn approve(&self, t: Target, i: &Item) -> bool {
            t == self.0 && matches!(i.body(),Body::Visible(Speaker::User,s) if s=="safe")
        }
        fn allow_inline(&self, t: Target) -> bool {
            t == self.0
        }
    }
    let mut durable = Receipt::new(target);
    let plan = index
        .plan(
            target,
            durable.coverage(),
            Channel::Inline,
            "continue",
            Budget::default(),
            &Consent(target),
        )
        .unwrap();
    assert!(plan.encoded().contains("safe") && !plan.encoded().contains("PRIVATE"));
    let ticket = durable.fence();
    let mut sends = 0;
    // Simulate a quiescence barrier, a handover race and a stale wake.
    for (sender, quiet, prompt) in [
        (&peer, true, true),
        (&person, false, true),
        (&person, true, false),
        (&person, true, true),
        (&person, true, true),
    ] {
        if !authorized(sender) || !quiet || !prompt || durable.fence() != ticket {
            continue;
        }
        durable.begin(ticket, 41, &plan).unwrap();
        sends += 1;
    }
    assert_eq!(sends, 1);
    assert!(!durable.coverage().contains(key));
    let in_flight = durable.fence();
    durable.advance(in_flight, Evidence::Lost).unwrap();
    let mut restored: Receipt =
        serde_json::from_slice(&serde_json::to_vec(&durable).unwrap()).unwrap();
    assert_eq!(
        restored.begin(restored.fence(), 41, &plan),
        Err(Conflict::Busy)
    );
    assert_eq!(
        restored.advance(in_flight, Evidence::Accepted),
        Err(Conflict::Stale)
    );
    // Independent positive evidence tied to the original attempt.
    assert_eq!(restored.operation(), Some(41));
    restored
        .advance(restored.fence(), Evidence::Accepted)
        .unwrap();
    assert!(restored.coverage().contains(key));
    restored
        .advance(restored.fence(), Evidence::Finished(Outcome::Interrupted))
        .unwrap();
    assert_eq!(
        restored.begin(restored.fence(), 41, &plan),
        Err(Conflict::Duplicate)
    );
}
