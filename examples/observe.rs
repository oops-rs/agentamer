//! Explicit, metadata-only observation. No default profile search.
use agentamer::transcript::*;

fn main() -> Result<(), Error> {
    let mut args = std::env::args_os().skip(1);
    let runtime = args.next();
    let path = args.next().ok_or(Error::InvalidSource)?;
    let source = match runtime.as_deref().and_then(|s| s.to_str()) {
        Some("codex") => Source::codex(path),
        Some("claude") => Source::claude(path),
        Some("agy") => Source::agy_database(path),
        _ => return Err(Error::Unsupported),
    };
    let reader = Transcript::open(source)?;
    let mut cursor = Cursor::default();
    let mut summary = ContextSnapshot::default();
    loop {
        let batch = reader.poll(&cursor, Limits::default())?;
        for event in &batch.events {
            if matches!(event.kind, Kind::Compaction(_) | Kind::Diagnostic(_)) {
                println!("{event:?}");
            }
            summary.observe(event);
        }
        cursor = batch.next;
        if !batch.more {
            break;
        }
    }
    println!(
        "requests={} latest={:?} peak={:?} tools={} output_bytes={} diagnostics={}",
        summary.requests,
        summary.last_request,
        summary.peak_input,
        summary.tool_calls,
        summary.volume.results,
        summary.diagnostics
    );
    Ok(())
}
