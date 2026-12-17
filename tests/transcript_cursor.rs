#![cfg(feature = "transcript-codex")]
use agentamer::transcript::*;
use std::{fs, io::Write};
use tempfile::NamedTempFile;

const HEADER: &str = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"test\"}}\n";
fn open(file: &NamedTempFile) -> Transcript {
    Transcript::open(Source::codex(file.path())).unwrap()
}

#[test]
fn every_split_survives_restart_and_uncommitted_replay() {
    let input = format!(
        "{HEADER}{}\n{}\n{}\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"private🍌"}}"#,
        r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":33}}}}"#,
        r#"{"type":"future","payload":{}}"#
    );
    let mut original = NamedTempFile::new().unwrap();
    original.write_all(input.as_bytes()).unwrap();
    let reader = open(&original);
    let golden = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    assert_eq!(golden.events.len(), 4);
    assert_eq!(golden.events[1].bytes, Some(11));
    let snapshot = reader.context_snapshot().unwrap();
    assert_eq!(snapshot.last_snapshot.unwrap().input, Some(33));
    assert_eq!(snapshot.requests, 0);
    assert_eq!(snapshot.diagnostics, 1);
    for cut in 0..=input.len() {
        let mut f = NamedTempFile::new().unwrap();
        let (prefix, suffix) = input.as_bytes().split_at(cut);
        f.write_all(prefix).unwrap();
        let first = open(&f)
            .poll(&Cursor::default(), Limits::default())
            .unwrap();
        assert_eq!(first.pending, cut != 0 && !prefix.ends_with(b"\n"));
        let encoded = serde_json::to_string(&first.next).unwrap();
        assert!(!encoded.contains("private"));
        let mut cursor = serde_json::from_str(&encoded).unwrap();
        let mut events = first.events;
        f.write_all(suffix).unwrap();
        let tail = open(&f);
        loop {
            let limits = Limits {
                records: 1 + cut % 4,
                bytes: 140,
                record_bytes: 130,
            };
            let batch = tail.poll(&cursor, limits).unwrap();
            assert_eq!(batch.events, tail.poll(&cursor, limits).unwrap().events);
            events.extend(batch.events);
            cursor = batch.next;
            if !batch.more {
                break;
            }
        }
        assert_eq!(events, golden.events);
        assert!(
            tail.poll(&cursor, Limits::default())
                .unwrap()
                .events
                .is_empty()
        );
    }
}

#[test]
fn reject_stale_cursor_replacement_and_truncation() {
    let mut f = NamedTempFile::new().unwrap();
    let data = format!("{HEADER}{}", "{}\n".repeat(500));
    f.write_all(data.as_bytes()).unwrap();
    let t = open(&f);
    let limits = Limits {
        records: 1024,
        ..Default::default()
    };
    let b = t.poll(&Cursor::default(), limits).unwrap();
    let mut stale = serde_json::to_value(&b.next).unwrap();
    stale["version"] = 9.into();
    assert!(matches!(
        t.poll(&serde_json::from_value(stale).unwrap(), limits),
        Err(Error::InvalidCursor)
    ));
    let mut bad = serde_json::to_value(&b.next).unwrap();
    bad["jsonl"]["skipping"] = 99999.into();
    assert!(matches!(
        t.poll(&serde_json::from_value(bad).unwrap(), limits),
        Err(Error::InvalidCursor)
    ));
    let other = NamedTempFile::new().unwrap();
    assert!(matches!(
        open(&other).poll(&b.next, limits),
        Err(Error::Reset)
    ));
    f.as_file()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    assert!(matches!(t.poll(&b.next, limits), Err(Error::Reset)));
    f.as_file().set_len(0).unwrap();
    assert!(matches!(t.poll(&b.next, limits), Err(Error::Reset)));
    let path = f.path().to_owned();
    f.close().unwrap();
    fs::write(&path, data.replace("test", "fake")).unwrap();
    assert!(matches!(t.poll(&b.next, limits), Err(Error::Reset)));
    fs::remove_file(path).unwrap();
}

#[test]
fn oversized_recovery_and_session_validation() {
    let mut f = NamedTempFile::new().unwrap();
    write!(f, "{HEADER}{}", "secret".repeat(500)).unwrap();
    let t = open(&f);
    let limits = Limits {
        records: 10,
        record_bytes: 60,
        bytes: 70,
    };
    let mut cursor = Cursor::default();
    loop {
        let b = t.poll(&cursor, limits).unwrap();
        assert!(b.events.iter().all(|e| e.kind == Kind::SessionStarted));
        cursor = b.next;
        if !b.more {
            assert!(b.pending);
            break;
        }
    }
    write!(f, "\nmalformed-secret\n{HEADER}").unwrap();
    let b = t.poll(&cursor, limits).unwrap();
    assert_eq!(b.events[0].kind, Kind::Diagnostic(Diagnostic::Oversized));
    assert_eq!(b.events[0].bytes, Some(3000));
    assert_eq!(b.events[1].kind, Kind::Diagnostic(Diagnostic::Malformed));
    assert!(!format!("{:?}", b.events).contains("secret"));
    writeln!(f, "{}", HEADER.replace("test", "different").trim()).unwrap();
    assert!(matches!(
        t.poll(&b.next, Limits::default()),
        Err(Error::Reset)
    ));
}

