//! Approval is an operation-scoped future. Only the connection actor can
//! consume its result, and only while its original prompt is active.
use super::*;
use crate::acp::fs::Target;
use std::{fmt, pin::Pin};
use tokio::task::{Id, JoinError, JoinSet};

/// Validated arguments. Paths are absolute. Callbacks see sensitive data.
#[derive(Clone)]
#[non_exhaustive]
pub enum HostAction {
    Read {
        path: PathBuf,
        line: usize,
        limit: Option<usize>,
    },
    Write {
        path: PathBuf,
        content: String,
    },
    Terminal {
        command: String,
        args: Vec<String>,
        cwd: PathBuf,
        env: Vec<(String, String)>,
        output_byte_limit: usize,
    },
}

/// One request on one connection. IDs are local to the current host process.
/// The callback receives a copy. Editing it cannot redirect execution.
#[derive(Clone)]
#[non_exhaustive]
pub struct HostRequest {
    pub session_id: String,
    pub connection_id: u64,
    pub operation_id: u64,
    pub turn: u64,
    pub workspace: PathBuf,
    pub action: HostAction,
}

impl fmt::Debug for HostAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read { .. } => "Read",
            Self::Write { .. } => "Write",
            Self::Terminal { .. } => "Terminal",
        })
    }
}
impl fmt::Debug for HostRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostRequest")
            .field("operation_id", &self.operation_id)
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

/// Applies only to the submitted operation. No persistent grants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostDecision {
    Allow,
    Deny,
}

type Decision = Pin<Box<dyn Future<Output = HostDecision> + Send>>;
pub(super) type Authorizer = Arc<dyn Fn(HostRequest) -> Decision + Send + Sync>;

impl Config {
    /// Install or replace the decision function for enabled host services.
    /// Return promptly from each poll. The future is dropped on cancellation.
    /// Use a fresh oneshot channel per approval and deny on receiver error.
    pub fn authorize_host<F, Fut>(&mut self, decide: F)
    where
        F: Fn(HostRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = HostDecision> + Send + 'static,
    {
        self.authorizer = Some(Arc::new(move |request| Box::pin(decide(request))));
    }
}

type Approved = Result<(HostAction, Target), RpcError>;
type Completion = Result<(Id, Approved), JoinError>;

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

pub(super) struct Approvals {
    connection: u64,
    next: u64,
    pub(super) jobs: JoinSet<Approved>,
    pending: HashMap<Id, Value>,
}
impl Approvals {
    pub(super) fn new() -> Self {
        Self {
            connection: NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed),
            next: 0,
            jobs: JoinSet::new(),
            pending: HashMap::new(),
        }
    }
    pub(super) fn contains(&self, id: &Value) -> bool {
        self.pending.values().any(|rpc| rpc == id)
    }
    pub(super) fn cancel(&mut self, out: &Outgoing) -> anyhow::Result<()> {
        self.jobs.abort_all();
        for (_, rpc) in self.pending.drain() {
            out.respond(rpc, Err(RpcError::new(-32800, "operation cancelled")))?;
        }
        Ok(())
    }
}

impl Engine {
    pub(super) fn request_service(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> anyhow::Result<()> {
        let Some((turn, _)) = self.turn else {
            anyhow::bail!("inactive ACP turn")
        };
        let Some(decide) = self.config.authorizer.clone() else {
            anyhow::bail!("host services unavailable")
        };
        let workspace = self
            .workspace
            .clone()
            .context("host workspace unavailable")?;
        let root = workspace.root()?.to_owned();
        let timeout = self.config.authorization_timeout;
        let pending = &mut self.approvals;
        if pending.jobs.len() >= 16 {
            return self
                .out
                .respond(id, Err(RpcError::internal("host approval queue full")));
        }
        pending.next = pending
            .next
            .checked_add(1)
            .context("operation IDs exhausted")?;
        let operation_id = pending.next;
        let connection_id = pending.connection;
        let session_id = self.session_id.clone();
        let method = method.to_owned();
        let task = pending.jobs.spawn(async move {
            let prepared = tokio::task::spawn_blocking(move || workspace.prepare(&method, &params))
                .await
                .map_err(|_| RpcError::internal("host validation failed"))?;
            let (action, target) = prepared?;
            let request = HostRequest {
                session_id,
                connection_id,
                operation_id,
                turn,
                workspace: root,
                action: action.clone(),
            };
            match tokio::time::timeout(timeout, decide(request)).await {
                Ok(HostDecision::Allow) => Ok((action, target)),
                Ok(HostDecision::Deny) => Err(RpcError::new(-32003, "host denied operation")),
                Err(_) => Err(RpcError::new(-32003, "host approval expired")),
            }
        });
        pending.pending.insert(task.id(), id);
        Ok(())
    }

    pub(super) async fn finish_service(&mut self, completed: Completion) -> anyhow::Result<()> {
        let (task, result) = completed.unwrap_or_else(|err| {
            (
                err.id(),
                Err(RpcError::internal("host approval interrupted")),
            )
        });
        // A cancelled task can already have queued an Allow. Its ID was
        // removed when the actor handled cancellation or the turn ended.
        let Some(id) = self.approvals.pending.remove(&task) else {
            return Ok(());
        };
        let response = match result {
            Err(err) => Err(err),
            Ok((action, target)) => {
                let workspace = self
                    .workspace
                    .as_ref()
                    .context("host workspace unavailable")?;
                workspace.execute(action, target, &self.terminals).await
            }
        };
        self.out.respond(id, response)
    }
}
