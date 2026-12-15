//! Process instance data supplied by the kernel.

use std::io;
use std::path::{Path, PathBuf};

/// Whether two executable paths name the same binary. On Windows,
/// `QueryFullProcessImageNameW` returns plain drive paths (`C:\...`) while
/// `Path::canonicalize` returns verbatim paths (`\\?\C:\...`) and paths are
/// case-insensitive.
pub fn same_executable(actual: &Path, expected: &Path) -> bool {
    #[cfg(windows)]
    {
        same_windows_executable(actual, expected)
    }
    #[cfg(not(windows))]
    {
        actual == expected
    }
}

#[cfg(any(windows, test))]
fn same_windows_executable(actual: &Path, expected: &Path) -> bool {
    let normalize = |path: &Path| {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let plain = {
            #[cfg(windows)]
            let path = crate::win::without_verbatim(&resolved);
            #[cfg(not(windows))]
            let path = resolved;
            path
        }
        .to_string_lossy()
        .replace('/', "\\");
        if let Some(unc) = plain.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(disk) = plain.strip_prefix(r"\\?\") {
            disk.to_owned()
        } else {
            plain
        }
    };
    normalize(actual).eq_ignore_ascii_case(&normalize(expected))
}

/// Whether a kernel-reported process name belongs to `runtime` (for example
/// `"codex"` or the official Windows target-triple binary name
/// `"codex-x86_64-pc-windows-msvc"` that `winget` symlinks from `codex.exe`).
pub fn matches_runtime_name(process_name: &str, runtime: &str) -> bool {
    #[cfg(windows)]
    {
        process_name == runtime || matches_windows_runtime_name(process_name, runtime)
    }
    #[cfg(not(windows))]
    {
        process_name == runtime
    }
}

#[cfg(any(windows, test))]
fn matches_windows_runtime_name(process_name: &str, runtime: &str) -> bool {
    let name = process_name
        .strip_suffix(".exe")
        .or_else(|| process_name.strip_suffix(".EXE"))
        .unwrap_or(process_name);
    if name.eq_ignore_ascii_case(runtime) {
        return true;
    }
    runtime.eq_ignore_ascii_case("codex")
        && (name.eq_ignore_ascii_case("codex-x86_64-pc-windows-msvc")
            || name.eq_ignore_ascii_case("codex-aarch64-pc-windows-msvc"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub birth: u64,
}

/// A persisted process instance. PID and start identity are scoped to one boot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BoundProcess {
    boot: String,
    pub pid: u32,
    birth: u64,
}

/// This boot's kernel identity, which scopes a PID and its start identity.
pub fn boot_id() -> io::Result<String> {
    #[cfg(target_os = "macos")]
    let boot = mac_boot_id()?;
    #[cfg(target_os = "linux")]
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned();
    #[cfg(windows)]
    let boot = crate::win::boot_id()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let boot = String::new();
    if boot.is_empty() {
        return Err(io::Error::other("kernel boot identity is unavailable"));
    }
    Ok(boot)
}

impl BoundProcess {
    pub fn capture(process: ProcessIdentity) -> io::Result<Self> {
        Ok(Self {
            boot: boot_id()?,
            pid: process.pid,
            birth: process.birth,
        })
    }

    #[cfg(all(unix, any(test, feature = "test-support")))]
    pub fn from_parts(boot: &str, pid: u32, birth: u64) -> Self {
        Self {
            boot: boot.into(),
            pid,
            birth,
        }
    }

    /// Whether this process instance still runs: `Some(false)` only on
    /// proof it ended (another boot, its PID gone or reused by a process
    /// born later), `None` when that cannot be told now (the boot identity
    /// or the process could not be read), which a caller must not take
    /// for an ended process.
    pub fn liveness(&self) -> Option<bool> {
        self.liveness_given(boot_id(), || {
            inspect(self.pid).map(|process| process.identity)
        })
    }

    fn liveness_given(
        &self,
        boot: io::Result<String>,
        process: impl FnOnce() -> io::Result<ProcessIdentity>,
    ) -> Option<bool> {
        if boot.ok()? != self.boot {
            return Some(false);
        }
        match process() {
            Ok(current) => Some(current.pid == self.pid && current.birth == self.birth),
            Err(_) if !pid_alive(self.pid) => Some(false),
            Err(_) => None,
        }
    }

    pub fn live(&self) -> bool {
        inspect(self.pid)
            .ok()
            .and_then(|process| Self::capture(process.identity).ok())
            .is_some_and(|current| current == *self)
    }

    pub fn contains(&self, caller: u32, limit: usize) -> bool {
        self.live()
            && (caller == self.pid
                || ancestors(caller, limit).is_ok_and(|ancestors| {
                    ancestors.contains(&ProcessIdentity {
                        pid: self.pid,
                        birth: self.birth,
                    })
                }))
    }
}

/// Direct children observed between two checks of the process identity.
/// This is a snapshot, not a guarantee against concurrent forks or exits.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildState {
    /// The bound process was live and no children were found.
    Childless,
    /// At least this many direct children were observed (including possible
    /// children whose birth could not be checked on Windows).
    HasChildren(usize),
    /// The bound process exited or the machine rebooted.
    Exited,
    /// A different process now occupies the PID.
    Reused,
    /// Child enumeration is unavailable on this platform.
    Unsupported,
    /// Identity or enumeration could not be verified. Never assume childless.
    ObservationFailed(io::ErrorKind),
}

