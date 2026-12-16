//! `terminal/*`: commands the agent runs through the client, each with its
//! output captured up to a byte limit (oldest bytes dropped first).

use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{oneshot, watch};

use super::HostAction;
use super::fs::Workspace;
use super::rpc::RpcError;

/// Without an `outputByteLimit`, keep this much.
const DEFAULT_LIMIT: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Exit {
    pub code: Option<i32>,
    pub signal: Option<String>,
}

impl Exit {
    fn json(self) -> Value {
        json!({"exitCode": self.code, "signal": self.signal})
    }
}

#[derive(Default)]
struct Output {
    bytes: VecDeque<u8>,
    truncated: bool,
    limit: usize,
}

impl Output {
    fn push(&mut self, chunk: &[u8]) {
        let limit = self.limit;
        self.bytes.extend(chunk);
        if self.bytes.len() > limit {
            let mut cut = self.bytes.len() - limit;
            // Keep the text valid: never start inside a UTF-8 sequence.
            while cut < self.bytes.len() && (self.bytes[cut] & 0b1100_0000) == 0b1000_0000 {
                cut += 1;
            }
            self.bytes.drain(..cut);
            self.truncated = true;
        }
    }
}

struct Running {
    _permit: Arc<tokio::sync::OwnedSemaphorePermit>,
    output: Arc<Mutex<Output>>,
    exit: watch::Receiver<Option<Exit>>,
    kill: Option<oneshot::Sender<()>>,
}

/// The terminals one session has created and not released.
#[derive(Clone)]
pub(super) struct Terminals {
    slots: Arc<tokio::sync::Semaphore>,
    next: Arc<Mutex<u64>>,
    running: Arc<Mutex<HashMap<String, Running>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn id_of(params: &Value) -> Result<String, RpcError> {
    params
        .get("terminalId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| RpcError::invalid_params("missing terminalId"))
}

fn unknown(_: &str) -> RpcError {
    RpcError::invalid_params("unknown terminal")
}

#[cfg(unix)]
fn signal_name(status: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map(|signal| match signal {
        1 => "SIGHUP".to_owned(),
        2 => "SIGINT".to_owned(),
        9 => "SIGKILL".to_owned(),
        15 => "SIGTERM".to_owned(),
        other => format!("signal {other}"),
    })
}

#[cfg(not(unix))]
fn signal_name(_: std::process::ExitStatus) -> Option<String> {
    None
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            slots: Arc::new(tokio::sync::Semaphore::new(8)),
            next: Default::default(),
            running: Default::default(),
        }
    }
}

fn invalid() -> RpcError {
    RpcError::invalid_params("invalid terminal parameters")
}

fn array<'a>(params: &'a Value, key: &str) -> Result<&'a [Value], RpcError> {
    match params.get(key) {
        None => Ok(&[]),
        Some(Value::Array(values)) if values.len() <= 256 => Ok(values),
        _ => Err(invalid()),
    }
}

