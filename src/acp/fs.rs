//! Bounded UTF-8 workspace I/O for explicitly enabled host callbacks.
use super::{permission::Policy, rpc::RpcError};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const FILE_LIMIT: usize = 512 * 1024;

fn denied() -> RpcError {
    RpcError::new(-32002, "workspace path or file unavailable")
}
fn invalid() -> RpcError {
    RpcError::invalid_params("invalid file parameters")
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

    #[cfg(unix)]
    fn file(&self, rel: &Path, write: bool) -> Result<File, RpcError> {
        use rustix::fs::{Mode, OFlags, mkdirat, openat};
        use std::os::unix::fs::MetadataExt;
        let mut dir = self
            .dir
            .as_ref()
            .ok_or_else(denied)?
            .try_clone()
            .map_err(|_| denied())?;
        let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        for part in rel.parent().ok_or_else(invalid)?.iter() {
            if write
                && let Err(e) = mkdirat(&dir, part, Mode::RWXU)
                && e != rustix::io::Errno::EXIST
            {
                return Err(denied());
            }
            dir = File::from(
                openat(
                    &dir,
                    part,
                    flags | OFlags::RDONLY | OFlags::DIRECTORY,
                    Mode::empty(),
                )
                .map_err(|_| denied())?,
            );
        }
        let access = if write {
            OFlags::WRONLY | OFlags::CREATE
        } else {
            OFlags::RDONLY
        };
        let file = File::from(
            openat(
                &dir,
                rel.file_name().ok_or_else(invalid)?,
                flags | access,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| denied())?,
        );
        let meta = file.metadata().map_err(|_| denied())?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(denied());
        }
        Ok(file)
    }

    #[cfg(not(unix))]
    fn file(&self, rel: &Path, write: bool) -> Result<File, RpcError> {
        // Canonical paths alone cannot exclude concurrent junction substitution.
        // Refuse mutations without descriptor-relative confinement.
        if write {
            return Err(denied());
        }
        let root = self.root.as_ref().ok_or_else(denied)?;
        let path = root.join(rel).canonicalize().map_err(|_| denied())?;
        if !path.starts_with(root) || !path.is_file() {
            return Err(denied());
        }
        let mut options = std::fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options.read(true).open(&path).map_err(|_| denied())?;
        if !file.metadata().is_ok_and(|m| m.is_file())
            || path.canonicalize().ok().as_ref() != Some(&path)
        {
            return Err(denied());
        }
        Ok(file)
    }

    pub(super) async fn read(&self, params: &Value, _policy: &Policy) -> Result<Value, RpcError> {
        let path = self.relative(params["path"].as_str().ok_or_else(invalid)?)?;
        let number = |key: &str, default: usize| match params.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(invalid),
        };
        let skip = number("line", 1)?.checked_sub(1).ok_or_else(invalid)?;
        let take = number("limit", usize::MAX)?;
        let workspace = self.clone();
        tokio::task::spawn_blocking(move || {
            let file = workspace.file(&path, false)?;
            let mut text = String::new();
            file.take(FILE_LIMIT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| denied())?;
            if text.len() > FILE_LIMIT {
                return Err(denied());
            }
            let content: String = text.split_inclusive('\n').skip(skip).take(take).collect();
            Ok(json!({"content":content}))
        })
        .await
        .map_err(|_| denied())?
    }

    pub(super) async fn write(&self, params: &Value, policy: &Policy) -> Result<Value, RpcError> {
        if !policy.may_write() {
            return Err(RpcError::new(-32003, "file writes disabled"));
        }
        let path = self.relative(params["path"].as_str().ok_or_else(invalid)?)?;
        let content = params["content"]
            .as_str()
            .filter(|s| s.len() <= FILE_LIMIT)
            .ok_or_else(invalid)?
            .to_owned();
        let workspace = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut f = workspace.file(&path, true)?;
            f.set_len(0)
                .and_then(|()| f.write_all(content.as_bytes()))
                .map_err(|_| denied())?;
            Ok(Value::Null)
        })
        .await
        .map_err(|_| denied())?
    }
}

#[cfg(test)]
mod tests {
    use super::super::permission::PermissionMode;
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn lines_encoding_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let w = Workspace::new(dir.path());
        let p = Policy::new(PermissionMode::ReadOnly);
        let path = dir.path().canonicalize().unwrap().join("text");
        fs::write(&path, "a\r\n二\nend").unwrap();
        let reply = w
            .read(&json!({"path":path,"line":2,"limit":1}), &p)
            .await
            .unwrap();
        assert_eq!(reply["content"], "二\n");
        for value in [
            json!({"path":"text","line":0}),
            json!({"path":"text","limit":-1}),
            json!({"path":"../text"}),
            json!({"path":"missing"}),
        ] {
            assert!(w.read(&value, &p).await.is_err());
        }
        assert!(
            w.write(&json!({"path":"text","content":"no"}), &p)
                .await
                .is_err()
        );
        fs::write(&path, [255]).unwrap();
        assert!(w.read(&json!({"path":"text"}), &p).await.is_err());
        fs::write(&path, vec![0; FILE_LIMIT + 1]).unwrap();
        assert!(w.read(&json!({"path":"text"}), &p).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_and_replaced_parent_cannot_redirect_writes() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let w = Workspace::new(dir.path());
        let p = Policy::new(PermissionMode::AllowAll);
        let write = json!({"path":"sub/text","content":"ok"});
        w.write(&write, &p).await.unwrap();
        assert_eq!(w.read(&write, &p).await.unwrap()["content"], "ok");
        let sub = dir.path().join("sub");
        fs::rename(&sub, dir.path().join("old")).unwrap();
        symlink(outside.path(), sub).unwrap();
        assert!(w.write(&write, &p).await.is_err());
        let external = outside.path().join("text");
        symlink(&external, dir.path().join("alias")).unwrap();
        let request = json!({"path":"alias","content":"no"});
        assert!(w.write(&request, &p).await.is_err());
        assert!(!external.exists());
        fs::write(&external, "safe").unwrap();
        fs::hard_link(&external, dir.path().join("hard")).unwrap();
        assert!(
            w.write(&json!({"path":"hard","content":"no"}), &p)
                .await
                .is_err()
        );
        assert_eq!(fs::read_to_string(&external).unwrap(), "safe");
    }
}