impl BoundProcess {
    /// Observe direct children, checking boot and process identity on both sides.
    pub fn children_state(&self) -> ChildState {
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        return self.children_given(inspect, count_children);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        ChildState::Unsupported
    }

    /// True only for a verified live process observed without children.
    pub fn childless(&self) -> bool {
        matches!(self.children_state(), ChildState::Childless)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    fn children_given(
        &self,
        inspect: impl Fn(u32) -> io::Result<Process>,
        enumerate: impl FnOnce(&Self) -> io::Result<usize>,
    ) -> ChildState {
        use ChildState::*;
        let check = || {
            match boot_id() {
                Err(e) => return Err(ObservationFailed(e.kind())),
                Ok(boot) if boot != self.boot => return Err(Exited),
                Ok(_) => {}
            }
            match inspect(self.pid) {
                Ok(process) if process.identity.birth != self.birth => Err(Reused),
                Err(_) if !pid_alive(self.pid) => Err(Exited),
                Err(e) => Err(ObservationFailed(e.kind())),
                Ok(_) => Ok(()),
            }
        };
        if let Err(state) = check() {
            return state;
        }
        // Even a failed read may be explained by the parent disappearing.
        let count = enumerate(self);
        if let Err(state) = check() {
            return state;
        }
        match count {
            Ok(0) => Childless,
            Ok(n) => HasChildren(n),
            Err(e) => ObservationFailed(e.kind()),
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn count_children(parent: &BoundProcess) -> io::Result<usize> {
    let pid = parent.pid as libc::pid_t; // validated by inspect
    let list = |buffer: &mut [libc::pid_t]| -> io::Result<usize> {
        let bytes =
            i32::try_from(std::mem::size_of_val(buffer)).map_err(|_| io::ErrorKind::InvalidData)?;
        let ptr = if buffer.is_empty() {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        // SAFETY: null with zero bytes requests a size estimate, otherwise the
        // slice holds the entire writable byte range. errno is thread-local.
        let count = unsafe {
            *libc::__error() = 0;
            let n = libc::proc_listchildpids(pid, ptr, bytes);
            if n < 0 || (n == 0 && *libc::__error() != 0) {
                return Err(io::Error::last_os_error());
            }
            n as usize
        };
        Ok(count)
    };
    let mut capacity = list(&mut [])? + 1;
    loop {
        let mut children = vec![0; capacity];
        let n = list(&mut children)?;
        if n < capacity {
            return Ok(children[..n].iter().filter(|&&child| child != pid).count());
        }
        // A full buffer may be truncated if a child appeared during the call.
        capacity = n * 2;
    }
}

#[cfg(target_os = "linux")]
fn count_children(parent: &BoundProcess) -> io::Result<usize> {
    let tasks = PathBuf::from(format!("/proc/{}/task", parent.pid));
    scan_tasks(
        parent.pid,
        || {
            std::fs::read_dir(&tasks)?
                .map(|entry| {
                    entry?
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse().ok())
                        .ok_or_else(|| io::ErrorKind::InvalidData.into())
                })
                .collect()
        },
        |tid| std::fs::read_to_string(tasks.join(tid.to_string()).join("children")),
    )
}

// A dying thread can reparent its children to an already scanned sibling.
// Discard the entire sample on churn, including any partial counts.
#[cfg(any(target_os = "linux", test))]
fn scan_tasks(
    parent: u32,
    mut list: impl FnMut() -> io::Result<Vec<u32>>,
    mut read: impl FnMut(u32) -> io::Result<String>,
) -> io::Result<usize> {
    let mut tids = || -> io::Result<Vec<u32>> {
        let mut ids = list()?;
        if ids.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        ids.sort_unstable();
        Ok(ids)
    };
    let mut sample = || -> io::Result<Option<usize>> {
        let before = tids()?;
        let mut children = std::collections::HashSet::new();
        for &tid in &before {
            for entry in read(tid)?.split_ascii_whitespace() {
                let pid = entry
                    .parse::<u32>()
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                if pid != parent {
                    children.insert(pid);
                }
            }
        }
        Ok((before == tids()?).then_some(children.len()))
    };
    for _ in 0..3 {
        match sample() {
            Ok(Some(n)) => return Ok(n),
            Ok(None) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("could not obtain stable thread list"))
}

#[cfg(windows)]
fn count_children(parent: &BoundProcess) -> io::Result<usize> {
    Ok(crate::win::processes()?
        .into_iter()
        .filter(|entry| entry.parent == parent.pid && entry.pid != parent.pid)
        // An exited child remains in Toolhelp snapshots until its last handle
        // closes; `win::alive` returns false only on proven termination.
        .filter(|entry| crate::win::alive(entry.pid))
        // Windows preserves the recorded parent PID after its owner exits.
        // Exclude only proven stale entries, counting inaccessible ones.
        .filter(|entry| !matches!(crate::win::birth(entry.pid), Ok(birth) if birth < parent.birth))
        .count())
}

#[derive(Debug)]
pub struct Process {
    pub identity: ProcessIdentity,
    pub parent_pid: u32,
    pub parent_birth: Option<u64>,
    pub name: String,
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn inspect(pid: u32) -> io::Result<Process> {
    // PROC_PIDT_BSDINFOWITHUNIQID puts the BSD and process generation data in
    // one kernel snapshot. In particular p_puniqueid survives reparenting.
    const PROC_PIDT_BSDINFOWITHUNIQID: libc::c_int = 18;

    #[repr(C)]
    struct ProcessInfo {
        bsd: libc::proc_bsdinfo,
        executable_uuid: [u8; 16],
        unique_id: u64,
        original_parent_unique_id: u64,
        pid_version: i32,
        original_parent_pid_version: i32,
        reserved: [u64; 2],
    }

    // ProcessInfo matches the integer-only layout for this flavor.
    let info = unsafe { mac_info::<ProcessInfo>(pid, PROC_PIDT_BSDINFOWITHUNIQID) }?;
    let name = if info.bsd.pbi_name[0] == 0 {
        mac_path_bytes(info.bsd.pbi_comm)
    } else {
        mac_path_bytes(info.bsd.pbi_name)
    };
    Ok(Process {
        identity: ProcessIdentity {
            pid,
            birth: info.unique_id,
        },
        parent_pid: info.bsd.pbi_ppid,
        parent_birth: Some(info.original_parent_unique_id),
        name: String::from_utf8_lossy(&name).into_owned(),
    })
}

#[cfg(target_os = "linux")]
pub fn inspect(pid: u32) -> io::Result<Process> {
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    parse_proc_stat(pid, &stat)
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat(pid: u32, stat: &[u8]) -> io::Result<Process> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process stat");
    let start = stat
        .iter()
        .position(|byte| *byte == b'(')
        .ok_or_else(invalid)?;
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid)?;
    let name = stat.get(start + 1..end).ok_or_else(invalid)?;
    let fields = std::str::from_utf8(&stat[end + 1..]).map_err(|_| invalid())?;
    let mut fields = fields.split_ascii_whitespace();
    // After comm, read state (#3), ppid (#4), num_threads (#20) and starttime (#22).
    let state = fields.next().filter(|s| s.len() == 1).ok_or_else(invalid)?;
    let parent_pid = fields
        .next()
        .ok_or_else(invalid)?
        .parse::<u32>()
        .map_err(|_| invalid())?;
    let num_threads = fields
        .nth(15)
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let birth = fields
        .nth(1)
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;
    // pthread_exit can leave a zombie leader while other threads still run.
    match state {
        "Z" if num_threads != 1 => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "thread-group leader exited while threads remain",
            ));
        }
        "Z" | "X" | "x" => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "process has exited",
            ));
        }
        _ => {}
    }
    Ok(Process {
        identity: ProcessIdentity { pid, birth },
        parent_pid,
        parent_birth: None,
        name: String::from_utf8_lossy(name).into_owned(),
    })
}