impl Terminals {
    pub(super) fn prepare(params: &Value, workspace: &Workspace) -> Result<HostAction, RpcError> {
        let command = params
            .get("command")
            .and_then(Value::as_str)
            .filter(|command| !command.trim().is_empty())
            .ok_or_else(|| RpcError::invalid_params("missing command"))?;

        let cwd = workspace.cwd(params.get("cwd"))?;
        let limit = match params.get("outputByteLimit") {
            None => DEFAULT_LIMIT,
            Some(n) => usize::try_from(n.as_u64().ok_or_else(invalid)?)
                .map_err(|_| invalid())?
                .min(DEFAULT_LIMIT),
        };
        if command.len() > 8192 || command.contains('\0') {
            return Err(invalid());
        }
        #[cfg(windows)]
        {
            let path = std::path::Path::new(command);
            // Batch scripts can invoke cmd.exe implicitly.
            if !path.is_absolute()
                || !path
                    .extension()
                    .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"))
            {
                return Err(invalid());
            }
        }
        // Never resolve the executable using the process environment supplied by the peer.
        let raw = std::path::Path::new(command);
        let executable = if raw.is_absolute() {
            raw.to_owned()
        } else if command.contains('/') {
            cwd.join(raw)
        } else {
            ["/usr/bin", "/bin"]
                .into_iter()
                .map(|dir| std::path::Path::new(dir).join(raw))
                .find(|p| p.is_file())
                .ok_or_else(invalid)?
        };
        let command = executable.canonicalize().map_err(|_| invalid())?;
        if !command.is_file() {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !command
            .extension()
            .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"))
        {
            return Err(invalid());
        }
        let command = command.to_str().ok_or_else(invalid)?.to_owned();
        let args = array(params, "args")?
            .iter()
            .map(|arg| {
                arg.as_str()
                    .filter(|s| s.len() <= 32768 && !s.contains('\0'))
                    .map(str::to_owned)
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut env = Vec::new();
        for item in array(params, "env")? {
            let name = item["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(['=', '\0']))
                .ok_or_else(invalid)?;
            let value = item["value"]
                .as_str()
                .filter(|s| s.len() <= 32768 && !s.contains('\0'))
                .ok_or_else(invalid)?;
            if env
                .iter()
                .any(|(k, _): &(String, String)| k.eq_ignore_ascii_case(name))
            {
                return Err(invalid());
            }
            env.push((name.to_owned(), value.to_owned()));
        }
        Ok(HostAction::Terminal {
            command,
            args,
            cwd,
            env,
            output_byte_limit: limit,
        })
    }

    pub(super) fn launch(&self, action: HostAction) -> Result<Value, RpcError> {
        let HostAction::Terminal {
            command,
            args,
            cwd,
            env,
            output_byte_limit: limit,
        } = action
        else {
            return Err(invalid());
        };
        let permit = Arc::new(
            self.slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| RpcError::new(-32002, "terminal limit reached"))?,
        );
        let mut process = Command::new(command);
        process
            .env_clear()
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        process.process_group(0).env("PATH", "/usr/bin:/bin");
        process.args(args).envs(env);
        let mut child = process
            .spawn()
            .map_err(|_| RpcError::new(-32002, "terminal spawn failed"))?;
        let output = Arc::new(Mutex::new(Output {
            limit,
            ..Default::default()
        }));
        let readers = [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn AsyncRead + Unpin + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn AsyncRead + Unpin + Send>),
        ];
        let mut drains = Vec::new();
        for mut reader in readers.into_iter().flatten() {
            let output = output.clone();
            drains.push(tokio::spawn(async move {
                let mut buf = [0; 8192];
                while let Ok(n @ 1..) = reader.read(&mut buf).await {
                    lock(&output).push(&buf[..n]);
                }
            }));
        }
        let (exit_send, exit) = watch::channel(None);
        let (kill, killed) = oneshot::channel::<()>();

        let slot = permit.clone();
        let tail = output.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let status = tokio::select! {
                status=child.wait()=>status,
                _=killed=>{
                    #[cfg(unix)] {
                        use rustix::process::{Pid,Signal,kill_process_group};
                        if let Some(pid)=child.id().and_then(|id|i32::try_from(id).ok()).and_then(Pid::from_raw){
                            let _=kill_process_group(pid,Signal::KILL);
                        }
                    }
                    let _=child.start_kill();
                    child.wait().await
                }
            };
            // Descendants may retain a pipe even after the direct child exits.
            for mut drain in drains {
                if tokio::time::timeout(Duration::from_millis(250), &mut drain)
                    .await
                    .is_err()
                {
                    drain.abort();
                    let _ = drain.await;
                    lock(&tail).truncated = true;
                }
            }
            let exit = match status {
                Ok(status) => Exit {
                    code: status.code(),
                    signal: signal_name(status),
                },
                Err(_) => Exit {
                    code: None,
                    signal: None,
                },
            };
            let _ = exit_send.send(Some(exit));
        });
        let id = {
            let mut next = lock(&self.next);
            *next += 1;
            format!("term-{}", *next)
        };
        lock(&self.running).insert(
            id.clone(),
            Running {
                _permit: permit,
                output,
                exit,
                kill: Some(kill),
            },
        );
        Ok(json!({ "terminalId": id }))
    }

    pub fn output(&self, params: &Value) -> Result<Value, RpcError> {
        let id = id_of(params)?;
        let running = lock(&self.running);
        let terminal = running.get(&id).ok_or_else(|| unknown(&id))?;
        let mut output = lock(&terminal.output);
        let exit = terminal.exit.borrow().clone();
        let Output {
            bytes,
            limit,
            truncated,
        } = &mut *output;
        let text = String::from_utf8_lossy(bytes.make_contiguous());
        let start = text.ceil_char_boundary(text.len().saturating_sub(*limit));
        let mut reply = json!({
            "output": &text[start..],
            "truncated": *truncated || start>0,
        });
        if let Some(exit) = exit {
            reply["exitStatus"] = exit.json();
        }
        Ok(reply)
    }

    /// Wait for the exit; runs as its own task so the session keeps going.
    pub async fn wait_for_exit(&self, params: &Value) -> Result<Value, RpcError> {
        let id = id_of(params)?;
        let mut exit = lock(&self.running)
            .get(&id)
            .ok_or_else(|| unknown(&id))?
            .exit
            .clone();
        let exit = exit
            .wait_for(Option::is_some)
            .await
            .map_err(|_| RpcError::internal("the terminal was released"))?
            .clone()
            .ok_or_else(|| RpcError::internal("no exit status"))?;
        Ok(exit.json())
    }

    pub fn kill(&self, params: &Value) -> Result<Value, RpcError> {
        let id = id_of(params)?;
        let mut running = lock(&self.running);
        let terminal = running.get_mut(&id).ok_or_else(|| unknown(&id))?;
        if let Some(kill) = terminal.kill.take() {
            let _ = kill.send(());
        }
        Ok(Value::Null)
    }

    /// Kill if still running, and forget it.
    pub fn release(&self, params: &Value) -> Result<Value, RpcError> {
        let id = id_of(params)?;
        let mut terminal = lock(&self.running)
            .remove(&id)
            .ok_or_else(|| unknown(&id))?;
        if let Some(kill) = terminal.kill.take() {
            let _ = kill.send(());
        }
        Ok(Value::Null)
    }

    pub fn release_all(&self) {
        // Closing each oneshot is also a kill request.
        lock(&self.running).clear();
    }

    pub async fn shutdown(&self) {
        self.release_all();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.slots.acquire_many(8)).await;
    }
}
#[cfg(all(test, unix))]
mod tests {
    impl Terminals {
        async fn create(&self, params: &Value, workspace: &Workspace) -> Result<Value, RpcError> {
            let (action, target) = workspace.prepare("terminal/create", params)?;
            workspace.execute(action, target, self).await
        }
    }
    use super::*;

