//! The session state machine: one ACP connection, opened with `initialize`
//! and `session/new` (or `session/load`), then driven by [`AcpCommand`]s
//! while it reports [`AcpEvent`]s. It never touches a terminal.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context as _;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

use super::permission::PermissionMode;
use super::protocol::LoadFailure;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
mod host;
mod setup;
use super::fs::Workspace;
use super::permission::{Policy, Verdict};
use super::protocol::{
    AcpCommand, AcpEvent, ConfigOption, Modes, NoticeLevel, PROTOCOL_VERSION, PermissionOutcome,
    PermissionRequest, PromptOrigin, PromptRefused, Resolver, SessionInfo, StopReason, ToolCall,
    parse_config_options, parse_update,
};
use super::rpc::{self, Incoming, Outgoing, RpcError};
use super::terminal::Terminals;
pub use host::{HostAction, HostDecision, HostRequest};

/// How long `initialize` and `session/new|load` may take (an agent may
/// download a model catalog or replay a long history).
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Only PreferResume allows a fallback after a definitive missing resource or unsupported load.
#[derive(Clone, Default)]
pub enum SessionStart {
    #[default]
    New,
    PreferResume {
        session_id: String,
    },
    RequireResume {
        session_id: String,
    },
}

#[derive(Clone)]
pub struct Config {
    pub cwd: PathBuf,
    /// `mcpServers` for `session/new|load`, already in ACP's shape.
    pub mcp_servers: Vec<Value>,
    pub policy: Policy,
    pub session: SessionStart,
    pub setup_timeout: Duration,
    pub authorization_timeout: Duration,
    authorizer: Option<host::Authorizer>,
    pub read_files: bool,
    pub write_files: bool,
    pub terminal: bool,
    /// Clear the launching environment before applying env entries (default true).
    pub clear_env: bool,
    pub env: Vec<(OsString, OsString)>,
    pub client_name: String,
    pub client_version: String,
}

impl Config {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            mcp_servers: Vec::new(),
            policy: Policy::new(PermissionMode::Ask),
            session: SessionStart::New,
            setup_timeout: SETUP_TIMEOUT,
            authorization_timeout: Duration::from_secs(60),
            authorizer: None,
            read_files: false,
            write_files: false,
            terminal: false,
            clear_env: true,
            env: Vec::new(),
            client_name: "agentamer".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
        }
    }
    fn readable(&self) -> bool {
        self.read_files && self.authorizer.is_some()
    }
    fn writable(&self) -> bool {
        cfg!(unix) && self.write_files && self.authorizer.is_some()
    }
    fn executable(&self) -> bool {
        self.terminal && self.authorizer.is_some()
    }
}

static NEXT_PERMISSION: AtomicU64 = AtomicU64::new(1);

/// The front ends' side of a running session.
#[derive(Clone)]
pub struct AcpHandle {
    commands: mpsc::Sender<AcpCommand>,
    ready: Arc<AtomicBool>,
}

impl AcpHandle {
    pub fn send(&self, command: AcpCommand) -> bool {
        if !self.ready.load(Ordering::Acquire)
            && !matches!(command, AcpCommand::Shutdown | AcpCommand::Cancel)
        {
            return false;
        }
        if let AcpCommand::Prompt { text, .. } = &command
            && text.len() > 1 << 20
        {
            return false;
        }
        let Ok(slot) = self.commands.try_reserve() else {
            return false;
        };
        // Ordinary traffic must leave the final queue slot for cancellation.
        if self.commands.capacity() == 0
            && !matches!(command, AcpCommand::Cancel | AcpCommand::Shutdown)
        {
            return false;
        }
        slot.send(command);
        true
    }

    /// Acknowledges local acceptance only. A lost reply does not prove non-execution.
    pub async fn prompt(&self, text: String, origin: PromptOrigin) -> Result<u64, PromptRefused> {
        let (reply, answer) = oneshot::channel();
        if !self.send(AcpCommand::Prompt {
            text,
            origin,
            reply: Some(reply),
        }) {
            return Err(PromptRefused::Closed);
        }
        answer.await.unwrap_or(Err(PromptRefused::Closed))
    }