/// Windows records a parent's pid and never reparents, so the recorded
/// pid may since belong to another process: a parent born after its child
/// is not its parent, and the chain ends there. The name is the image's
/// without `.exe`, as the runtimes are named on Unix (`codex`).
#[cfg(windows)]
pub fn inspect(pid: u32) -> io::Result<Process> {
    if !crate::win::alive(pid) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process has exited",
        ));
    }
    let birth = crate::win::birth(pid)?;
    let entry = crate::win::processes()?
        .into_iter()
        .find(|entry| entry.pid == pid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such process"))?;
    if !crate::win::alive(pid) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process has exited",
        ));
    }
    let parent_birth = crate::win::birth(entry.parent)
        .ok()
        .filter(|born| *born < birth);
    let name = entry
        .name
        .strip_suffix(".exe")
        .or_else(|| entry.name.strip_suffix(".EXE"))
        .unwrap_or(&entry.name)
        .to_owned();
    Ok(Process {
        identity: ProcessIdentity { pid, birth },
        parent_pid: if parent_birth.is_some() {
            entry.parent
        } else {
            0
        },
        parent_birth,
        name,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn inspect(_pid: u32) -> io::Result<Process> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process generations are unavailable",
    ))
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
unsafe fn mac_info<T>(pid: u32, flavor: libc::c_int) -> io::Result<T> {
    let pid = libc::pid_t::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid process ID"))?;
    let mut info = std::mem::MaybeUninit::<T>::uninit();
    let size = std::mem::size_of::<T>() as libc::c_int;
    // The caller supplies the kernel layout for this flavor. The buffer is
    // aligned and writable for the entire size passed to libproc.
    let written = unsafe { libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast(), size) };
    if written != size {
        return Err(if written == 0 {
            io::Error::last_os_error()
        } else {
            io::Error::new(io::ErrorKind::InvalidData, "unexpected process info layout")
        });
    }
    // The caller supplies an integer-only layout and all bytes were written.
    Ok(unsafe { info.assume_init() })
}

