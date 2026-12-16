//! Independent consumer used by real-transcripts.py.
use agentamer::transcript::{Cursor, Kind, Limits, Source, Status, Transcript};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let runtime = args.next().ok_or("runtime missing")?;
    let path = args.next().ok_or("path missing")?;
    let claude = runtime == "claude";
    let source = if claude {
        Source::claude(path)
    } else {
        assert!(runtime == "codex");
        Source::codex(path)
    };
    let reader = Transcript::open(source)?;
    let summary = reader.context_snapshot()?;
    assert_eq!(summary.requests, if claude { 2 } else { 1 });
    assert_eq!(summary.recorded.input, Some(if claude { 74 } else { 37 }));
    assert_eq!(summary.recorded.output, Some(if claude { 6 } else { 3 }));
    let last = summary.last_request.ok_or("usage missing")?;
    assert_eq!(last.input, Some(37));
    assert_eq!(last.cached, Some(7));
    assert_eq!(last.output, Some(3));
    if claude {
        assert_eq!(last.creation, Some(10));
    } else {
        assert_eq!(last.reasoning, Some(1));
    }
    let batch = reader.poll(&Cursor::default(), Limits::default())?;
    assert!(!batch.more);
    assert!(batch.events.iter().any(|e| e.session_id.is_some()));
    if claude {
        assert!(batch.events.iter().any(|e| {
            e.kind == Kind::ToolCall && e.tool_name.as_deref() == Some("mcp__fixture__echo")
        }));
        assert!(batch.events.iter().any(|e| {
            e.kind == Kind::ToolResult
                && e.call_id.as_deref() == Some("toolu_1")
                && e.bytes == Some(15)
                && e.status == Some(Status::Unknown)
        }));
    }
    assert!(
        reader
            .poll(&batch.next, Limits::default())?
            .events
            .is_empty()
    );
    println!("verified {} request(s) and idle poll", summary.requests);
    Ok(())
}