#[cfg(unix)]
#[test]
fn special_files_symlinks_and_non_utf8_names() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(std::ffi::OsString::from_vec(vec![0xff]));
    #[cfg(target_os = "macos")]
    let p = {
        assert!(matches!(
            Transcript::open(Source::codex(&p)),
            Err(Error::Io)
        ));
        dir.path().join("input")
    };
    fs::write(&p, HEADER).unwrap();
    let link = dir.path().join("link");
    symlink(&p, &link).unwrap();
    for path in [
        link.as_path(),
        dir.path(),
        std::path::Path::new("/dev/null"),
    ] {
        assert!(matches!(
            Transcript::open(Source::codex(path)),
            Err(Error::InvalidSource)
        ));
    }
    let b = Transcript::open(Source::codex(&p))
        .unwrap()
        .poll(&Cursor::default(), Limits::default())
        .unwrap();
    assert_eq!(b.next.session_id(), Some("test"));
}

#[cfg(feature = "transcript-claude")]
#[test]
fn later_session_id_cannot_authorize_earlier_usage() {
    let mut f = NamedTempFile::new().unwrap();
    f.write_all(
        br#"{"type":"user","message":{"content":"x"}}
{"type":"user","sessionId":"good","message":{"content":"y"}}
"#,
    )
    .unwrap();
    let t = Transcript::open(Source::claude(f.path()).expect_session("good")).unwrap();
    let limits = Limits {
        records: 1,
        ..Default::default()
    };
    let first = t.poll(&Cursor::default(), limits).unwrap();
    assert!(first.events.is_empty() && first.more);
    assert_eq!(first.next.session_id(), None);
    let second = t.poll(&first.next, limits).unwrap();
    assert_eq!(second.next.session_id(), Some("good"));
    assert_eq!(second.events.len(), 1);
    assert!(second.events[0].position > 0);
    assert_eq!(
        t.poll(&Cursor::default(), Limits::default())
            .unwrap()
            .events,
        second.events
    );
}

#[test]
fn stripped_state_and_duplicate_identity_do_not_replay() {
    let mut file = NamedTempFile::new().unwrap();
    write!(file, "{HEADER}").unwrap();
    let t = open(&file);
    let b = t.poll(&Cursor::default(), Limits::default()).unwrap();
    for field in ["jsonl", "codex"] {
        let mut v = serde_json::to_value(&b.next).unwrap();
        v.as_object_mut().unwrap().remove(field);
        let c = serde_json::from_value(v).unwrap();
        assert!(matches!(
            t.poll(&c, Limits::default()),
            Err(Error::InvalidCursor)
        ));
    }
    file.write_all(
        br#"{"type":"session_meta","payload":{"id":"foreign","\u0069d":"test"}}
"#,
    )
    .unwrap();
    let tail = t.poll(&b.next, Limits::default()).unwrap();
    assert_eq!(tail.events[0].kind, Kind::Diagnostic(Diagnostic::Malformed));
    file.close().unwrap();
    assert!(matches!(
        t.poll(&tail.next, Limits::default()),
        Err(Error::Io)
    ));
}

#[test]
fn private_payloads_and_key_never_enter_cursor_or_summary() {
    let mut f = NamedTempFile::new().unwrap();
    f.write_all(br#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"id","output":"SECRET_PAYLOAD"}}
{"type":"response_item","payload":{"type":"reasoning","content":"SECRET_THOUGHT"}}
"#).unwrap();
    let key = *b"PRIVATE_KEY_NOT_FOR_OBSERVATIONS";
    let reader = Transcript::open(Source::codex(f.path()).fingerprints(key)).unwrap();
    let batch = reader.poll(&Cursor::default(), Limits::default()).unwrap();
    assert!(batch.events[0].fingerprint.is_some());
    let data = format!(
        "{:?} {} {}",
        batch.events,
        serde_json::to_string(&batch.next).unwrap(),
        serde_json::to_string(&reader.context_snapshot().unwrap()).unwrap()
    );
    for marker in [
        "SECRET_PAYLOAD",
        "SECRET_THOUGHT",
        "PRIVATE_KEY",
        &serde_json::to_string(&key).unwrap(),
    ] {
        assert!(!data.contains(marker));
    }
    assert!(matches!(
        open(&f).poll(&batch.next, Limits::default()),
        Err(Error::Reset)
    ));
}
