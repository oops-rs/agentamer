//! Codex app-server process and remote terminal bootstrap.
use crate::{
    process::{BoundProcess, inspect},
    pty::Launch,
};
use anyhow::{Context, Result, ensure};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
};
pub mod client;
mod config;
#[cfg(feature = "codex-duplex")]
pub mod duplex;
pub use config::{
    ExpectedHook, ExpectedHookSource, SessionConfig, command_hash, session_flags_source_path,
};
pub mod ws;

pub fn native_program(program: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if program
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("codex.cmd"))
        && let Some(dir) = program.parent()
    {
        let package = dir.join(r"node_modules\@openai\codex\node_modules\@openai");
        for (platform, triple) in [
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
        ] {
            let exe = package
                .join(platform)
                .join("vendor")
                .join(triple)
                .join(r"bin\codex.exe");
            if exe.is_file() {
                return exe;
            }
        }
    }
    program
}

pub fn background_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Strip Windows verbatim prefixes (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\server\share\...` -> `\\server\share\...`) cross-platform.
pub fn strip_verbatim_path(path: &Path) -> PathBuf {
    let plain = {
        #[cfg(windows)]
        {
            crate::win::without_verbatim(path)
        }
        #[cfg(not(windows))]
        {
            path.to_path_buf()
        }
    };
    let Some(text) = plain.to_str() else {
        return plain;
    };
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        plain
    }
}

/// Canonicalize `path` and strip any Windows verbatim `\\?\` prefix, falling
/// back to raw `path` (also stripped of `\\?\`) if canonicalization fails.
pub fn canonical_plain_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_path(&resolved)
}

fn push_unique(keys: &mut Vec<String>, candidate: PathBuf) {
    // A lossy TOML key could grant trust to an entirely different project.
    if let Some(text) = candidate.to_str()
        && !text.is_empty()
        && !keys.iter().any(|existing| existing == text)
    {
        keys.push(text.to_owned());
    }
}

fn workspace_path(cwd: &Path) -> io::Result<PathBuf> {
    if !cwd.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Codex workspace must be absolute",
        ));
    }
    let canonical = std::fs::canonicalize(cwd)?;
    if !std::fs::metadata(&canonical)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Codex workspace must be a directory",
        ));
    }
    Ok(strip_verbatim_path(&canonical))
}

fn workspace_keys(cwd: &Path, canonical: &Path, include_root: bool) -> io::Result<Vec<String>> {
    let mut keys = Vec::with_capacity(3);
    push_unique(&mut keys, canonical.to_owned());
    push_unique(&mut keys, strip_verbatim_path(cwd));
    if keys.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "non-UTF-8 Codex workspace",
        ));
    }
    if include_root
        && let Some(root) = canonical
            .ancestors()
            .find(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok())
    {
        push_unique(&mut keys, root.to_owned());
    }
    Ok(keys)
}

/// Only the canonical and raw plain paths for the approved existing absolute directory.
pub fn codex_cwd_trust_keys(cwd: &Path) -> io::Result<Vec<String>> {
    workspace_keys(cwd, &workspace_path(cwd)?, false)
}

/// Trust cwd and its enclosing Git root. Use only after approving the
/// repository root. Invalid or missing directories return no keys.
pub fn codex_trust_keys(cwd: &Path) -> Vec<String> {
    workspace_path(cwd)
        .and_then(|path| workspace_keys(cwd, &path, true))
        .unwrap_or_default()
}

/// Trust cwd and the enclosing Git root only when both are approved.
/// Invalid or missing directories produce an empty projects table.
pub fn projects_trust_override(cwd: &Path) -> String {
    projects_trust_override_for_keys(&codex_trust_keys(cwd))
}

/// Build a single TOML inline-table `-c` override (`projects={...}`) for
/// `codex app-server`. Using one inline-table flag avoids Codex's naive `.`
/// key splitting (which breaks paths containing `.agentamer`) and avoids
/// overwriting earlier `-c projects=...` flags.
pub fn projects_trust_override_for_keys(keys: &[String]) -> String {
    let entries: Vec<String> = keys
        .iter()
        .map(|key| {
            let escaped = toml::Value::String(key.clone()).to_string();
            format!(r#"{escaped}={{trust_level="trusted"}}"#)
        })
        .collect();
    format!("projects={{{}}}", entries.join(","))
}

fn launch_workspace(
    cwd: &Path,
    explicit: Option<&[String]>,
    include_root: bool,
) -> io::Result<(PathBuf, String)> {
    let canonical = workspace_path(cwd)?;
    let derived;
    let keys = match explicit {
        Some(keys) => keys,
        None => {
            derived = workspace_keys(cwd, &canonical, include_root)?;
            &derived
        }
    };
    if keys.is_empty()
        || keys.iter().any(|key| {
            let path = Path::new(key);
            key.chars().any(char::is_control) || !path.is_absolute() || !path.is_dir()
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Codex trust keys must name existing absolute directories without control characters",
        ));
    }
    Ok((canonical, projects_trust_override_for_keys(keys)))
}

fn app_server_args(digest: &str, trust: String) -> Vec<String> {
    vec![
        "app-server".to_owned(),
        "--listen".to_owned(),
        "ws://127.0.0.1:0".to_owned(),
        "--ws-auth".to_owned(),
        "capability-token".to_owned(),
        "--ws-token-sha256".to_owned(),
        digest.to_owned(),
        "-c".to_owned(),
        trust,
    ]
}

fn server_command(
    program: &Path,
    cwd: &Path,
    digest: &str,
    config: &SessionConfig,
) -> io::Result<Command> {
    let (cwd, trust) = launch_workspace(cwd, config.trust_keys.as_deref(), config.trust_git_root)?;
    let mut cmd = background_command(program);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    config.apply_env(&mut cmd);
    cmd.args(app_server_args(digest, trust))
        .args(
            config
                .overrides()
                .flat_map(|value| ["-c".to_owned(), value]),
        )
        .current_dir(cwd);
    Ok(cmd)
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Check hyphenated UUID syntax only. This cannot prove which thread Codex selected.
pub fn valid_uuid(id: &str) -> bool {
    super::valid_uuid(id)
}

/// Like [resume], requiring a hyphenated UUID instead of an arbitrary thread key.
pub fn resume_uuid(
    cmd: Launch,
    cwd: &Path,
    remote: &str,
    id: &str,
    auth: Option<(&str, &str)>,
) -> io::Result<Launch> {
    if !valid_uuid(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a Codex UUID",
        ));
    }
    resume(cmd, cwd, remote, id, auth)
}

/// Connect the TUI using an opaque Codex selector (UUID or thread key).
/// Flags, paths, whitespace and control characters are rejected, but a name
/// can still be a valid selector. Use [resume_uuid] for UUID syntax or pass
/// the exact ID from [client::Client::start_thread] and verify the selected
/// thread after launch. Only the existing absolute cwd is trusted by default.
/// Token material travels only in the named environment variable.
pub fn resume(
    cmd: Launch,
    cwd: &Path,
    remote: &str,
    id: &str,
    auth: Option<(&str, &str)>,
) -> io::Result<Launch> {
    resume_inner(cmd, cwd, remote, id, auth, None)
}

/// Like [resume], with a nonempty list of approved existing absolute directories.
/// The selector accepts UUIDs and opaque thread keys, excluding flags, paths,
/// whitespace and control characters. Check [valid_uuid] for UUID syntax or
/// use the exact ID from [client::Client::start_thread]. Verify the selected
/// thread after launch before relying on its identity.
pub fn resume_with_trust(
    cmd: Launch,
    cwd: &Path,
    remote: &str,
    id: &str,
    auth: Option<(&str, &str)>,
    trust_keys: &[String],
) -> io::Result<Launch> {
    resume_inner(cmd, cwd, remote, id, auth, Some(trust_keys))
}

fn resume_inner(
    cmd: Launch,
    cwd: &Path,
    remote: &str,
    id: &str,
    auth: Option<(&str, &str)>,
    trust_keys: Option<&[String]>,
) -> io::Result<Launch> {
    if !valid_session_id(id) || remote.trim().is_empty() || remote.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Codex session ID or remote",
        ));
    }
    let (cwd, trust) = launch_workspace(cwd, trust_keys, false)?;
    let cmd = cmd.args(["resume", "--remote", remote]);
    let cmd = match auth {
        Some((name, token)) => cmd.args(["--remote-auth-token-env", name]).env(name, token),
        None => cmd,
    };
    Ok(cmd
        .args(["-c", "check_for_update_on_startup=false"])
        .arg("-c")
        .arg(trust)
        .arg("--cd")
        .arg(cwd)
        .arg("--")
        .arg(id))
}

struct ServerChild {
    inner: Child,
    #[cfg(unix)]
    pgid: rustix::process::Pid,
}

// An error after spawn (such as startup timeout or cancellation) or dropping
// `Server` without calling `stop_group` still cleans up the process group on
// Unix while the leader remains unreaped.
#[cfg(unix)]
impl Drop for ServerChild {
    fn drop(&mut self) {
        if self.inner.id().is_some() {
            let _ = rustix::process::kill_process_group(self.pgid, rustix::process::Signal::KILL);
        }
    }
}

/// An authenticated, dedicated app-server. Keep the handle alive until
/// the lease ends. The embedding broker holds the actual token.
pub struct Server {
    child: ServerChild,
    pub owner: BoundProcess,
    pub address: SocketAddrV4,
    #[cfg(windows)]
    job: crate::win::JobObject,
}

impl Server {
    pub async fn start(
        program: &Path,
        cwd: &Path,
        digest: &str,
        timeout: Duration,
    ) -> Result<Self> {
        Self::start_with_config(program, cwd, digest, timeout, &SessionConfig::default()).await
    }

    pub async fn start_with_config(
        program: &Path,
        cwd: &Path,
        digest: &str,
        timeout: Duration,
        config: &SessionConfig,
    ) -> Result<Self> {
        let program = native_program(program.to_path_buf());
        let backend = server_command(&program, cwd, digest, config)?
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("start authenticated dedicated Codex app-server")?;
        let backend_pid = backend.id().context("dedicated Codex backend pid")?;
        #[cfg(unix)]
        let pgid = i32::try_from(backend_pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .context("dedicated Codex backend process group id")?;
        let mut child = ServerChild {
            inner: backend,
            #[cfg(unix)]
            pgid,
        };
        #[cfg(windows)]
        let job = {
            let job = crate::win::JobObject::create(true)?;
            job.admit_suspended(backend_pid)?;
            job
        };
        let owner = BoundProcess::capture(inspect(backend_pid)?.identity)?;
        let mut report = BufReader::new(
            child
                .inner
                .stderr
                .take()
                .context("Codex startup report pipe")?,
        );
        let upstream = tokio::time::timeout(timeout, startup_address(&mut report))
            .await
            .context("Codex did not report its authenticated listener")??;
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut report, &mut tokio::io::sink()).await;
        });

        Ok(Self {
            child,
            owner,
            address: upstream,
            #[cfg(windows)]
            job,
        })
    }
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.child.inner.wait().await
    }
    pub async fn kill(&mut self) -> std::io::Result<()> {
        self.child.inner.kill().await
    }
    /// Terminate the app-server and its process group (Unix) or Job Object
    /// (Windows) and reap the leader. Safe to call again after exit.
    pub async fn stop_group(&mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            crate::pty::stop_process_group(&mut self.child.inner, self.child.pgid).await
        }
        #[cfg(windows)]
        {
            if self.child.inner.id().is_none() {
                return Ok(());
            }
            self.job.terminate(1)?;
            self.child.inner.wait().await?;
            Ok(())
        }
    }
}
async fn startup_address(
    report: &mut BufReader<impl tokio::io::AsyncRead + Unpin>,
) -> Result<SocketAddrV4> {
    let mut report = report.take(32 * 1024);
    let mut line = String::new();
    for _ in 0..32 {
        if report.read_line(&mut line).await? == 0 {
            break;
        }
        if let Some(port) = line.trim().strip_prefix("listening on: ws://127.0.0.1:") {
            let port = port.parse::<u16>()?;
            ensure!(port != 0, "Codex reported an invalid port");
            return Ok(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        }
        line.clear();
    }
    anyhow::bail!("Codex did not report an authenticated loopback listener")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn startup_requires_an_explicit_loopback_address() {
        let mut good =
            BufReader::new(&b"Codex app-server\n  listening on: ws://127.0.0.1:45700\n"[..]);
        assert_eq!(startup_address(&mut good).await.unwrap().port(), 45_700);
        let mut public = BufReader::new(&b"listening on: ws://0.0.0.0:45700\n"[..]);
        assert!(startup_address(&mut public).await.is_err());
    }

    fn parse_projects_override(raw: &str) -> std::collections::BTreeMap<String, String> {
        assert!(raw.starts_with("projects={"), "unexpected format: {raw}");
        assert!(
            !raw.contains('\n'),
            "inline table must be single-line: {raw}"
        );
        let doc: toml::Table =
            toml::from_str(raw).unwrap_or_else(|e| panic!("invalid TOML {raw}: {e}"));
        let projects = doc["projects"].as_table().expect("projects table");
        projects
            .iter()
            .map(|(k, v)| {
                let level = v
                    .as_table()
                    .and_then(|t| t.get("trust_level"))
                    .and_then(toml::Value::as_str)
                    .expect("trust_level = \"trusted\"")
                    .to_owned();
                (k.clone(), level)
            })
            .collect()
    }

    #[test]
    fn invalid_resume_inputs_fail_before_launch() {
        let cmd = || Launch::new("fixture");
        let remote = "ws://localhost";
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let invalid = |result| {
            assert!(matches!(result, Err(e) if io::Error::kind(&e) == io::ErrorKind::InvalidInput))
        };
        for id in [
            "",
            "not an id",
            "-flag",
            "a.b",
            "/tmp/x",
            "é",
            &"x".repeat(129),
        ] {
            invalid(resume(cmd(), cwd, remote, id, None));
        }
        assert!(resume(cmd(), cwd, remote, &"a".repeat(128), None).is_ok());
        for url in ["", " ", "ws://host\n", "ws://\0"] {
            invalid(resume(cmd(), cwd, url, "t", None));
        }
        for relative in ["work", "", "../work", "C:work"] {
            let path = Path::new(relative);
            assert!(codex_trust_keys(path).is_empty());
            assert!(codex_cwd_trust_keys(path).is_err());
            invalid(resume(cmd(), path, remote, "t", None));
            invalid(resume_with_trust(
                cmd(),
                path,
                remote,
                "t",
                None,
                &codex_cwd_trust_keys(cwd).unwrap(),
            ));
        }
        invalid(resume_with_trust(cmd(), cwd, remote, "t", None, &[]));
        invalid(resume_with_trust(
            cmd(),
            cwd,
            remote,
            "t",
            None,
            &["work".into()],
        ));
        let uuid = "01234567-89ab-cdef-0123-456789abcdef";
        assert!(resume_uuid(cmd(), cwd, remote, uuid, None).is_ok());
        assert!(resume(cmd(), cwd, remote, "a_b-1", None).is_ok());
        invalid(resume_uuid(cmd(), cwd, remote, "a_b-1", None));
    }

    #[test]
    fn workspace_and_explicit_keys_must_be_native_directories() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path();
        let file = cwd.join("file");
        std::fs::write(&file, "")?;
        let approved = codex_cwd_trust_keys(cwd)?;
        let cmd = || Launch::new("fixture");
        let server = |cwd: &Path, keys| {
            server_command(
                Path::new("fixture"),
                cwd,
                "digest",
                SessionConfig::default().trust_keys(keys),
            )
        };
        for invalid in [
            file,
            cwd.join("missing"),
            PathBuf::from("relative"),
            #[cfg(unix)]
            PathBuf::from(r"C:\work"),
            #[cfg(unix)]
            PathBuf::from(r"\\server\share\work"),
            #[cfg(windows)]
            PathBuf::from("/work"),
        ] {
            assert!(codex_cwd_trust_keys(&invalid).is_err());
            assert!(codex_trust_keys(&invalid).is_empty());
            assert_eq!(projects_trust_override(&invalid), "projects={}");
            assert!(resume(cmd(), &invalid, "ws://host", "t", None).is_err());
            assert!(resume_with_trust(cmd(), &invalid, "ws://host", "t", None, &approved).is_err());
            assert!(server(&invalid, approved.clone()).is_err());

            let mut keys = approved.clone();
            keys.push(invalid.to_str().unwrap().into());
            assert!(resume_with_trust(cmd(), cwd, "ws://host", "t", None, &keys).is_err());
            assert!(server(cwd, keys).is_err());
        }
        #[cfg(unix)]
        {
            let control = cwd.join("a\nb");
            std::fs::create_dir(&control)?;
            let keys = vec![control.to_str().unwrap().to_owned()];
            assert!(resume_with_trust(cmd(), cwd, "ws://host", "t", None, &keys).is_err());
            assert!(server(cwd, keys).is_err());
        }
        Ok(())
    }

    #[test]
    fn server_environment_changes_are_ordered_and_private() {
        use std::ffi::OsStr;
        let mut config = SessionConfig::default();
        config
            .env("DROP_ME", "old")
            .env_remove("DROP_ME")
            .env_remove("KEEP_ME")
            .env("KEEP_ME", "tok-short");
        let cwd = tempfile::tempdir().unwrap();
        let cmd = server_command(Path::new("fixture"), cwd.path(), "digest", &config).unwrap();
        let cmd = cmd.as_std();
        assert!(cmd.get_envs().any(|(k, v)| k == "DROP_ME" && v.is_none()));
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "KEEP_ME" && v == Some(OsStr::new("tok-short")))
        );
        assert!(
            !cmd.get_args()
                .any(|arg| arg.to_string_lossy().contains("tok-short"))
        );
    }

    #[test]
    fn only_explicit_approval_expands_server_and_tui_trust() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = canonical_plain_path(dir.path());
        std::fs::create_dir(root.join(".git"))?;
        let cwd = root.join("nested");
        std::fs::create_dir(&cwd)?;
        let local = codex_cwd_trust_keys(&cwd)?;
        assert_eq!(local, [cwd.to_str().unwrap()]);
        let server_trust = |config: &SessionConfig| -> io::Result<String> {
            let cmd = server_command(Path::new("fixture"), &cwd, "digest", config)?;
            Ok(cmd
                .as_std()
                .get_args()
                .find_map(|arg| arg.to_str().filter(|s| s.starts_with("projects=")))
                .unwrap()
                .to_owned())
        };
        let mut config = SessionConfig::default();
        assert_eq!(
            server_trust(&config)?,
            projects_trust_override_for_keys(&local)
        );
        assert_eq!(
            server_trust(config.trust_git_root(true))?,
            projects_trust_override(&cwd)
        );
        let pinned = codex_cwd_trust_keys(&root)?;
        assert_eq!(
            server_trust(config.trust_keys(pinned.clone()))?,
            projects_trust_override_for_keys(&pinned)
        );
        assert!(server_trust(config.trust_keys(vec![])).is_err());

        #[cfg(feature = "test-support")]
        for (launch, keys) in [
            (
                resume(Launch::new("fixture"), &cwd, "ws://host", "t", None)?,
                &local,
            ),
            (
                resume_with_trust(
                    Launch::new("fixture"),
                    &cwd,
                    "ws://host",
                    "t",
                    None,
                    &pinned,
                )?,
                &pinned,
            ),
        ] {
            let expected = projects_trust_override_for_keys(keys);
            assert!(
                launch
                    .arguments()
                    .iter()
                    .any(|arg| arg == expected.as_str())
            );
        }
        Ok(())
    }

    #[test]
    fn trust_override_round_trips_dots_spaces_quotes_and_windows_verbatim_paths() {
        for (input, expected_clean) in [
            (r"/work/.agentamer/sub dir", r"/work/.agentamer/sub dir"),
            (
                r#"/work/with "quotes"/.agentamer"#,
                r#"/work/with "quotes"/.agentamer"#,
            ),
            (
                r#"\\?\C:\Users\alice\my "repo"\.agentamer"#,
                r#"C:\Users\alice\my "repo"\.agentamer"#,
            ),
            (
                r"\\?\UNC\fileserver\share\.agentamer\team space",
                r"\\fileserver\share\.agentamer\team space",
            ),
        ] {
            let plain = strip_verbatim_path(Path::new(input));
            assert_eq!(plain, Path::new(expected_clean));
            let override_arg = projects_trust_override_for_keys(&[plain.to_str().unwrap().into()]);
            let parsed = parse_projects_override(&override_arg);
            assert_eq!(
                parsed.get(expected_clean).map(String::as_str),
                Some("trusted")
            );
            assert_eq!(
                app_server_args("deadbeef", override_arg)
                    .iter()
                    .filter(|arg| arg.as_str() == "-c")
                    .count(),
                1,
                "must pass exactly one -c projects={{...}} flag"
            );
        }
    }

    #[test]
    fn trust_override_includes_git_root_and_deduplicates_identical_keys() {
        let dir = tempfile::tempdir().unwrap();
        let base = canonical_plain_path(dir.path());
        let repo = base.join("my repo").join(".agentamer.wt");
        let nested = repo.join("crates").join("sub dir.v2");
        std::fs::create_dir_all(&nested).unwrap();
        // Worktree-style .git file (also covers .git directory).
        std::fs::write(repo.join(".git"), "gitdir: /somewhere/else\n").unwrap();

        let canonical_repo = canonical_plain_path(&repo);
        let canonical_nested = canonical_plain_path(&nested);

        // Inside nested dir: includes nested cwd and git root without duplicates.
        let nested_keys = codex_trust_keys(&nested);
        assert_eq!(
            nested_keys,
            vec![
                canonical_nested.to_string_lossy().into_owned(),
                canonical_repo.to_string_lossy().into_owned(),
            ]
        );
        let parsed = parse_projects_override(&projects_trust_override(&nested));
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed
                .get(canonical_nested.to_string_lossy().as_ref())
                .map(String::as_str),
            Some("trusted")
        );
        assert_eq!(
            parsed
                .get(canonical_repo.to_string_lossy().as_ref())
                .map(String::as_str),
            Some("trusted")
        );

        // At repo root directly: canonical cwd == git root -> deduplicated to 1 key.
        let root_keys = codex_trust_keys(&canonical_repo);
        assert_eq!(
            root_keys,
            vec![canonical_repo.to_string_lossy().into_owned()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn trust_override_includes_both_symlink_and_canonical_real_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real repo").join(".agentamer");
        std::fs::create_dir_all(real.join(".git")).unwrap();
        let link = dir.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let canonical_real = canonical_plain_path(&real);
        let keys = codex_trust_keys(&link);
        assert_eq!(
            keys,
            vec![
                canonical_real.to_string_lossy().into_owned(),
                link.to_string_lossy().into_owned(),
            ]
        );
        let parsed = parse_projects_override(&projects_trust_override(&link));
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed
                .get(canonical_real.to_string_lossy().as_ref())
                .map(String::as_str),
            Some("trusted")
        );
        assert_eq!(
            parsed
                .get(link.to_string_lossy().as_ref())
                .map(String::as_str),
            Some("trusted")
        );
    }

    #[cfg(unix)]
    fn write_fake_server(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join(name);
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(unix)]
    async fn wait_for_pid_file(path: &Path) -> u32 {
        for _ in 0..50 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("timed out waiting for pid file {}", path.display());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_group_terminates_server_and_descendants_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("child.pid");
        let script = write_fake_server(
            dir.path(),
            "fake-codex",
            "#!/bin/sh\nsleep 60 &\nprintf '%s\\n' \"$!\" > \"$FAKE_CODEX_PIDFILE\"\necho 'listening on: ws://127.0.0.1:45701' >&2\nexec sleep 60\n",
        );
        let mut config = SessionConfig::default();
        config.env("FAKE_CODEX_PIDFILE", &pidfile);

        let mut server = Server::start_with_config(
            &script,
            dir.path(),
            "deadbeef",
            Duration::from_secs(5),
            &config,
        )
        .await
        .unwrap();
        assert_eq!(server.address.port(), 45_701);

        let child_pid = wait_for_pid_file(&pidfile).await;
        let grandchild = BoundProcess::capture(inspect(child_pid).unwrap().identity).unwrap();
        assert_eq!(server.owner.liveness(), Some(true));
        assert_eq!(grandchild.liveness(), Some(true));

        server.stop_group().await.unwrap();
        // Idempotent after the leader has been reaped.
        server.stop_group().await.unwrap();

        assert_eq!(server.owner.liveness(), Some(false));
        for _ in 0..50 {
            if grandchild.liveness() == Some(false) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(grandchild.liveness(), Some(false));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_timeout_cleans_up_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("child.pid");
        let script = write_fake_server(
            dir.path(),
            "fake-codex-hang",
            "#!/bin/sh\nsleep 60 &\nprintf '%s\\n' \"$!\" > \"$FAKE_CODEX_PIDFILE\"\nexec sleep 60\n",
        );
        let mut config = SessionConfig::default();
        config.env("FAKE_CODEX_PIDFILE", &pidfile);

        let result = Server::start_with_config(
            &script,
            dir.path(),
            "deadbeef",
            Duration::from_millis(300),
            &config,
        )
        .await;
        assert!(result.is_err());

        let child_pid = wait_for_pid_file(&pidfile).await;
        for _ in 0..50 {
            if inspect(child_pid).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("grandchild {child_pid} survived startup timeout cleanup");
    }
}