#[cfg(target_os = "macos")]
fn mac_path_bytes(chars: impl IntoIterator<Item = libc::c_char>) -> Vec<u8> {
    chars
        .into_iter()
        .take_while(|&ch| ch != 0)
        .map(|ch| ch as u8)
        .collect()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn executable(pid: u32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let pid = libc::pid_t::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid process ID"))?;
    let mut path = [0; 4096];
    let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if len <= 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = path.into_iter().take_while(|&byte| byte != 0).collect();
    Ok(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(target_os = "linux")]
pub fn executable(pid: u32) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
}

#[cfg(windows)]
pub fn executable(pid: u32) -> io::Result<PathBuf> {
    crate::win::executable(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn executable(_pid: u32) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process executable unavailable",
    ))
}

/// Process start time in whole Unix seconds, when available for display.
/// For identity checks use [`BoundProcess`] and the kernel birth identifier.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn started_at(pid: u32) -> Option<i64> {
    let info = unsafe { mac_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) }.ok()?;
    info.pbi_start_tvsec.try_into().ok()
}

#[cfg(not(target_os = "macos"))]
pub fn started_at(_pid: u32) -> Option<i64> {
    None
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn running_pids() -> Vec<u32> {
    let capacity = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) }.max(0) as usize;
    let mut pids = vec![0_i32; capacity + 64];
    let size = i32::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or_default();
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) }.max(0) as usize;
    pids.truncate(count);
    pids.into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 1)
        .collect()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn terminal_foreground(pid: u32) -> Option<bool> {
    let process = unsafe { mac_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) }.ok()?;
    let foreground = i32::try_from(process.e_tpgid)
        .ok()
        .filter(|pgid| *pgid > 0)?;
    let group = unsafe { libc::getpgid(i32::try_from(pid).ok()?) };
    (group > 0).then_some(group == foreground)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn terminal(pid: u32) -> Option<String> {
    use std::ffi::{CStr, c_char};
    unsafe extern "C" {
        fn devname_r(
            dev: libc::dev_t,
            kind: libc::mode_t,
            name: *mut c_char,
            len: i32,
        ) -> *mut c_char;
    }
    let info = unsafe { mac_info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) }.ok()?;
    let mut name = [0; 256];
    let kind = libc::mode_t::try_from(libc::S_IFCHR).ok()?;
    let result = unsafe { devname_r(info.e_tdev as libc::dev_t, kind, name.as_mut_ptr(), 256) };
    (!result.is_null()).then(|| {
        unsafe { CStr::from_ptr(result) }
            .to_string_lossy()
            .into_owned()
    })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn cwd(pid: u32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    // proc_vnodepathinfo is the integer-only layout for this kernel flavor.
    let info = unsafe { mac_info::<libc::proc_vnodepathinfo>(pid, libc::PROC_PIDVNODEPATHINFO) }?;
    let bytes = mac_path_bytes(info.pvi_cdir.vip_path.into_iter().flatten());
    Ok(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(target_os = "linux")]
pub fn cwd(pid: u32) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn cwd(_pid: u32) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process working directories are unavailable",
    ))
}

