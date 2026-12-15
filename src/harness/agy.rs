//! Native Antigravity startup. Settings and hooks are separate files.
use crate::pty::Launch;
use std::path::Path;
use std::time::Duration;

/// An existing conversation or an initial interactive prompt.
pub enum Start<'a> {
    Resume(&'a str),
    Prompt(&'a str),
}

/// Trust only the selected workspace for this process. The caller owns
/// and removes the private session directory. Both paths must be absolute.
/// Omit permissions to preserve the user's allow, ask and deny rules.
pub fn session(cmd: Launch, cwd: &Path, dir: &Path, start: Start<'_>) -> std::io::Result<Launch> {
    session_with_permissions(cmd, cwd, dir, start, serde_json::Map::new())
}

/// Supply the complete permissions field. agy's session settings can
/// replace that field wholesale, including the caller's deny rules.
/// An empty map omits the field. Both paths must be absolute.
pub fn session_with_permissions(
    cmd: Launch,
    cwd: &Path,
    dir: &Path,
    start: Start<'_>,
    permissions: serde_json::Map<String, serde_json::Value>,
) -> std::io::Result<Launch> {
    if !dir.is_absolute() || !cwd.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Antigravity settings and workspace paths must be absolute",
        ));
    }
    let command = match start {
        Start::Resume(id) if !valid_id(id) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid Antigravity conversation ID",
            ));
        }
        Start::Resume(id) => cmd.arg(format!("--conversation={id}")),
        Start::Prompt(prompt) => cmd.arg(format!("--prompt-interactive={prompt}")),
    };
    let path = dir.join("agy-settings.json");
    let workspace = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    // JSON cannot represent a non-Unicode workspace. Reject it before launch.
    let workspace = workspace.to_str().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "non-UTF-8 workspace")
    })?;
    let mut settings = serde_json::json!({"trustedWorkspaces":[workspace]});
    if !permissions.is_empty() {
        settings["permissions"] = permissions.into();
    }
    super::settings(&path, settings)?;
    Ok(command.arg("--settings").arg(path))
}

/// agy silently ignores relative workspace additions. Do not change the
/// process working directory or extend its trustedWorkspaces setting.
pub fn add_directory(cmd: Launch, scope: &Path) -> std::io::Result<Launch> {
    if !scope.is_absolute() || scope.to_str().is_none() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(cmd.arg("--add-dir").arg(scope))
}

pub fn valid_id(id: &str) -> bool {
    super::valid_uuid(id)
}

/// Expected local conversation store path under an explicit home directory.
/// Does not touch the filesystem or export conversation history.
pub fn conversation_db_path(home: &Path, id: &str) -> Option<std::path::PathBuf> {
    (home.is_absolute() && valid_id(id)).then(|| {
        home.join(".gemini/antigravity-cli/conversations")
            .join(format!("{}.db", id.to_ascii_lowercase()))
    })
}

/// A silent startup hook leaves us without a conversation ID. Discover
/// candidates only among this actor's open files, never by directory age.
#[cfg(target_os = "macos")]
pub async fn discover(
    actor: &crate::process::BoundProcess,
    home: &Path,
    confined: impl Fn(&Path) -> bool,
) -> Option<String> {
    let dir = home.join(".gemini/antigravity-cli/presence");
    if !confined(&dir) || !actor.live() {
        return None;
    }
    let mut query = tokio::process::Command::new("/usr/sbin/lsof");
    query
        .args(["-nP", "-p", &actor.pid.to_string(), "-Fn0"])
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let output = query.output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    let mut candidates = output.stdout.split(|&byte| byte == 0).filter_map(|field| {
        let name = field.strip_prefix(b"n")?;
        let path = Path::new(std::str::from_utf8(name).ok()?);
        if path.parent()? != dir {
            return None;
        }
        let id = path.file_name()?.to_str()?.strip_suffix(".lock")?;
        valid_id(id).then(|| id.to_ascii_lowercase())
    });
    let key = candidates.next()?;
    if candidates.any(|other| other != key)
        || !owns_lock(home, actor.pid, &key, confined).await
        || !actor.live()
    {
        return None;
    }
    Some(key)
}

