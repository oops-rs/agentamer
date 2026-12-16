//! Bounded UTF-8 workspace I/O for explicitly enabled host callbacks.
use super::{HostAction, rpc::RpcError, terminal::Terminals};
use serde_json::{Value, json};
#[cfg(unix)]
use std::fs::File;
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
};

const FILE_LIMIT: usize = 512 * 1024;

fn denied() -> RpcError {
    RpcError::new(-32002, "workspace path or file unavailable")
}
fn invalid() -> RpcError {
    RpcError::invalid_params("invalid file parameters")
}

// Keep handles alive across the decision to prevent inode reuse. No file
// contents are read and no directory is created before the host approves.
pub(super) struct Target {
    #[cfg(unix)]
    anchor: File,
    #[cfg(unix)]
    missing: PathBuf,
    #[cfg(unix)]
    executable: Option<File>,
    executable_modified: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

#[cfg(unix)]
fn same(a: &File, b: &File) -> Result<(), RpcError> {
    use std::os::unix::fs::MetadataExt;
    let key = |f: &File| {
        f.metadata()
            .map(|m| (m.dev(), m.ino()))
            .map_err(|_| denied())
    };
    if key(a)? != key(b)? {
        return Err(denied());
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Workspace {
    root: Option<PathBuf>,
    requested: PathBuf,
    #[cfg(unix)]
    dir: Option<std::sync::Arc<File>>,
}

impl Workspace {
    pub(super) fn new(path: &Path) -> Self {
        let root = path.canonicalize().ok().filter(|p| p.is_dir());
        #[cfg(unix)]
        let dir = root.as_ref().and_then(|p| {
            use rustix::fs::{Mode, OFlags, open};
            open(
                p,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()
            .map(File::from)
            .map(std::sync::Arc::new)
        });
        Self {
            root,
            requested: path.to_path_buf(),
            #[cfg(unix)]
            dir,
        }
    }

    fn relative(&self, raw: &str) -> Result<PathBuf, RpcError> {
        let root = self.root.as_ref().ok_or_else(denied)?;
        if raw.is_empty() || raw.len() > 8192 || raw.contains('\0') {
            return Err(invalid());
        }
        let path = Path::new(raw);
        let rel = if path.is_absolute() {
            path.strip_prefix(root)
                .or_else(|_| path.strip_prefix(&self.requested))
                .map_err(|_| denied())?
        } else {
            path
        };
        let mut clean = PathBuf::new();
        for component in rel.components() {
            match component {
                Component::CurDir => continue,
                Component::Normal(s) => {
                    #[cfg(windows)]
                    if s.to_string_lossy().contains(':')
                        || s.to_string_lossy().ends_with([' ', '.'])
                    {
                        return Err(denied());
                    }
                    clean.push(s)
                }
                _ => return Err(denied()),
            }
        }
        if clean.components().count() > 128 {
            return Err(invalid());
        }
        Ok(clean)
    }

    pub(super) fn cwd(&self, value: Option<&Value>) -> Result<PathBuf, RpcError> {
        let rel = match value {
            None => PathBuf::new(),
            Some(v) => self.relative(v.as_str().ok_or_else(invalid)?)?,
        };
        let root = self.root.as_ref().ok_or_else(denied)?;
        let dir = root.join(rel);
        let real = dir.canonicalize().map_err(|_| denied())?;
        if !real.starts_with(root) || !real.is_dir() {
            return Err(denied());
        }
        Ok(real)
    }

    pub(super) fn root(&self) -> Result<&Path, RpcError> {
        #[cfg(unix)]
        if self.dir.is_none() {
            return Err(denied());
        }
        self.root.as_deref().ok_or_else(denied)
    }

    pub(super) fn prepare(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<(HostAction, Target), RpcError> {
        let action = if method == "terminal/create" {
            Terminals::prepare(params, self)?
        } else {
            let rel = self.relative(params["path"].as_str().ok_or_else(invalid)?)?;
            if rel.file_name().is_none() {
                return Err(invalid());
            }
            let path = self.root()?.join(rel);
            let number = |key: &str| {
                params
                    .get(key)
                    .map(|value| {
                        value
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or_else(invalid)
                    })
                    .transpose()
            };
            match method {
                "fs/read_text_file" => {
                    let line = number("line")?.unwrap_or(1);
                    if line == 0 {
                        return Err(invalid());
                    }
                    HostAction::Read {
                        path,
                        line,
                        limit: number("limit")?,
                    }
                }
                "fs/write_text_file" if cfg!(unix) => HostAction::Write {
                    path,
                    content: params["content"]
                        .as_str()
                        .filter(|s| s.len() <= FILE_LIMIT)
                        .ok_or_else(invalid)?
                        .to_owned(),
                },
                _ => return Err(denied()),
            }
        };
        let target = self.inspect(&action, false)?;
        Ok((action, target))
    }

    #[cfg(unix)]
    fn inspect(&self, action: &HostAction, executing: bool) -> Result<Target, RpcError> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::os::unix::fs::MetadataExt;
        let root = self.root()?;
        let pinned = self.dir.as_ref().ok_or_else(denied)?;
        let mut anchor = File::from(
            rustix::fs::open(
                root,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
                Mode::empty(),
            )
            .map_err(|_| denied())?,
        );
        same(&anchor, pinned)?;
        let (path, executable) = match action {
            HostAction::Read { path, .. } | HostAction::Write { path, .. } => (path, None),
            HostAction::Terminal { command, cwd, .. } => {
                if !std::fs::symlink_metadata(command)
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
                {
                    return Err(denied());
                }
                let file = File::from(
                    rustix::fs::open(
                        command.as_str(),
                        OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::RDONLY | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(|_| denied())?,
                );
                if !file
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
                {
                    return Err(denied());
                }
                (cwd, Some(file))
            }
        };
        let rel = path.strip_prefix(root).map_err(|_| denied())?;
        let write = matches!(action, HostAction::Write { .. });
        let mut missing = PathBuf::new();
        let mut parts = rel.iter().peekable();
        while let Some(part) = parts.next() {
            let leaf = parts.peek().is_none() && executable.is_none();
            let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
            let mode = if !leaf {
                OFlags::DIRECTORY | OFlags::RDONLY
            } else if write && executing {
                OFlags::WRONLY
            } else {
                OFlags::RDONLY
            };
            // Reject special files before opening as well as checking the
            // resulting handle. A pending request must not touch a device.
            if leaf {
                use rustix::fs::{AtFlags, FileType, statat};
                match statat(&anchor, part, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(m)
                        if FileType::from_raw_mode(m.st_mode) == FileType::RegularFile
                            && m.st_nlink == 1 => {}
                    Err(rustix::io::Errno::NOENT) if write => {
                        missing.push(part);
                        break;
                    }
                    _ => return Err(denied()),
                }
            }
            match openat(&anchor, part, flags | mode, Mode::empty()) {
                Ok(fd) => anchor = File::from(fd),
                Err(rustix::io::Errno::NOENT) if write && !leaf => {
                    missing.push(part);
                    missing.extend(parts);
                    break;
                }
                Err(_) => return Err(denied()),
            }
            if leaf
                && !anchor
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.nlink() == 1)
            {
                return Err(denied());
            }
        }
        Ok(Target {
            anchor,
            missing,
            executable_modified: executable
                .as_ref()
                .map(|f| f.metadata().and_then(|m| m.modified()))
                .transpose()
                .map_err(|_| denied())?,
            executable,
        })
    }

    #[cfg(not(unix))]
    fn inspect(&self, action: &HostAction, _: bool) -> Result<Target, RpcError> {
        let path = match action {
            HostAction::Read { path, .. } => path,
            HostAction::Terminal { cwd, .. } => cwd,
            HostAction::Write { .. } => return Err(denied()),
        };
        let real = path.canonicalize().map_err(|_| denied())?;
        if &real != path
            || !real.starts_with(self.root()?)
            || (matches!(action, HostAction::Read { .. }) && !real.is_file())
        {
            return Err(denied());
        }
        let created = real
            .metadata()
            .and_then(|m| m.created())
            .map_err(|_| denied())?;
        let executable_modified = match action {
            HostAction::Terminal { command, .. } => Some(
                std::fs::metadata(command)
                    .and_then(|m| m.modified())
                    .map_err(|_| denied())?,
            ),
            _ => None,
        };
        Ok(Target {
            created,
            executable_modified,
        })
    }

    fn revalidate(&self, action: &HostAction, target: &Target) -> Result<Target, RpcError> {
        let current = self.inspect(action, true)?;
        if current.executable_modified != target.executable_modified {
            return Err(denied());
        }
        #[cfg(unix)]
        {
            same(&current.anchor, &target.anchor)?;
            if current.missing != target.missing {
                return Err(denied());
            }
            if let (Some(old), Some(new)) = (&target.executable, &current.executable) {
                same(old, new)?;
            }
        }
        #[cfg(not(unix))]
        if current.created != target.created {
            return Err(denied());
        }
        Ok(current)
    }

    fn file(action: HostAction, current: Target) -> Result<Value, RpcError> {
        match action {
            HostAction::Read {
                path: _,
                line,
                limit,
            } => {
                #[cfg(unix)]
                let file = current.anchor;
                #[cfg(not(unix))]
                let file = {
                    let HostAction::Read { ref path, .. } = action else {
                        return Err(invalid());
                    };
                    let mut options = std::fs::OpenOptions::new();
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::OpenOptionsExt;
                        options.custom_flags(0x0020_0000);
                    }
                    let file = options.read(true).open(path).map_err(|_| denied())?;
                    let meta = file.metadata().map_err(|_| denied())?;
                    if !meta.is_file() || meta.created().ok() != Some(current.created) {
                        return Err(denied());
                    }
                    file
                };
                let mut text = String::new();
                file.take(FILE_LIMIT as u64 + 1)
                    .read_to_string(&mut text)
                    .map_err(|_| denied())?;
                if text.len() > FILE_LIMIT {
                    return Err(denied());
                }
                let content: String = text
                    .split_inclusive('\n')
                    .skip(line - 1)
                    .take(limit.unwrap_or(usize::MAX))
                    .collect();
                Ok(json!({"content":content}))
            }
            #[cfg(unix)]
            HostAction::Write { content, .. } => {
                use rustix::fs::{Mode, OFlags, mkdirat, openat};
                use std::io::Write;
                let mut file = current.anchor;
                if !current.missing.as_os_str().is_empty() {
                    let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
                    for part in current.missing.parent().ok_or_else(invalid)?.iter() {
                        mkdirat(&file, part, Mode::RWXU).map_err(|_| denied())?;
                        file = File::from(
                            openat(
                                &file,
                                part,
                                flags | OFlags::RDONLY | OFlags::DIRECTORY,
                                Mode::empty(),
                            )
                            .map_err(|_| denied())?,
                        );
                    }
                    file = File::from(
                        openat(
                            &file,
                            current.missing.file_name().ok_or_else(invalid)?,
                            flags | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                            Mode::RUSR | Mode::WUSR,
                        )
                        .map_err(|_| denied())?,
                    );
                }
                file.set_len(0)
                    .and_then(|()| file.write_all(content.as_bytes()))
                    .map_err(|_| denied())?;
                Ok(Value::Null)
            }
            #[cfg(not(unix))]
            HostAction::Write { .. } => Err(denied()),
            HostAction::Terminal { .. } => Err(invalid()),
        }
    }

    pub(super) async fn execute(
        &self,
        action: HostAction,
        target: Target,
        terminals: &Terminals,
    ) -> Result<Value, RpcError> {
        let workspace = self.clone();
        if matches!(action, HostAction::Terminal { .. }) {
            // Keep spawn on the actor, so a cancelled blocking job cannot
            // launch a process after the owner has released its terminal map.
            let (action, _pins) = tokio::task::spawn_blocking(move || {
                let checked = workspace.revalidate(&action, &target)?;
                Ok::<_, RpcError>((action, checked))
            })
            .await
            .map_err(|_| denied())??;
            return terminals.launch(action);
        }
        tokio::task::spawn_blocking(move || {
            let current = workspace.revalidate(&action, &target)?;
            Self::file(action, current)
        })
        .await
        .map_err(|_| denied())?
    }
}
#[cfg(test)]
mod tests {
    impl Workspace {
        async fn read(&self, p: &Value) -> Result<Value, RpcError> {
            let (a, t) = self.prepare("fs/read_text_file", p)?;
            self.execute(a, t, &Terminals::default()).await
        }
        #[cfg(unix)]
        async fn write(&self, p: &Value) -> Result<Value, RpcError> {
            let (a, t) = self.prepare("fs/write_text_file", p)?;
            self.execute(a, t, &Terminals::default()).await
        }
    }
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn lines_encoding_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let w = Workspace::new(dir.path());

        let path = dir.path().canonicalize().unwrap().join("text");
        fs::write(&path, "a\r\n二\nend").unwrap();
        let reply = w
            .read(&json!({"path":path,"line":2,"limit":1}))
            .await
            .unwrap();
        assert_eq!(reply["content"], "二\n");
        for value in [
            json!({"path":"text","line":0}),
            json!({"path":"text","limit":-1}),
            json!({"path":"../text"}),
            json!({"path":"missing"}),
        ] {
            assert!(w.read(&value).await.is_err());
        }
        fs::write(&path, [255]).unwrap();
        assert!(w.read(&json!({"path":"text"})).await.is_err());
        fs::write(&path, vec![0; FILE_LIMIT + 1]).unwrap();
        assert!(w.read(&json!({"path":"text"})).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_and_replaced_parent_cannot_redirect_writes() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let w = Workspace::new(dir.path());

        let write = json!({"path":"sub/text","content":"ok"});
        w.write(&write).await.unwrap();
        assert_eq!(w.read(&write).await.unwrap()["content"], "ok");
        let sub = dir.path().join("sub");
        fs::rename(&sub, dir.path().join("old")).unwrap();
        symlink(outside.path(), sub).unwrap();
        assert!(w.write(&write).await.is_err());
        let external = outside.path().join("text");
        symlink(&external, dir.path().join("alias")).unwrap();
        let request = json!({"path":"alias","content":"no"});
        assert!(w.write(&request).await.is_err());
        assert!(!external.exists());
        fs::write(&external, "safe").unwrap();
        fs::hard_link(&external, dir.path().join("hard")).unwrap();
        assert!(
            w.write(&json!({"path":"hard","content":"no"}))
                .await
                .is_err()
        );
        assert_eq!(fs::read_to_string(&external).unwrap(), "safe");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approvals_are_invalid_after_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path());
        let terminals = Terminals::default();
        let path = dir.path().join("target");
        let params = json!({"path":"target","content":"replacement"});
        for existed in [false, true] {
            let (action, target) = workspace.prepare("fs/write_text_file", &params).unwrap();
            assert_eq!(path.exists(), existed);
            if existed {
                fs::remove_file(&path).unwrap();
            }
            fs::write(&path, "protected").unwrap();
            assert!(workspace.execute(action, target, &terminals).await.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "protected");
        }
        let (action, target) = workspace.prepare("fs/read_text_file", &params).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "different").unwrap();
        assert!(workspace.execute(action, target, &terminals).await.is_err());

        let cwd = dir.path().join("sub");
        let _ = workspace
            .prepare(
                "fs/write_text_file",
                &json!({"path":"sub/new","content":"test"}),
            )
            .unwrap();
        assert!(!cwd.exists());
        fs::create_dir(&cwd).unwrap();
        let (action, target) = workspace
            .prepare("terminal/create", &json!({"command":"true","cwd":"sub"}))
            .unwrap();
        fs::remove_dir(&cwd).unwrap();
        fs::create_dir(&cwd).unwrap();
        assert!(workspace.execute(action, target, &terminals).await.is_err());
    }
}