/// The pid of the process that started this one.
pub fn parent_id() -> u32 {
    #[cfg(unix)]
    return std::os::unix::process::parent_id();
    #[cfg(windows)]
    return crate::win::parent_id();
}

/// Whether the kernel refused to describe a process because another user
/// owns it. Terminal apps start shells under the root-owned `/usr/bin/login`
/// (Ghostty, Terminal, iTerm2 by default) and SSH under a root sshd, and
/// macOS answers EPERM for them: the user's own chain ends there.
#[cfg(unix)]
pub fn foreign(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EPERM)
}

/// On Windows: access denied, for a process of another user or the system.
#[cfg(windows)]
pub fn foreign(error: &io::Error) -> bool {
    crate::win::foreign(error)
}

/// Return the verified prefix of a live process's parent chain. A reparented
/// process has no link to its former parent through this lookup, and the
/// chain ends below a parent owned by another user ([`foreign`]): neither
/// is something an agent can do without already being able to detach.
pub fn ancestors(peer: u32, limit: usize) -> io::Result<Vec<ProcessIdentity>> {
    let mut child = inspect(peer)?;
    let origin = child.identity;
    let mut ancestors = Vec::new();
    while child.parent_pid > 1 && ancestors.len() < limit {
        let parent = match inspect(child.parent_pid) {
            Ok(parent) => parent,
            Err(error) if foreign(&error) => break,
            Err(error) => return Err(error),
        };
        if child
            .parent_birth
            .is_some_and(|birth| birth != parent.identity.birth)
        {
            break;
        }
        let checked_child = inspect(child.identity.pid)?;
        if checked_child.identity != child.identity
            || checked_child.parent_pid != parent.identity.pid
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "process ancestry changed",
            ));
        }
        if parent.identity == origin || ancestors.contains(&parent.identity) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cyclic process ancestry",
            ));
        }
        ancestors.push(parent.identity);
        child = parent;
    }
    if inspect(peer)?.identity != origin {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "peer process changed",
        ));
    }
    Ok(ancestors)
}

/// Whether a process with this pid exists (it may belong to another user).
#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    crate::win::alive(pid)
}

#[cfg(any(target_os = "linux", test))]
fn proc_stat_alive(pid: u32, stat: &[u8]) -> bool {
    !matches!(parse_proc_stat(pid, stat), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Whether a process with this pid exists (it may belong to another user).
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // kill(0) alone also succeeds for unreaped zombies. If procfs is
    // hidden, retain the existence probe so lack of access cannot prove exit.
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) {
        return proc_stat_alive(pid as u32, &stat);
    }
    // SAFETY: kill(2) with signal 0 sends nothing; it only checks that the
    // process exists and may be signalled. It reads and writes no memory of
    // ours, so there is no invariant for Rust to uphold.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn mac_boot_id() -> std::io::Result<String> {
    let mut bytes = [0_u8; 64];
    let mut len = bytes.len();
    // sysctl updates len and writes at most the supplied buffer size.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let text = std::ffi::CStr::from_bytes_until_nul(bytes.get(..len).unwrap_or_default())
        .ok()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| std::io::Error::other("invalid kernel boot identity"))?;
    Ok(text.to_owned())
}

#[cfg(test)]
#[cfg(windows)]
mod windows_tests {
    use super::*;

    #[test]
    fn live_process_identity_and_ancestry() -> io::Result<()> {
        let pid = std::process::id();
        let process = inspect(pid)?;
        assert_eq!(process.identity.pid, pid);
        assert_eq!(process.identity, inspect(pid)?.identity);
        assert!(
            process.parent_pid > 0,
            "cargo's test runner started this one"
        );
        let parent = inspect(process.parent_pid)?;
        assert_eq!(process.parent_birth, Some(parent.identity.birth));
        assert_eq!(ancestors(pid, 1)?, [parent.identity]);
        assert_eq!(executable(pid)?, std::env::current_exe()?);
        let bound = BoundProcess::capture(process.identity)?;
        assert!(bound.live());
        assert!(bound.contains(pid, 4));
        Ok(())
    }