    /// Answer a permission request; `false` when it no longer waits.
    pub async fn resolve(&self, id: u64, outcome: PermissionOutcome, resolver: Resolver) -> bool {
        let (reply, answer) = oneshot::channel();
        self.send(AcpCommand::ResolvePermission {
            id,
            outcome,
            resolver,
            reply: Some(reply),
        }) && answer.await.unwrap_or(false)
    }
}

/// A running agent process and its session.
pub struct Spawned {
    pub handle: AcpHandle,
    pub events: mpsc::Receiver<AcpEvent>,
    pub task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Spawned {
    /// Request shutdown, release owned resources and join the session task.
    pub async fn shutdown(self) -> anyhow::Result<()> {
        let _ = self.handle.commands.send(AcpCommand::Shutdown).await;
        self.task
            .await
            .map_err(|_| anyhow::anyhow!("ACP session task failed"))?
    }
}

/// Start `command` as an ACP agent on stdio and open its session.
pub fn spawn(command: &[OsString], config: Config) -> anyhow::Result<Spawned> {
    let (program, args) = command
        .split_first()
        .context("supply the ACP agent's command")?;
    anyhow::ensure!(
        config.cwd.is_absolute() && config.cwd.to_str().is_some(),
        "invalid ACP workspace"
    );
    let mut cmd = Command::new(program);
    if config.clear_env {
        cmd.env_clear();
    }
    let mut child = cmd
        .envs(config.env.iter().cloned())
        .args(args)
        .current_dir(&config.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| anyhow::anyhow!("failed to spawn ACP agent"))?;
    let stdin = child.stdin.take().context("missing ACP input pipe")?;
    let stdout = child.stdout.take().context("missing ACP output pipe")?;
    Ok(start(stdout, stdin, config, Some(child)))
}

/// Run a session over any transport (an in-memory pipe in tests).
pub fn start<R, W>(reader: R, writer: W, config: Config, child: Option<Child>) -> Spawned
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, incoming, guard) = rpc::connect(reader, writer);
    let (commands, received) = mpsc::channel(64);
    let (events, events_out) = mpsc::channel(128);
    let ready = Arc::new(AtomicBool::new(false));
    let mut engine = Engine {
        out,
        incoming,
        events,
        workspace: (config.readable() || config.writable() || config.executable())
            .then(|| Workspace::new(&config.cwd)),
        terminals: Terminals::default(),
        config,
        next_id: 1,
        session_id: String::new(),
        calls: HashMap::new(),
        ready: ready.clone(),
        failed: AtomicBool::new(false),
        cancelling: false,
        waiters: tokio::task::JoinSet::new(),
        waiting_ids: HashMap::new(),
        permissions: HashMap::new(),
        approvals: host::Approvals::new(),

        turn: None,
        turns: 0,
        tool_calls: HashMap::new(),
        modes: None,
        config_options: Vec::new(),
    };
    struct Owned(Option<Child>);
    impl Drop for Owned {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                let _ = child.start_kill();
            }
        }
    }
    let mut child = Owned(child);
    let task = tokio::spawn(async move {
        let result = engine.run(received).await;
        engine.ready.store(false, Ordering::Release);
        drop(guard);
        engine.approvals.jobs.shutdown().await;
        engine.waiters.shutdown().await;
        engine.terminals.shutdown().await;
        if let Some(child) = child.0.as_mut()
            && tokio::time::timeout(Duration::from_secs(1), child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
        }
        let _ = engine.events.try_send(AcpEvent::Closed {
            error: result.as_ref().err().map(|error| format!("{error:#}")),
        });
        result
    });
    Spawned {
        handle: AcpHandle { commands, ready },
        events: events_out,
        task,
    }
}

/// What a request this client sent was for.
enum Call {
    Prompt { turn: u64 },
    SetMode { mode_id: String },
    SetConfig,
}

struct Waiting {
    rpc_id: Value,
    request: PermissionRequest,
}

struct Engine {
    out: Outgoing,
    incoming: mpsc::Receiver<anyhow::Result<Incoming>>,
    events: mpsc::Sender<AcpEvent>,
    workspace: Option<Workspace>,
    terminals: Terminals,
    config: Config,
    next_id: u64,
    session_id: String,
    calls: HashMap<u64, Call>,
    ready: Arc<AtomicBool>,
    failed: AtomicBool,
    cancelling: bool,
    waiters: tokio::task::JoinSet<Result<Value, RpcError>>,
    waiting_ids: HashMap<tokio::task::Id, Value>,
    permissions: HashMap<u64, Waiting>,
    approvals: host::Approvals,

