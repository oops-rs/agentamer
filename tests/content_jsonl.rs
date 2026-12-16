#![cfg(all(
    feature = "transcript-content",
    any(feature = "transcript-codex", feature = "transcript-claude")
))]
use agentamer::transcript::*;
use serde_json::json;
use std::io::Write;
use tempfile::NamedTempFile;

fn line(text: &str) -> String {
    #[cfg(feature = "transcript-claude")]
    let item = json!({"type":"user","sessionId":"fixture","message":{"content":text}});
    #[cfg(not(feature = "transcript-claude"))]
    let item =
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":text}});
    format!("{item}\n")
}
fn source(path: &std::path::Path) -> Source {
    #[cfg(feature = "transcript-claude")]
    {
        Source::claude(path)
    }
    #[cfg(not(feature = "transcript-claude"))]
    {
        Source::codex(path)
    }
}

fn resume(cursor: &ContentCursor) -> ContentCursor {
    let state = serde_json::to_string(cursor).unwrap();
    assert!(!state.contains("PRIVATE"));
    assert!(state.len() < 2048);
    serde_json::from_str(&state).unwrap()
}

fn collect(reader: &ContentReader<'_>, limits: Limits, reverse: bool) -> Vec<ContentRecord> {
    let mut cursor = ContentCursor::default();
    let mut all = Vec::new();
    for n in 0..500 {
        let mut page = if reverse {
            if n == 0 {
                reader.latest(limits)
            } else {
                reader.before(&cursor, limits)
            }
        } else {
            reader.poll(&cursor, limits)
        }
        .unwrap();
        if reverse {
            page.records.reverse();
            all.extend(page.records);
            if let Some(prev) = page.earlier {
                cursor = resume(&prev)
            } else {
                all.reverse();
                return all;
            }
        } else {
            all.extend(page.records);
            cursor = resume(&page.next);
            if !page.more {
                assert!(reader.poll(&cursor, limits).unwrap().records.is_empty());
                return all;
            }
        }
    }
    panic!("no progress")
}

#[test]
fn reverse_forward_and_restart_equivalence() {
    let mut f = NamedTempFile::new().unwrap();
    let mut positions = vec![];
    for i in 0..43 {
        positions.push(f.as_file().metadata().unwrap().len());
        let value = match i % 7 {
            1 => "PRIVATE malformed\n".into(),
            3 => line(&"oversized".repeat(170)),
            _ => line(&format!("PRIVATE-{i}-🍌")),
        };
        f.write_all(value.as_bytes()).unwrap();
    }
    let t = Transcript::open(source(f.path())).unwrap();
    let r = t.content();
    let base = Limits {
        records: 100,
        bytes: 1 << 16,
        record_bytes: 128,
    };
    let expected = collect(&r, base, false);
    assert_eq!(expected.len(), positions.len());
    for (i, record) in expected.iter().enumerate() {
        assert_eq!(record.event.position, positions[i]);
        match i % 7 {
            1 => assert_eq!(record.event.kind, Kind::Diagnostic(Diagnostic::Malformed)),
            3 => assert_eq!(record.event.kind, Kind::Diagnostic(Diagnostic::Oversized)),
            _ => assert_eq!(record.blocks, [Block::Text(format!("PRIVATE-{i}-🍌"))]),
        }
    }
    for records in [1, 2, 5, 64] {
        for bytes in [130, 172, 255, 503, 1024, 4097, 8192, 65536] {
            for reverse in [true, false] {
                assert_eq!(
                    collect(
                        &r,
                        Limits {
                            bytes,
                            records,
                            ..base
                        },
                        reverse
                    ),
                    expected,
                    "bytes={bytes} records={records} reverse={reverse}"
                );
            }
        }
    }
}

#[test]
fn split_every_byte_and_follow_latest() {
    let first = line("prior");
    let next = line("PRIVATE-中🧑");
    for split in 0..next.len() {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(first.as_bytes()).unwrap();
        let t = Transcript::open(source(f.path())).unwrap();
        let view = t.content();
        let limits = Limits {
            records: 1,
            ..Limits::default()
        };
        let edge = view.latest(limits).unwrap().next;
        f.write_all(&next.as_bytes()[..split]).unwrap();
        let page = view.latest(limits).unwrap();
        assert_eq!(page.pending, split != 0);
        assert_eq!(page.records[0].blocks, [Block::Text("prior".into())]);
        assert!(view.poll(&edge, limits).unwrap().records.is_empty());
        f.write_all(&next.as_bytes()[split..]).unwrap();
        for cursor in [&edge, &page.next] {
            let batch = view.poll(&resume(cursor), limits).unwrap();
            assert_eq!(batch.records.len(), 1);
            assert_eq!(batch.records[0].event.position, first.len() as u64);
            assert_eq!(
                batch.records[0].blocks,
                [Block::Text("PRIVATE-中🧑".into())]
            );
            assert!(!format!("{:?}", batch.records).contains("PRIVATE"));
            assert!(!format!("{:?}", batch.records[0].blocks).contains("PRIVATE"));
            assert!(view.poll(&batch.next, limits).unwrap().records.is_empty());
        }
    }
}