    #[test]
    fn a_child_is_contained_by_its_parents_binding_and_not_the_reverse() -> io::Result<()> {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 3 127.0.0.1 >nul"])
            .spawn()?;
        let me = BoundProcess::capture(inspect(std::process::id())?.identity)?;
        let theirs = BoundProcess::capture(inspect(child.id())?.identity)?;
        assert!(me.contains(child.id(), 8));
        assert!(!theirs.contains(std::process::id(), 8));
        child.kill()?;
        child.wait()?;
        assert!(!theirs.live(), "a dead process's binding is not live");
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn live_process_identity_matches_its_parent() -> io::Result<()> {
        let pid = std::process::id();
        let process = inspect(pid)?;
        let parent = std::os::unix::process::parent_id();
        assert_eq!(process.identity.pid, pid);
        assert_eq!(process.parent_pid, parent);
        assert_eq!(process.identity, inspect(pid)?.identity);
        assert_eq!(
            cwd(pid)?.canonicalize()?,
            std::env::current_dir()?.canonicalize()?
        );
        if parent > 1 {
            assert_eq!(ancestors(pid, 1)?, [inspect(parent)?.identity]);
        }
        Ok(())
    }

    fn bound(boot: &str, pid: u32, birth: u64) -> BoundProcess {
        BoundProcess::from_parts(boot, pid, birth)
    }

    #[test]
    fn a_binding_from_an_earlier_boot_has_ended() {
        let me = inspect(std::process::id()).unwrap().identity;
        // Even when this boot gave its PID and birth to a live process.
        let earlier = bound("earlier-boot", me.pid, me.birth);
        assert_eq!(
            earlier.liveness_given(Ok("this-boot".into()), || Ok(me)),
            Some(false)
        );
    }

    #[test]
    fn a_reused_pid_does_not_keep_a_binding_alive() {
        let me = inspect(std::process::id()).unwrap().identity;
        let older = bound("boot", me.pid, me.birth.wrapping_sub(1));
        assert_eq!(
            older.liveness_given(Ok("boot".into()), || Ok(me)),
            Some(false)
        );
        let same = bound("boot", me.pid, me.birth);
        assert_eq!(
            same.liveness_given(Ok("boot".into()), || Ok(me)),
            Some(true)
        );
    }

    #[test]
    fn an_unreadable_boot_or_process_is_unknown_not_ended() {
        let me = inspect(std::process::id()).unwrap().identity;
        let binding = bound("boot", me.pid, me.birth);
        assert_eq!(
            binding.liveness_given(Err(io::Error::other("sysctl failed")), || Ok(me)),
            None
        );
        // The process read failed but its PID still answers: unknown.
        assert_eq!(
            binding.liveness_given(Ok("boot".into()), || {
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }),
            None
        );
    }

    #[test]
    fn a_binding_of_an_exited_process_has_ended() -> io::Result<()> {
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn()?;
        let theirs = BoundProcess::capture(inspect(child.id())?.identity)?;
        assert_eq!(theirs.liveness(), Some(true));
        child.kill()?;
        child.wait()?;
        assert_eq!(theirs.liveness(), Some(false));
        // The live binding of this test process, for contrast.
        let mine = BoundProcess::capture(inspect(std::process::id())?.identity)?;
        assert_eq!(mine.liveness(), Some(true));
        Ok(())
    }
}

#[cfg(test)]
mod matching_tests {
    use super::*;

    #[test]
    fn windows_executable_comparison_ignores_verbatim_prefix_and_case() {
        assert!(same_windows_executable(
            Path::new(
                r"C:\Users\PC\AppData\Local\Microsoft\WinGet\Packages\OpenAI.Codex\codex-x86_64-pc-windows-msvc.exe"
            ),
            Path::new(
                r"\\?\c:\users\pc\appdata\local\microsoft\winget\packages\openai.codex\codex-x86_64-pc-windows-msvc.exe"
            ),
        ));
        assert!(!same_windows_executable(
            Path::new(r"C:\Users\PC\codex.exe"),
            Path::new(r"\\?\C:\Users\PC\other.exe"),
        ));
    }

    #[test]
    fn windows_runtime_name_matches_codex_target_triple_binaries_only() {
        assert!(matches_windows_runtime_name("codex", "codex"));
        assert!(matches_windows_runtime_name("Codex.EXE", "codex"));
        assert!(matches_windows_runtime_name(
            "codex-x86_64-pc-windows-msvc",
            "codex"
        ));
        assert!(matches_windows_runtime_name(
            "codex-aarch64-pc-windows-msvc",
            "codex"
        ));
        assert!(!matches_windows_runtime_name("codex-helper", "codex"));
        assert!(!matches_windows_runtime_name(
            "codex-x86_64-pc-windows-msvc",
            "claude"
        ));
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
mod child_tests {
    use super::*;
    use std::process::{Command, Stdio};

    // Run in a private copy of the test executable so parallel tests cannot
    // contribute children to the counts. Each leaf exits on pipe EOF.
    fn fixture(role: &str) -> io::Result<std::process::Child> {
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "process::child_tests::child_fixture",
                "--nocapture",
            ])
            .env("AGENTAMER_CHILD_FIXTURE", role)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
    }

