//! Prepare scoped launches without starting a harness or reading a profile.
use agentamer::harness::{Scheme, agy, claude, codex, command};
use std::{io, path::Path};

fn main() -> io::Result<()> {
    let project = tempfile::tempdir()?;
    let claude_dir = tempfile::tempdir()?;
    let agy_dir = tempfile::tempdir()?;
    let workspace = project.path();
    let _claude = claude::session(
        command(Path::new("claude"), workspace, Scheme::Dark).env("HOME", claude_dir.path()),
        "01234567-89ab-4cde-8fab-0123456789ab",
        false,
        claude_dir.path(),
        "my-host observe",
    )?;
    let _agy = agy::session(
        command(Path::new("agy"), workspace, Scheme::Light).env("HOME", agy_dir.path()),
        workspace,
        agy_dir.path(),
        agy::Start::Prompt("Describe this workspace"),
    )?;
    let mut config = codex::SessionConfig::default();
    config.hook("Stop", "stop", "my-host observe", 10);
    assert!(claude_dir.path().join("approval-hooks.json").is_file());
    assert!(agy_dir.path().join("agy-settings.json").is_file());
    assert_eq!(config.overrides().count(), 1);
    println!("Prepared Claude and agy overlays and a Codex session override");
    // Keep these directories alive until any real child has exited.
    Ok(())
}