    #[tokio::test]
    async fn output_is_captured_truncated_and_the_exit_reported() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path());

        let terminals = Terminals::default();
        let created = terminals
            .create(
                &json!({"command": "printf", "args": ["héllo world"], "outputByteLimit": 6}),
                &workspace,
            )
            .await
            .unwrap();
        let id = json!({"terminalId": created["terminalId"]});
        let exit = terminals.wait_for_exit(&id).await.unwrap();
        assert_eq!(exit["exitCode"], 0);
        let output = terminals.output(&id).unwrap();
        assert_eq!(output["output"], " world");
        assert_eq!(output["truncated"], true);
        assert_eq!(output["exitStatus"]["exitCode"], 0);
        terminals.release(&id).unwrap();
        assert!(terminals.output(&id).is_err());
    }

    #[tokio::test]
    async fn cleared_environment_and_kill() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path());

        let terminals = Terminals::default();
        let created = terminals
            .create(
                &json!({"command": "/usr/bin/env", "env": [{"name":"GREETING","value":"hi"}]}),
                &workspace,
            )
            .await
            .unwrap();
        let id = json!({"terminalId": created["terminalId"]});
        terminals.wait_for_exit(&id).await.unwrap();
        let text = terminals.output(&id).unwrap()["output"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(text.lines().any(|s| s == "GREETING=hi"));
        assert!(!text.lines().any(|s| s.starts_with("HOME=")));

        let long = terminals
            .create(&json!({"command": "sleep", "args": ["30"]}), &workspace)
            .await
            .unwrap();
        let id = json!({"terminalId": long["terminalId"]});
        terminals.kill(&id).unwrap();
        let exit = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            terminals.wait_for_exit(&id),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(exit["signal"], "SIGKILL");
    }

    #[tokio::test]
    async fn shell_is_never_implicit_and_shutdown_unblocks_waiters() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path());

        let terminals = Terminals::default();
        for params in [
            json!({"command":"echo hi"}),
            json!({"command":"pwd","cwd":".."}),
            json!({"command":"true","env":[{"name":"A=B","value":"x"}]}),
            json!({"command":"true","args":[false]}),
        ] {
            assert!(terminals.create(&params, &workspace).await.is_err());
        }
        let id = terminals
            .create(&json!({"command":"sleep","args":["30"]}), &workspace)
            .await
            .unwrap();
        let (a, b, ()) = tokio::join!(biased;terminals.wait_for_exit(&id),terminals.wait_for_exit(&id),terminals.shutdown());
        assert_eq!(a.unwrap()["signal"], "SIGKILL");
        assert_eq!(b.unwrap()["signal"], "SIGKILL");
        assert!(terminals.release(&id).is_err());
    }

    #[tokio::test]
    async fn unreleased_exits_consume_slots_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path());

        let t = Terminals::default();
        let cmd = json!({"command":"printf","args":["二x"],"outputByteLimit":2});
        let mut ids = vec![];
        for _ in 0..8 {
            let id = t.create(&cmd, &workspace).await.unwrap();
            t.wait_for_exit(&id).await.unwrap();
            assert_eq!(t.output(&id).unwrap()["output"], "x");
            assert!(!ids.contains(&id));
            ids.push(id);
        }
        assert!(t.create(&cmd, &workspace).await.is_err());
        t.release(&ids[0]).unwrap();
        assert!(t.release(&ids[0]).is_err());
        let new = t.create(&cmd, &workspace).await.unwrap();
        assert!(!ids.contains(&new));
        t.shutdown().await;
        assert_eq!(t.slots.available_permits(), 8);
    }
}