    #[test]
    fn proc_state_follows_the_last_parenthesis() -> io::Result<()> {
        for state in ["R", "S", "Z", "X", "x"] {
            let stat = format!("7 (worker (1) Z) {state} 5 {}1 0 42", "0 ".repeat(15));
            let result = parse_proc_stat(7, stat.as_bytes());
            if matches!(state, "R" | "S") {
                let process = result?;
                assert_eq!(process.name, "worker (1) Z");
                assert_eq!(process.parent_pid, 5);
                assert_eq!(process.identity.birth, 42);
            } else {
                assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::NotFound));
            }
        }
        Ok(())
    }

    #[test]
    fn zombie_leader_requires_a_final_thread_count() -> io::Result<()> {
        use io::ErrorKind::{NotFound, WouldBlock};
        for (threads, kind, live, children) in [
            (1, NotFound, Some(false), ChildState::Exited),
            (
                2,
                WouldBlock,
                None,
                ChildState::ObservationFailed(WouldBlock),
            ),
            (
                0,
                WouldBlock,
                None,
                ChildState::ObservationFailed(WouldBlock),
            ),
        ] {
            // Reproduce the Linux PID probe on every host using a known
            // absent PID or the test process for the second existence check.
            let pid = if threads == 1 { 0 } else { std::process::id() };
            let stat = format!("{pid} (leader) Z 5 {}{threads} 0 42", "0 ".repeat(15));
            let read = |pid| parse_proc_stat(pid, stat.as_bytes());
            assert_eq!(read(pid).unwrap_err().kind(), kind);
            assert_eq!(proc_stat_alive(pid, stat.as_bytes()), pid_alive(pid));
            let bound = BoundProcess::capture(ProcessIdentity { pid, birth: 42 })?;
            assert_eq!(
                bound.liveness_given(boot_id(), || read(pid).map(|p| p.identity)),
                live
            );
            assert_eq!(bound.children_given(read, |_| unreachable!()), children);
        }
        Ok(())
    }

    #[test]
    fn leader_exit_during_child_scan_invalidates_an_empty_snapshot() -> io::Result<()> {
        let pid = std::process::id();
        let bound = BoundProcess::capture(inspect(pid)?.identity)?;
        let scanned = std::cell::Cell::new(false);
        let state = bound.children_given(
            |pid| {
                if scanned.get() {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                inspect(pid)
            },
            |_| {
                scanned.set(true);
                Ok(0)
            },
        );
        assert_eq!(
            state,
            ChildState::ObservationFailed(io::ErrorKind::WouldBlock)
        );
        Ok(())
    }

    #[test]
    fn thread_churn_requires_a_fresh_complete_sample() -> io::Result<()> {
        let mut lists = [vec![1, 2], vec![1, 3], vec![1], vec![3, 1], vec![1, 3]].into_iter();
        let mut reads = [
            Ok(""),
            Err(io::ErrorKind::NotFound),
            Ok(""),
            Ok(""),
            Ok("4 5"),
            Ok("5"),
        ]
        .into_iter();
        let count = scan_tasks(
            1,
            || Ok(lists.next().unwrap()),
            |_| Ok(reads.next().unwrap()?.into()),
        )?;
        assert_eq!(count, 2);
        assert!(scan_tasks(1, || Ok(vec![]), |_| unreachable!()).is_err());
        let mut tid = 0;
        assert!(
            scan_tasks(
                1,
                || {
                    tid += 1;
                    Ok(vec![tid])
                },
                |_| Ok(String::new())
            )
            .is_err()
        );
        assert_eq!(tid, 6);
        assert_eq!(
            scan_tasks(
                1,
                || Ok(vec![1]),
                |_| Err(io::ErrorKind::PermissionDenied.into())
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn zombie_leader_with_a_live_worker_is_indeterminate() -> io::Result<()> {
        use std::io::Write;
        use std::time::{Duration, Instant};

        // Use a native main thread: libtest runs tests on worker threads and
        // libc's pthread_exit must not unwind through Rust stack frames.
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("leader.c");
        let exe = dir.path().join("leader");
        std::fs::write(
            &source,
            r#"
            #include <pthread.h>
            #include <unistd.h>
            static void *worker(void *arg) {
                char byte;
                read(STDIN_FILENO, &byte, 1);
                return NULL;
            }
            int main(void) {
                char byte;
                pthread_t thread;
                if (read(STDIN_FILENO, &byte, 1) != 1) return 1;
                if (pthread_create(&thread, NULL, worker, NULL)) return 2;
                pthread_exit(NULL);
            }
        "#,
        )?;
        assert!(
            Command::new("cc")
                .arg("-pthread")
                .arg(source)
                .arg("-o")
                .arg(&exe)
                .status()?
                .success()
        );
        let mut child = Command::new(exe).stdin(Stdio::piped()).spawn()?;
        let pid = child.id();
        let bound = BoundProcess::capture(inspect(pid)?.identity)?;
        child.stdin.as_mut().unwrap().write_all(b"x")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            let result = inspect(pid);
            if result.is_err() || Instant::now() >= deadline {
                break result;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let observed = (pid_alive(pid), bound.liveness(), bound.children_state());
        // Child::wait closes stdin, allowing the worker to exit.
        assert!(child.wait()?.success());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(
            observed,
            (
                true,
                None,
                ChildState::ObservationFailed(io::ErrorKind::WouldBlock)
            )
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn unreaped_zombie_is_exited() -> io::Result<()> {
        let mut child = fixture("leaf")?;
        let pid = child.id();
        let bound = BoundProcess::capture(inspect(pid)?.identity)?;
        drop(child.stdin.take());
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        // SAFETY: info is writable and correctly sized. WNOWAIT leaves
        // our child available for Child::wait after the observations.
        if unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        } != 0
        {
            let error = io::Error::last_os_error();
            child.wait()?;
            return Err(error);
        }
        let observed = (
            inspect(pid).err().map(|e| e.kind()),
            pid_alive(pid),
            bound.liveness(),
            bound.live(),
            bound.children_state(),
        );
        child.wait()?;
        assert_eq!(
            observed,
            (
                Some(io::ErrorKind::NotFound),
                false,
                Some(false),
                false,
                ChildState::Exited
            )
        );
        Ok(())
    }

    #[test]
    fn child_fixture() -> io::Result<()> {
        match std::env::var("AGENTAMER_CHILD_FIXTURE").as_deref() {
            Ok("leaf") => {
                std::io::stdin().read_line(&mut String::new())?;
                return Ok(());
            }
            Ok("parent") => {
                std::io::stdin().read_line(&mut String::new())?;
            }
            _ => return Ok(()),
        }
        let parent = BoundProcess::capture(inspect(std::process::id())?.identity)?;
        let mut children = Vec::new();
        for n in [1, 24] {
            while children.len() < n {
                children.push(fixture("leaf")?);
            }
            assert_eq!(parent.children_state(), ChildState::HasChildren(n));
            assert!(!parent.childless());
            for mut child in children.drain(..) {
                assert!(child.wait()?.success());
            }
            assert_eq!(parent.children_state(), ChildState::Childless);
            assert!(parent.childless());
        }
        Ok(())
    }

    #[test]
    fn counts_direct_children_and_detects_exited_parent() -> io::Result<()> {
        let mut child = fixture("parent")?;
        let bound = BoundProcess::capture(inspect(child.id())?.identity)?;
        assert!(child.wait()?.success());
        assert_eq!(bound.children_state(), ChildState::Exited);
        assert!(!bound.childless());
        Ok(())
    }

    #[test]
    fn exit_during_enumeration_invalidates_an_empty_snapshot() -> io::Result<()> {
        let mut child = fixture("leaf")?;
        let bound = BoundProcess::capture(inspect(child.id())?.identity)?;
        let state = bound.children_given(inspect, |_| {
            assert!(child.wait()?.success());
            Ok(0)
        });
        assert_eq!(state, ChildState::Exited);
        assert!(!bound.childless());
        Ok(())
    }

    #[test]
    fn changed_identity_and_observation_failure_are_not_childless() -> io::Result<()> {
        let mut bound = BoundProcess::capture(inspect(std::process::id())?.identity)?;
        let failed = bound.children_given(inspect, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(
            failed,
            ChildState::ObservationFailed(io::ErrorKind::PermissionDenied)
        );
        assert_ne!(failed, ChildState::Childless);
        bound.birth ^= 1;
        assert_eq!(bound.children_state(), ChildState::Reused);
        assert!(!bound.childless());
        bound.birth ^= 1;
        bound.boot.push('!');
        assert_eq!(bound.children_state(), ChildState::Exited);
        assert!(!bound.childless());
        Ok(())
    }
}