#[test]
fn very_long_pending_tail_keeps_prior_history_and_next_boundary() {
    let mut f = NamedTempFile::new().unwrap();
    let first = line("prior");
    f.write_all(first.as_bytes()).unwrap();
    f.write_all(&[b'x'; 2049]).unwrap();
    let t = Transcript::open(source(f.path())).unwrap();
    let limits = Limits {
        records: 3,
        bytes: 193,
        record_bytes: 128,
    };
    let r = t.content();
    assert_eq!(collect(&r, limits, true), collect(&r, limits, false));
    let page = r.latest(limits).unwrap();
    assert!(page.pending);
    let mut cursor = page.next;
    writeln!(f).unwrap();
    f.write_all(line("next").as_bytes()).unwrap();
    let mut seen = vec![];
    for _ in 0..50 {
        let p = r.poll(&resume(&cursor), limits).unwrap();
        seen.extend(p.records);
        cursor = p.next;
        if !p.more {
            break;
        }
    }
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].event.position, first.len() as u64);
    assert_eq!(seen[0].event.kind, Kind::Diagnostic(Diagnostic::Oversized));
    assert_eq!(seen[1].blocks, [Block::Text("next".into())]);
}

#[test]
fn tail_cost_and_source_discontinuities() {
    let mut f = NamedTempFile::new().unwrap();
    let r = Transcript::open(source(f.path())).unwrap();
    let limits = Limits {
        records: 2,
        ..Limits::default()
    };
    let empty = r.content().latest(limits).unwrap();
    assert!(empty.earlier.is_none() && empty.records.is_empty());
    let data = line("PRIVATE").repeat(50_000);
    f.write_all(data.as_bytes()).unwrap();
    let page = r.content().latest(limits).unwrap();
    assert!(page.bytes_read <= 16384);
    assert_eq!(page.records.len(), 2);
    let prev = r
        .content()
        .before(&resume(page.earlier.as_ref().unwrap()), limits)
        .unwrap();
    assert!(prev.bytes_read <= 8192);
    assert_eq!(
        r.content().poll(&prev.next, limits).unwrap().records,
        page.records
    );
    let other = NamedTempFile::new().unwrap();
    assert!(matches!(
        Transcript::open(source(other.path()))
            .unwrap()
            .content()
            .poll(&page.next, limits),
        Err(Error::Reset)
    ));
    f.as_file().set_len(0).unwrap();
    assert!(matches!(
        r.content().poll(&page.next, limits),
        Err(Error::Reset)
    ));
    let path = f.path().to_owned();
    f.close().unwrap();
    std::fs::write(&path, data.replace("PRIVATE", "changed")).unwrap();
    assert!(matches!(
        r.content().before(&prev.next, limits),
        Err(Error::Reset)
    ));
    std::fs::remove_file(path).unwrap();
}

#[cfg(feature = "transcript-codex")]
#[test]
fn codex_header_is_not_a_second_resume_and_tools_cross_pages() {
    let mut f = NamedTempFile::new().unwrap();
    for record in [
        json!({"type":"session_meta","payload":{"id":"fixture","parent_thread_id":"root","cwd":"PRIVATE"}}),
        json!({"type":"response_item","payload":{"type":"function_call","call_id":"c","arguments":"{}","name":"Read"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"PRIVATE"}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"FileChange","id":"change","changes":{"f":{"type":"update","move_path":"g","unified_diff":"diff"}}}}}),
    ] {
        writeln!(f, "{record}").unwrap();
    }
    let t = Transcript::open(Source::codex(f.path()).expect_session("fixture")).unwrap();
    let r = t.content();
    let one = Limits {
        records: 1,
        ..Limits::default()
    };
    let events = collect(&r, one, true);
    assert_eq!(events, collect(&r, one, false));
    assert!(events.iter().all(|e| e.event.sidechain));
    assert_eq!(events[0].event.kind, Kind::SessionStarted);
    assert_eq!(events[1].event.call_id, events[2].event.call_id);
    assert_eq!(events[3].origin, ContentOrigin::CodexNotification);
    assert!(matches!(&events[3].blocks[1],Block::Move{from,to} if from=="f" && to=="g"));
    assert!(matches!(
        Transcript::open(Source::codex(f.path()).expect_session("wrong"))
            .unwrap()
            .content()
            .latest(one),
        Err(Error::SessionMismatch)
    ));
}