    /// The running turn: its number and the RPC ID of its `session/prompt`.
    turn: Option<(u64, u64)>,
    turns: u64,
    tool_calls: HashMap<String, ToolCall>,
    modes: Option<Modes>,
    config_options: Vec<ConfigOption>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.ready.store(false, Ordering::Release);
        self.terminals.release_all();
    }
}

impl Engine {
    fn emit(&self, event: AcpEvent) {
        if self.events.capacity() <= 1 || self.events.try_send(event).is_err() {
            self.failed.store(true, Ordering::Relaxed);
        }
    }

    fn notice(&self, level: NoticeLevel, text: impl Into<String>) {
        self.emit(AcpEvent::Notice {
            level,
            text: text.into(),
        });
    }

    fn send(&mut self, method: &str, params: Value) -> anyhow::Result<u64> {
        anyhow::ensure!(self.calls.len() < 64, "too many ACP calls");
        let id = self.next_id;
        self.next_id += 1;
        self.out.request(id, method, params)?;
        Ok(id)
    }

    async fn run(&mut self, mut commands: mpsc::Receiver<AcpCommand>) -> anyhow::Result<()> {
        let events = self.events.clone();
        {
            let setup = self.open();
            tokio::pin!(setup);
            loop {
                tokio::select! {
                    result = &mut setup => {
                        result?;
                        break;
                    }
                    _ = events.closed() => return Ok(()),
                    command = commands.recv() => match command {
                        None | Some(AcpCommand::Shutdown | AcpCommand::Cancel) => return Ok(()),
                        _ => {}
                    }
                }
            }
        }
        loop {
            anyhow::ensure!(
                !self.failed.load(Ordering::Relaxed),
                "ACP event queue exhausted"
            );
            // A callback may synchronously enqueue Cancel and then return Allow.
            // Always consume already queued control and peer termination first.
            tokio::select! {
                biased;
                _ = events.closed() => return Ok(()),
                command = commands.recv() => {
                    let Some(command) = command else { return Ok(()) };
                    if !self.on_command(command)? {return Ok(())}
                }
                message = self.incoming.recv() => {
                    let Some(message) = message else {
                        anyhow::bail!("the ACP agent closed its connection");
                    };
                    self.on_incoming(message?).await?;
                }
                Some(result) = self.waiters.join_next_with_id(), if !self.waiters.is_empty() => {
                    let (task,result)=result.map_err(|_|anyhow::anyhow!("ACP terminal waiter failed"))?;
                    let id=self.waiting_ids.remove(&task).context("unknown ACP waiter")?;
                    self.out.respond(id,result)?;
                }
                Some(result) = self.approvals.jobs.join_next_with_id(), if !self.approvals.jobs.is_empty() => {
                    self.finish_service(result).await?;
                }
            }
        }
    }

    /// `false` to stop.
    fn on_command(&mut self, command: AcpCommand) -> anyhow::Result<bool> {
        match command {
            AcpCommand::Prompt {
                text,
                origin,
                reply,
            } => {
                let answer = if self.turn.is_some() {
                    Err(PromptRefused::Busy)
                } else {
                    self.turns += 1;
                    let turn = self.turns;
                    let id = self.send(
                        "session/prompt",
                        json!({
                            "sessionId": self.session_id,
                            "prompt": [{"type": "text", "text": text}],
                        }),
                    )?;
                    self.calls.insert(id, Call::Prompt { turn });
                    self.turn = Some((turn, id));
                    self.emit(AcpEvent::TurnStarted { turn, origin, text });
                    Ok(turn)
                };
                if let Some(reply) = reply {
                    let _ = reply.send(answer);
                }
            }
            AcpCommand::Cancel => {
                if self.turn.is_some() && !self.cancelling {
                    self.cancelling = true;
                    self.terminals.release_all();
                    self.out
                        .notify("session/cancel", json!({"sessionId": self.session_id}))?;
                    self.approvals.cancel(&self.out)?;
                    // The spec asks the client to answer waiting permission
                    // requests as cancelled once it cancels the turn.
                    let waiting: Vec<u64> = self.permissions.keys().copied().collect();
                    for id in waiting {
                        self.settle(id, PermissionOutcome::Cancelled, Resolver::TurnCancelled)?;
                    }
                }
            }
            AcpCommand::SetMode { mode_id } => {
                let id = self.send(
                    "session/set_mode",
                    json!({"sessionId": self.session_id, "modeId": mode_id}),
                )?;
                self.calls.insert(id, Call::SetMode { mode_id });
            }
            AcpCommand::SetConfigOption { config_id, value } => {
                let id = self.send(
                    "session/set_config_option",
                    json!({"sessionId": self.session_id, "configId": config_id, "value": value}),
                )?;
                self.calls.insert(id, Call::SetConfig);
            }
            AcpCommand::ResolvePermission {
                id,
                outcome,
                resolver,
                reply,
            } => {
                let waiting = matches!(resolver, Resolver::Local | Resolver::Remote { .. })
                    && self
                        .permissions
                        .get(&id)
                        .is_some_and(|w| w.request.allows(&outcome));
                if waiting {
                    self.settle(id, outcome, resolver)?;
                }
                if let Some(reply) = reply {
                    let _ = reply.send(waiting);
                }
            }
            AcpCommand::Shutdown => return Ok(false),
        }
        Ok(true)
    }