pub async fn owns_lock(
    home: &Path,
    pid: u32,
    conversation: &str,
    confined: impl Fn(&Path) -> bool,
) -> bool {
    if !valid_id(conversation) {
        return false;
    };
    let lock = home
        .join(".gemini/antigravity-cli/presence")
        .join(format!("{conversation}.lock"));
    if !confined(&lock) || is_open(home, conversation) != Some(true) {
        return false;
    }
    // Darwin lsof does not label flock locks. Require the one hosted PID
    // to be the only process with this file open, and verify the advisory
    // lock before and after the descriptor snapshot.
    let program = if cfg!(target_os = "macos") {
        "/usr/sbin/lsof"
    } else {
        "lsof"
    };
    let mut query = tokio::process::Command::new(program);
    query
        .args(["-nP", "-Fp", "--"])
        .arg(lock)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(2), query.output()).await else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut owners = text
        .lines()
        .filter_map(|line| line.strip_prefix('p'))
        .filter_map(|raw| raw.parse::<u32>().ok());
    output.status.success()
        && owners.next() == Some(pid)
        && owners.all(|owner| owner == pid)
        && is_open(home, conversation) == Some(true)
}

pub fn is_open(home: &Path, conversation: &str) -> Option<bool> {
    if !valid_id(conversation) {
        return None;
    }
    let path = home
        .join(".gemini/antigravity-cli/presence")
        .join(format!("{conversation}.lock"));
    let file = std::fs::File::open(path).ok()?;
    match file.try_lock_shared() {
        Ok(()) => Some(false),
        Err(std::fs::TryLockError::WouldBlock) => Some(true),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_fail_before_settings() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let relative = Path::new("relative");
        for (cwd, settings) in [(dir.path(), relative), (relative, dir.path())] {
            let result = session(
                Launch::new("fixture"),
                cwd,
                settings,
                Start::Prompt("start"),
            );
            assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput));
        }
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn omit_permissions_or_supply_the_entire_map() -> std::io::Result<()> {
        let rules = serde_json::json!({"allow":["a"],"ask":["b"],"deny":["c"]});
        for expected in [None, Some(&rules)] {
            let dir = tempfile::tempdir()?;
            let cmd = Launch::new("fixture");
            let start = Start::Prompt("start");
            if let Some(map) = expected {
                let _launch = session_with_permissions(
                    cmd,
                    dir.path(),
                    dir.path(),
                    start,
                    map.as_object().unwrap().clone(),
                )?;
            } else {
                let _launch = session(cmd, dir.path(), dir.path(), start)?;
            }
            let settings: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("agy-settings.json"))?)?;
            assert_eq!(settings.get("permissions"), expected);
        }
        Ok(())
    }

    #[test]
    fn invalid_resume_creates_no_settings() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        for id in ["", "invalid", "../escape"] {
            let result = session(
                Launch::new("fixture"),
                dir.path(),
                dir.path(),
                Start::Resume(id),
            );
            assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput));
        }
        assert!(!dir.path().join("agy-settings.json").exists());
        Ok(())
    }

    #[test]
    fn conversation_location_requires_absolute_home_and_uuid() -> std::io::Result<()> {
        let id = "12345678-ABCD-4321-ABCD-0123456789AB";
        let home = std::env::current_dir()?;
        assert_eq!(
            conversation_db_path(&home, id),
            Some(home.join(
                ".gemini/antigravity-cli/conversations/12345678-abcd-4321-abcd-0123456789ab.db"
            ))
        );
        assert_eq!(conversation_db_path(Path::new("relative"), id), None);
        assert_eq!(conversation_db_path(&home, "../escape"), None);
        Ok(())
    }
}