#[cfg(feature = "transcript-claude")]
#[test]
fn claude_branch_payloads_are_not_accounting_or_diagnostics() {
    let mut f = NamedTempFile::new().unwrap();
    for row in [
        json!({"sessionId":"root","type":"assistant","uuid":"one","requestId":"r","requestRef":"ref","message":{"id":"m","stop_reason":"end_turn","content":[{"type":"thinking","thinking":"PRIVATE"},{"type":"text","text":"visible"}]}}),
        json!({"sessionId":"child","type":"user","uuid":"two","parentUuid":"one","isSidechain":true,"message":{"content":"side"}}),
        json!({"type":"system","subtype":"api_error","message":"transient"}),
        json!({"type":"attachment","attachment":{"type":"queued_command","prompt":"queued"}}),
        json!({"type":"system","subtype":"unknown","content":"PRIVATE"}),
    ] {
        writeln!(f, "{row}").unwrap();
    }
    let t = Transcript::open(Source::claude(f.path())).unwrap();
    let events = collect(&t.content(), Limits::default(), false);
    assert_eq!(
        events[0].blocks,
        [
            Block::Text("visible".into()),
            Block::Stop("end_turn".into())
        ]
    );
    assert_eq!(events[0].message_id.as_deref(), Some("m"));
    assert_eq!(events[0].request_ref.as_deref(), Some("ref"));
    assert!(events[1].event.sidechain);
    assert_eq!(events[1].event.parent_id.as_deref(), Some("one"));
    assert_eq!(events[2].blocks, [Block::Error("transient".into())]);
    assert_eq!(events[3].origin, ContentOrigin::ClaudeAttachment);
    assert!(events[4].blocks.is_empty());
    assert_eq!(t.context_snapshot().unwrap().requests, 0);
}

#[test]
fn structural_and_page_caps_bound_decoded_fragments() {
    let mut f = NamedTempFile::new().unwrap();
    #[cfg(feature = "transcript-claude")]
    let row = json!({"type":"user","message":{"content":[{"type":"tool_result","content":vec![0;100_000]}]}});
    #[cfg(not(feature = "transcript-claude"))]
    let row = json!({"type":"response_item","payload":{"type":"message","role":"user","content":vec![0;100_000]}});
    writeln!(f, "{row}").unwrap();
    let t = Transcript::open(source(f.path())).unwrap();
    let page = t.content().latest(Limits::default()).unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(
        page.records[0].event.kind,
        Kind::Diagnostic(Diagnostic::Oversized)
    );
    assert!(page.records[0].blocks.is_empty());
}

#[test]
fn reverse_reads_large_split_records_and_exact_record_cap() {
    let mut f = NamedTempFile::new().unwrap();
    for width in [32768, 32000, 16382, 8231, 191053, 9] {
        f.write_all(line(&"x".repeat(width)).as_bytes()).unwrap();
    }
    let t = Transcript::open(source(f.path())).unwrap();
    let limits = Limits::default();
    assert_eq!(
        collect(&t.content(), limits, true),
        collect(&t.content(), limits, false)
    );
    let mut empty = NamedTempFile::new().unwrap();
    empty.write_all(&vec![b'\n'; 65536]).unwrap();
    let t = Transcript::open(source(empty.path())).unwrap();
    assert_eq!(
        t.content()
            .latest(Limits {
                records: 65536,
                ..limits
            })
            .unwrap()
            .records
            .len(),
        65536
    );
}

#[test]
fn physical_offsets_match_lf_positions_across_lanes_and_chunks() {
    let mut file = NamedTempFile::new().unwrap();
    let mut input = String::new();
    let mut expected = Vec::new();
    for alignment in [16usize, 32, 64, 8192, 32768] {
        for delta in [-1isize, 0, 1] {
            expected.push(input.len() as u64);
            input.push_str(line("🦀\\n").trim_end());
            let boundary = (input.len() + 1).next_multiple_of(alignment);
            let lf = boundary.checked_add_signed(delta).unwrap();
            input.extend(std::iter::repeat_n(' ', lf - input.len()));
            input.push('\n');
        }
    }
    file.write_all(input.as_bytes()).unwrap();
    let transcript = Transcript::open(source(file.path())).unwrap();
    let limits = Limits {
        records: 2,
        ..Default::default()
    };
    let forward = collect(&transcript.content(), limits, false);
    assert_eq!(forward, collect(&transcript.content(), limits, true));
    assert_eq!(
        forward.iter().map(|r| r.event.position).collect::<Vec<_>>(),
        expected
    );
    assert!(
        forward
            .iter()
            .all(|r| matches!(r.blocks.as_slice(), [Block::Text(t)] if t=="🦀\\n"))
    );
}