    fn settle(
        &mut self,
        id: u64,
        outcome: PermissionOutcome,
        resolver: Resolver,
    ) -> anyhow::Result<()> {
        let Some(waiting) = self.permissions.remove(&id) else {
            return Ok(());
        };
        self.out
            .respond(waiting.rpc_id, Ok(json!({ "outcome": outcome })))?;
        self.emit(AcpEvent::PermissionResolved {
            id,
            request: waiting.request,
            outcome,
            resolver,
        });
        Ok(())
    }

    async fn on_incoming(&mut self, message: Incoming) -> anyhow::Result<()> {
        match message {
            Incoming::Response { id, result } => match self.calls.remove(&id) {
                Some(call) => self.on_response(call, result)?,
                None => {
                    // Ignore duplicate and unknown responses.
                }
            },
            Incoming::Notification { method, params } => {
                if method == "session/update" {
                    if params["sessionId"].as_str() != Some(&self.session_id) {
                        return Ok(());
                    }
                    if self.turn.is_none()
                        && self.ready.load(Ordering::Relaxed)
                        && !matches!(
                            params["update"]["sessionUpdate"].as_str(),
                            Some(
                                "available_commands_update"
                                    | "current_mode_update"
                                    | "config_option_update"
                                    | "session_info_update"
                                    | "usage_update"
                            )
                        )
                    {
                        return Ok(());
                    }
                    if let Some(event) = parse_update(&params["update"], &mut self.tool_calls) {
                        anyhow::ensure!(self.tool_calls.len() <= 256, "too many ACP tools");
                        // Each status update republishes a merged snapshot. Bound both
                        // retained state and amplification by repeated small updates.
                        if let AcpEvent::ToolCall(tool) | AcpEvent::ToolCallUpdate(tool) = &event {
                            let size = serde_json::to_vec(tool)
                                .map_err(|_| anyhow::anyhow!("invalid ACP tool"))?
                                .len();
                            anyhow::ensure!(size <= 128 * 1024, "oversized ACP tool snapshot");
                        }
                        match &event {
                            AcpEvent::ModeChanged { mode_id } => {
                                if let Some(modes) = &mut self.modes {
                                    modes.current_mode_id = mode_id.clone();
                                }
                            }
                            AcpEvent::ConfigOptions { options } => {
                                self.config_options = options.clone();
                            }
                            _ => {}
                        }
                        self.emit(event);
                    }
                }
            }
            Incoming::Request { id, method, params } => {
                self.on_request(id, &method, params).await?
            }
        }
        Ok(())
    }

    fn on_response(&mut self, call: Call, result: Result<Value, RpcError>) -> anyhow::Result<()> {
        match call {
            Call::Prompt { turn } => {
                if self.turn.is_some_and(|(running, _)| running == turn) {
                    self.approvals.cancel(&self.out)?;
                    self.turn = None;
                    self.cancelling = false;
                    self.tool_calls.clear();
                }
                // Requests of an ended turn can no longer be answered usefully.
                let stale: Vec<u64> = self.permissions.keys().copied().collect();
                for id in stale {
                    self.settle(id, PermissionOutcome::Cancelled, Resolver::TurnCancelled)?;
                }
                let (stop_reason, error) = match result {
                    Ok(result) if result["stopReason"].is_string() => (
                        result.get("stopReason").and_then(|reason| {
                            serde_json::from_value::<StopReason>(reason.clone()).ok()
                        }),
                        None,
                    ),
                    Ok(_) => (None, Some("invalid ACP prompt response".into())),
                    Err(_) => (None, Some("ACP prompt failed".into())),
                };
                self.emit(AcpEvent::TurnEnded {
                    turn,
                    stop_reason,
                    error,
                });
            }
            Call::SetMode { mode_id } => match result {
                Ok(_) => {
                    if let Some(modes) = &mut self.modes {
                        modes.current_mode_id = mode_id.clone();
                    }
                    self.emit(AcpEvent::ModeChanged { mode_id });
                }
                Err(_) => self.notice(NoticeLevel::Error, "could not switch mode"),
            },
            Call::SetConfig => match result {
                Ok(result) => {
                    if let Some(options) = result.get("configOptions") {
                        self.config_options = parse_config_options(options);
                        self.emit(AcpEvent::ConfigOptions {
                            options: self.config_options.clone(),
                        });
                    }
                }
                Err(_) => self.notice(NoticeLevel::Error, "could not change the setting"),
            },
        }
        Ok(())
    }

    async fn on_request(&mut self, id: Value, method: &str, params: Value) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.permissions.values().any(|w| w.rpc_id == id)
                && !self.approvals.contains(&id)
                && !self.waiting_ids.values().any(|waiting| waiting == &id),
            "duplicate ACP request id"
        );
        if params["sessionId"].as_str() != Some(&self.session_id)
            || self.turn.is_none()
            || self.cancelling
        {
            if method == "session/request_permission" {
                return self
                    .out
                    .respond(id, Ok(json!({"outcome":PermissionOutcome::Cancelled})));
            }
            return self
                .out
                .respond(id, Err(RpcError::method_not_found(method)));
        }
        if method.starts_with("terminal/") && !self.config.executable() {
            return self
                .out
                .respond(id, Err(RpcError::method_not_found(method)));
        }
        let policy = self.config.policy.clone();
        let policy = &policy;
        let result = match method {
            "session/request_permission" => {
                let Some(request) = PermissionRequest::parse(&params) else {
                    return self.out.respond(
                        id,
                        Err(RpcError::invalid_params(
                            "a permission request needs a tool call and options",
                        )),
                    );
                };
                let permission = NEXT_PERMISSION.fetch_add(1, Ordering::Relaxed);
                match policy.decide(&request) {
                    Verdict::Answer(outcome) => {
                        anyhow::ensure!(request.allows(&outcome), "invalid ACP permission choice");
                        self.out.respond(id, Ok(json!({ "outcome": outcome })))?;

                        self.emit(AcpEvent::PermissionResolved {
                            id: permission,
                            request,
                            outcome,
                            resolver: Resolver::Policy,
                        });
                    }
                    Verdict::Ask => {
                        anyhow::ensure!(
                            self.permissions.len() < 32,
                            "too many pending ACP permissions"
                        );
                        self.permissions.insert(
                            permission,
                            Waiting {
                                rpc_id: id,
                                request: request.clone(),
                            },
                        );
                        self.emit(AcpEvent::PermissionRequested {
                            id: permission,
                            request,
                        });
                    }
                }
                return Ok(());
            }
            "fs/read_text_file" if self.config.readable() => {
                return self.request_service(id, method, params);
            }
            "fs/write_text_file" if self.config.writable() => {
                return self.request_service(id, method, params);
            }
            "terminal/create" => return self.request_service(id, method, params),
            "terminal/output" => self.terminals.output(&params),
            "terminal/kill" => self.terminals.kill(&params),
            "terminal/release" => self.terminals.release(&params),
            "terminal/wait_for_exit" => {
                // Commands can run for minutes: answer from a task of its own.
                let terminals = self.terminals.clone();
                anyhow::ensure!(self.waiters.len() < 32, "too many ACP terminal waiters");
                let job = self
                    .waiters
                    .spawn(async move { terminals.wait_for_exit(&params).await });
                self.waiting_ids.insert(job.id(), id);
                return Ok(());
            }
            other => Err(RpcError::method_not_found(other)),
        };
        self.out.respond(id, result)
    }
}
