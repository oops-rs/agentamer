//! JSON-RPC operations on a caller-authenticated Codex WebSocket.
//! Delivery, retries and authorization are the embedding application's.
use std::{fmt, path::Path, time::Duration};

use super::ws::{WebSocket, WsReader, WsWriter};
use super::{ExpectedHook, ExpectedHookSource, canonical_plain_path};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(thiserror::Error)]
pub enum RpcError {
    #[error("Codex app-server connection: {0}")]
    Io(#[from] std::io::Error),
    #[error("Codex app-server connection: {0}")]
    Protocol(String),
    #[error("Codex app-server answered {method} with error {code}: {message}")]
    Rpc {
        method: String,
        code: i64,
        message: String,
    },
    #[error("Codex thread is not loaded in the app-server")]
    NotLoaded(String),
}

impl fmt::Debug for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLoaded(_) => f.write_str("NotLoaded(<redacted>)"),
            Self::Io(error) => f.debug_tuple("Io").field(&error.kind()).finish(),
            // Only fixed local protocol diagnostics and classified RPC errors.
            Self::Protocol(_) | Self::Rpc { .. } => fmt::Display::fmt(self, f),
        }
    }
}

impl RpcError {
    fn from_rpc(method: &str, thread: &str, error: &Value) -> Self {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
        let message = error.get("message").and_then(Value::as_str).unwrap_or("");
        if message.starts_with("thread not loaded") || message.starts_with("thread not found") {
            // A caller may have obtained the thread ID from another RPC.
            let valid = thread.len() <= 128
                && thread
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
            return Self::NotLoaded(if valid { thread } else { "<invalid id>" }.into());
        }
        // Even a short server message can contain a token. Retain only
        // recognized categories, never the free-form suffix or error data.
        let safe = if message.starts_with("expected active turn id") {
            "expected active turn id mismatch"
        } else if message.starts_with("no active turn to steer") {
            "no active turn to steer"
        } else if message.starts_with("no active turn") {
            "no active turn"
        } else {
            match code {
                -32601 => "method not found",
                -32602 => "invalid parameters",
                -32603 => "internal error",
                _ => "request failed",
            }
        };
        Self::Rpc {
            method: method.to_string(),
            code,
            message: safe.into(),
        }
    }
}

/// `thread.status.type`.
#[derive(Clone, PartialEq, Eq)]
pub enum ThreadState {
    Idle,
    Active { flags: Vec<String> },
    NotLoaded,
    SystemError,
    Other(String),
}

impl fmt::Debug for ThreadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Idle => f.write_str("Idle"),
            Self::NotLoaded => f.write_str("NotLoaded"),
            Self::SystemError => f.write_str("SystemError"),
            Self::Other(_) => f.write_str("Other(<redacted>)"),
            Self::Active { flags } => f
                .debug_struct("Active")
                .field("flag_count", &flags.len())
                .finish(),
        }
    }
}

impl ThreadState {
    fn parse(status: &Value) -> Self {
        match status.get("type").and_then(Value::as_str).unwrap_or("") {
            "idle" => Self::Idle,
            "active" => Self::Active {
                flags: status
                    .get("activeFlags")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "notLoaded" => Self::NotLoaded,
            "systemError" => Self::SystemError,
            other => Self::Other(other.to_string()),
        }
    }
}

/// One row of Codex's `model/list`: supported launch settings. A list
/// the row leaves out is `None`, unknown, and judged by Codex itself.
#[derive(Clone, PartialEq, Eq)]
pub struct CodexModel {
    pub id: String,
    pub is_default: bool,
    /// `supportedReasoningEfforts[].reasoningEffort`.
    pub efforts: Option<Vec<String>>,
    /// Service tier ids beyond standard: `serviceTiers[].id`, or an older
    /// catalog's bare `additionalSpeedTiers`.
    pub tiers: Option<Vec<String>>,
}

impl fmt::Debug for CodexModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexModel")
            .field("id", &"<redacted>")
            .field("is_default", &self.is_default)
            .field("effort_count", &self.efforts.as_ref().map(Vec::len))
            .field("tier_count", &self.tiers.as_ref().map(Vec::len))
            .finish()
    }
}

impl CodexModel {
    pub fn from_row(row: &Value) -> Option<Self> {
        let id = row.get("id").or_else(|| row.get("model"))?.as_str()?;
        let strings = |list: &Value, key: Option<&str>| -> Vec<String> {
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| match key {
                    Some(key) => item.get(key)?.as_str(),
                    None => item.as_str(),
                })
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .collect()
        };
        let efforts = row
            .get("supportedReasoningEfforts")
            .filter(|list| list.as_array().is_some_and(|list| !list.is_empty()))
            .map(|list| strings(list, Some("reasoningEffort")))
            .filter(|efforts| !efforts.is_empty());
        let tiers = match (row.get("serviceTiers"), row.get("additionalSpeedTiers")) {
            (Some(modern), _) if modern.as_array().is_some_and(|l| !l.is_empty()) => {
                Some(strings(modern, Some("id")))
            }
            (_, Some(older)) if older.as_array().is_some_and(|l| !l.is_empty()) => {
                Some(strings(older, None))
            }
            // Listed, and empty: standard speed alone.
            (modern, older)
                if modern.is_some_and(Value::is_array) || older.is_some_and(Value::is_array) =>
            {
                Some(Vec::new())
            }
            _ => None,
        };
        Some(Self {
            id: id.to_owned(),
            is_default: row.get("isDefault").and_then(Value::as_bool) == Some(true),
            efforts,
            tiers,
        })
    }
}

/// Codex's sandbox, by the two names its app-server uses for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexSandbox {
    ReadOnly,
    WorkspaceWrite,
}

impl CodexSandbox {
    /// `sandbox` of `thread/start` and `thread/resume`.
    pub fn mode(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }

    /// `sandbox.type` of a thread's reported settings, and
    /// `sandboxPolicy.type` of `thread/settings/update`.
    pub fn policy(self) -> &'static str {
        match self {
            Self::ReadOnly => "readOnly",
            Self::WorkspaceWrite => "workspaceWrite",
        }
    }
}

/// Native thread options. Selecting a policy and checking the effective
/// settings returned by a managed app-server belong to the caller.
#[derive(Clone, Copy)]
pub struct Review {
    pub approval_policy: &'static str,
    pub sandbox: CodexSandbox,
    pub approvals_reviewer: &'static str,
}

impl Review {
    /// These overrides apply on first load only.
    pub fn apply(self, params: &mut Value) {
        params["approvalPolicy"] = json!(self.approval_policy);
        params["sandbox"] = json!(self.sandbox.mode());
        params["approvalsReviewer"] = json!(self.approvals_reviewer);
    }
}

/// In ascending order of diagnostic priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum HookCoverageState {
    Verified,
    Unknown,
    Missing,
    Disabled,
    Untrusted,
}

/// A fixed, non-sensitive explanation of a hook observation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookCoverageReason {
    Verified,
    Unavailable,
    InvalidExpectation,
    MissingUserHookKey,
    DuplicateHandlers,
    MissingOrConflictingHookKey,
    Disabled,
    TrustOrHashMismatch,
    InvalidTrustMetadata,
    IncompatibleHandler,
    NoMatchingHandler,
}

impl HookCoverageReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unavailable => "unavailable",
            Self::InvalidExpectation => "invalid expectation",
            Self::MissingUserHookKey => "missing user hook key",
            Self::DuplicateHandlers => "duplicate handlers",
            Self::MissingOrConflictingHookKey => "missing or conflicting hook key",
            Self::Disabled => "disabled",
            Self::TrustOrHashMismatch => "trust or hash mismatch",
            Self::InvalidTrustMetadata => "invalid trust metadata",
            Self::IncompatibleHandler => "incompatible handler",
            Self::NoMatchingHandler => "no matching handler",
        }
    }
}

/// Only fixed labels are retained. Neither the RPC response nor the launch
/// metadata (which can include paths in hook keys) belongs in diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventHookCoverage {
    pub event: &'static str,
    pub state: HookCoverageState,
    pub reason: HookCoverageReason,
}

/// What the server's hook listing covered. Workspace results cannot
/// establish which hooks are active for a particular thread.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookCoverageScope {
    Unavailable,
    Thread,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCoverageReport {
    pub scope: HookCoverageScope,
    pub overall: HookCoverageState,
    pub events: Vec<EventHookCoverage>,
    pub warnings_count: usize,
}

impl HookCoverageReport {
    fn unknown(expected: &[ExpectedHook]) -> Self {
        Self {
            scope: HookCoverageScope::Unavailable,
            overall: HookCoverageState::Unknown,
            events: expected
                .iter()
                .map(|hook| EventHookCoverage {
                    event: event_names(&hook.event).0,
                    state: HookCoverageState::Unknown,
                    reason: HookCoverageReason::Unavailable,
                })
                .collect(),
            warnings_count: 0,
        }
    }
}

fn event_names(event: &str) -> (&'static str, &'static str) {
    match event {
        "SessionStart" => ("SessionStart", "sessionStart"),
        "UserPromptSubmit" => ("UserPromptSubmit", "userPromptSubmit"),
        "Stop" => ("Stop", "stop"),
        _ => ("Unknown", ""),
    }
}

fn check_event(
    expected: &ExpectedHook,
    hooks: &[Value],
    is_owned_command: &impl Fn(&str) -> bool,
) -> EventHookCoverage {
    use HookCoverageState::*;
    let (event, wire) = event_names(&expected.event);
    let outcome = |state, reason| EventHookCoverage {
        event,
        state,
        reason,
    };
    if wire.is_empty() || expected.expected_hash.is_empty() {
        return outcome(Unknown, HookCoverageReason::InvalidExpectation);
    }
    let source = match expected.source {
        ExpectedHookSource::SessionFlags => "sessionFlags",
        ExpectedHookSource::User => "user",
    };
    if expected.source == ExpectedHookSource::User
        && expected.key.as_deref().is_none_or(str::is_empty)
    {
        return outcome(Unknown, HookCoverageReason::MissingUserHookKey);
    }
    let mut runnable = 0;
    let mut best = None;
    for h in hooks {
        if !(h["eventName"] == wire || h["eventName"] == event)
            || !matches!(h["source"].as_str(), Some("user" | "sessionFlags"))
        {
            continue;
        }
        let exact = h["currentHash"] == expected.expected_hash;
        let ours = exact || h["command"].as_str().is_some_and(is_owned_command);
        let trusted = h["trustStatus"] == "trusted";
        let command = h["handlerType"] == "command";
        if ours && command && trusted && h["enabled"] == true {
            runnable += 1;
            if runnable > 1 {
                return outcome(Unknown, HookCoverageReason::DuplicateHandlers);
            }
        }
        if h["source"] != source {
            continue;
        }
        let pinned = match (&expected.key, h.get("key")) {
            (Some(key), Some(actual)) if actual == key => true,
            (Some(_), _) if exact => {
                return outcome(Unknown, HookCoverageReason::MissingOrConflictingHookKey);
            }
            (Some(_), _) => continue,
            _ => false,
        };
        if !ours && !pinned {
            continue;
        }
        let result = if h["enabled"] == false {
            outcome(Disabled, HookCoverageReason::Disabled)
        } else if matches!(h["trustStatus"].as_str(), Some("modified" | "untrusted"))
            || (h["currentHash"].is_string() && !exact)
        {
            outcome(Untrusted, HookCoverageReason::TrustOrHashMismatch)
        } else if !trusted || !exact || h["enabled"] != true {
            outcome(Unknown, HookCoverageReason::InvalidTrustMetadata)
        } else if !command
            || h.get("async").is_some_and(|v| v != false)
            || !h["matcher"].is_null()
            || h.get("timeoutSec")
                .is_some_and(|v| v.as_u64().is_none_or(|t| t < expected.timeout_sec))
        {
            outcome(Unknown, HookCoverageReason::IncompatibleHandler)
        } else {
            outcome(Verified, HookCoverageReason::Verified)
        };
        // A stale, non-runnable declaration must not mask a verified one.
        if best.as_ref().is_none_or(|prev: &EventHookCoverage| {
            prev.state != Verified && (result.state == Verified || result.state > prev.state)
        }) {
            best = Some(result);
        }
    }
    best.unwrap_or_else(|| outcome(Missing, HookCoverageReason::NoMatchingHandler))
}

fn hook_row<'a>(result: &'a Value, by_thread: bool, cwd: Option<&Path>) -> Option<&'a Value> {
    let rows = result["data"].as_array()?;
    if by_thread && rows.len() != 1 {
        return None;
    }
    let Some(cwd) = cwd else {
        return (rows.len() == 1).then(|| &rows[0]);
    };
    if rows
        .iter()
        .any(|row| row["cwd"].as_str().is_none_or(str::is_empty))
    {
        return None;
    }
    let target = canonical_plain_path(cwd);
    let mut matches = rows.iter().filter(|row| {
        row["cwd"]
            .as_str()
            .is_some_and(|dir| canonical_plain_path(Path::new(dir)) == target)
    });
    let row = matches.next()?;
    matches.next().is_none().then_some(row)
}

pub(super) fn verify_hook_coverage(
    result: &Value,
    by_thread: bool,
    cwd: Option<&Path>,
    expected: &[ExpectedHook],
    is_owned_command: &impl Fn(&str) -> bool,
) -> HookCoverageReport {
    use HookCoverageState::*;
    let Some(row) = hook_row(result, by_thread, cwd) else {
        return HookCoverageReport::unknown(expected);
    };
    let Some(hooks) = row["hooks"].as_array() else {
        return HookCoverageReport::unknown(expected);
    };
    if row
        .get("errors")
        .is_some_and(|v| v.as_array().is_none_or(|errors| !errors.is_empty()))
        || row.get("warnings").is_some_and(|v| !v.is_array())
        || hooks.iter().any(|h| match h["source"].as_str() {
            Some("sessionFlags" | "user") => !h["eventName"].is_string(),
            Some(_) => false,
            None => true,
        })
    {
        return HookCoverageReport::unknown(expected);
    }
    let events: Vec<_> = expected
        .iter()
        .map(|hook| check_event(hook, hooks, is_owned_command))
        .collect();
    HookCoverageReport {
        scope: if by_thread {
            HookCoverageScope::Thread
        } else {
            HookCoverageScope::Workspace
        },
        overall: events.iter().map(|e| e.state).max().unwrap_or(Unknown),
        events,
        warnings_count: row["warnings"].as_array().map_or(0, Vec::len),
    }
}

pub struct Client {
    ws: WebSocket,
    next_id: u64,
}

impl Client {
    pub async fn initialize(
        ws: WebSocket,
        name: &str,
        version: &str,
        experimental: bool,
    ) -> Result<Self, RpcError> {
        let mut server = Self { ws, next_id: 1 };
        let mut params = json!({"clientInfo":{"name":name,"version":version}});
        if experimental {
            params["capabilities"] = json!({"experimentalApi":true});
        }
        server.request("initialize", "", params).await?;
        server.notify("initialized", json!({})).await?;
        Ok(server)
    }

    pub fn into_split(self) -> (WsReader, WsWriter) {
        self.ws.into_split()
    }
    async fn notify(&mut self, method: &str, params: Value) -> Result<(), RpcError> {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.ws.send_text(&msg.to_string()).await?;
        Ok(())
    }

    /// One request; notifications and server requests that arrive first
    /// are skipped. `thread` names the thread errors are about.
    async fn request(
        &mut self,
        method: &str,
        thread: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.ws.send_text(&msg.to_string()).await?;
        loop {
            let text = self.ws.recv_text().await?;
            let Ok(reply) = serde_json::from_str::<Value>(&text) else {
                // Malformed replies can echo secrets or prompt text.
                return Err(RpcError::Protocol("not JSON".into()));
            };
            if reply.get("method").is_some() || reply.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                return Err(RpcError::from_rpc(method, thread, error));
            }
            return reply
                .get("result")
                .cloned()
                .ok_or_else(|| RpcError::Protocol("missing result".into()));
        }
    }

    /// Best-effort diagnostics on a dedicated connection. With a thread ID,
    /// only query that thread and use any supplied cwd to check the reply.
    /// Pass no thread ID to query workspace coverage separately.
    /// Discard the connection after a timeout since a write may have been interrupted.
    pub async fn check_hook_coverage(
        &mut self,
        thread_id: Option<&str>,
        cwd: Option<&Path>,
        expected: &[ExpectedHook],
    ) -> HookCoverageReport {
        self.check_hook_coverage_with_owner(thread_id, cwd, expected, |_| false)
            .await
    }

    /// As [Self::check_hook_coverage], also recognizing commands belonging to
    /// this host. Recognition can reveal drift or duplicate handlers across
    /// layers. It never substitutes for a matching hash and trust metadata.
    pub async fn check_hook_coverage_with_owner<F>(
        &mut self,
        thread_id: Option<&str>,
        cwd: Option<&Path>,
        expected: &[ExpectedHook],
        is_owned_command: F,
    ) -> HookCoverageReport
    where
        F: Fn(&str) -> bool,
    {
        let params = match thread_id {
            Some(id) if super::valid_session_id(id) => json!({"threadId":id}),
            Some(_) => return HookCoverageReport::unknown(expected),
            None => {
                let Some(dir) = cwd.and_then(Path::to_str).filter(|dir| !dir.is_empty()) else {
                    return HookCoverageReport::unknown(expected);
                };
                json!({"cwds":[dir]})
            }
        };
        let query = self.request("hooks/list", thread_id.unwrap_or_default(), params);
        match tokio::time::timeout(Duration::from_secs(3), query).await {
            Ok(Ok(result)) => verify_hook_coverage(
                &result,
                thread_id.is_some(),
                cwd,
                expected,
                &is_owned_command,
            ),
            Ok(Err(_)) => HookCoverageReport::unknown(expected),
            Err(_) => {
                tracing::debug!("Codex hook discovery timed out, discard the connection");
                HookCoverageReport::unknown(expected)
            }
        }
    }

    /// The first page suffices: a continuation also rules out a proven idle daemon.
    pub async fn has_loaded_threads(&mut self) -> Result<bool, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            data: Vec<String>,
            next_cursor: Option<String>,
        }
        let result = self
            .request("thread/loaded/list", "", json!({"limit": 1}))
            .await?;
        let page: Page = serde_json::from_value(result)
            .map_err(|_| RpcError::Protocol("thread/loaded/list: invalid page".into()))?;
        Ok(!page.data.is_empty() || page.next_cursor.is_some())
    }

    /// Codex's `model/list` catalog, hidden models included.
    pub async fn models(&mut self) -> Result<Vec<CodexModel>, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            data: Vec<Value>,
            next_cursor: Option<String>,
        }

        let mut models = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut cursor = None;
        loop {
            let result = self
                .request(
                    "model/list",
                    "",
                    json!({"includeHidden": true, "cursor": cursor}),
                )
                .await?;
            let page: Page = serde_json::from_value(result)
                .map_err(|_| RpcError::Protocol("model/list: invalid page".into()))?;
            for row in &page.data {
                models.push(CodexModel::from_row(row).ok_or_else(|| {
                    RpcError::Protocol("model/list: a model without an id".into())
                })?);
            }
            let Some(next) = page.next_cursor else {
                return Ok(models);
            };
            if !seen.insert(next.clone()) {
                return Err(RpcError::Protocol("model/list repeated its cursor".into()));
            }
            cursor = Some(next);
        }
    }

    /// The returned object is the server's actual settings, which may differ
    /// from the request. Always check it before handing off to a terminal.
    pub async fn start_thread(
        &mut self,
        cwd: &std::path::Path,
        review: Option<Review>,
    ) -> Result<(String, Value), RpcError> {
        let cwd = cwd
            .to_str()
            .ok_or_else(|| RpcError::Protocol("non-UTF-8 workspace".into()))?;
        let mut params = json!({"cwd":cwd});
        if let Some(review) = review {
            review.apply(&mut params);
        }
        let result = self.request("thread/start", "", params).await?;
        let id = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .filter(|id| super::valid_session_id(id))
            .map(str::to_owned)
            .ok_or_else(|| RpcError::Protocol("thread/start returned no valid thread ID".into()))?;

        Ok((id, result))
    }

    pub async fn resume_thread(
        &mut self,
        id: &str,
        review: Option<Review>,
    ) -> Result<Value, RpcError> {
        if !super::valid_session_id(id) {
            return Err(RpcError::Protocol(
                "thread/resume requires a valid thread ID".into(),
            ));
        }
        let mut params = json!({"threadId":id,"excludeTurns":true});
        if let Some(review) = review {
            review.apply(&mut params);
        }
        let result = self.request("thread/resume", id, params).await?;
        if result.pointer("/thread/id").and_then(Value::as_str) != Some(id) {
            return Err(RpcError::Protocol(
                "thread/resume returned a mismatched thread ID".into(),
            ));
        }
        Ok(result)
    }

    pub async fn update_review(&mut self, id: &str, review: Review) -> Result<(), RpcError> {
        self.request(
            "thread/settings/update",
            id,
            json!({
                "threadId": id,
                "approvalPolicy": review.approval_policy,
                "approvalsReviewer": review.approvals_reviewer,
                "sandboxPolicy": {"type": review.sandbox.policy()},
            }),
        )
        .await?;

        Ok(())
    }

    pub async fn update_model(
        &mut self,
        id: &str,
        model: Option<&str>,
        effort: Option<&str>,
        service_tier: Option<&str>,
    ) -> Result<(), RpcError> {
        let mut params = json!({"threadId": id});
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        if let Some(tier) = service_tier {
            params["serviceTier"] = json!(tier);
        }
        self.request("thread/settings/update", id, params).await?;
        Ok(())
    }

    pub async fn interrupt(&mut self, thread: &str, turn: &str) -> Result<(), RpcError> {
        self.request(
            "turn/interrupt",
            thread,
            json!({"threadId": thread, "turnId": turn}),
        )
        .await?;
        Ok(())
    }
    pub async fn inject_context(&mut self, id: &str, text: &str) -> Result<(), RpcError> {
        self.request(
            "thread/inject_items",
            id,
            json!({
                "threadId": id,
                "items": [{
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": text}]
                }]
            }),
        )
        .await?;
        Ok(())
    }

    /// Give the thread the name the TUI and `codex resume` show for it.
    pub async fn name_thread(&mut self, id: &str, name: &str) -> Result<(), RpcError> {
        self.request("thread/name/set", id, json!({"threadId": id, "name": name}))
            .await?;
        Ok(())
    }

    pub async fn archive_thread(&mut self, id: &str) -> Result<(), RpcError> {
        self.request("thread/archive", id, json!({"threadId": id}))
            .await?;
        Ok(())
    }

    pub async fn thread_state(&mut self, thread: &str) -> Result<ThreadState, RpcError> {
        let r = self
            .request("thread/read", thread, json!({"threadId": thread}))
            .await?;
        let status = r
            .pointer("/thread/status")
            .ok_or_else(|| RpcError::Protocol("thread/read: no thread.status".into()))?;
        Ok(ThreadState::parse(status))
    }

    /// The running turn's id, newest turn first.
    pub async fn active_turn(&mut self, thread: &str) -> Result<Option<String>, RpcError> {
        let r = self
            .request(
                "thread/turns/list",
                thread,
                json!({"threadId": thread, "limit": 1, "itemsView": "notLoaded"}),
            )
            .await?;
        let turns = r["data"]
            .as_array()
            .ok_or_else(|| RpcError::Protocol("thread/turns/list: missing data".into()))?;
        let Some(turn) = turns.first() else {
            return Ok(None);
        };
        match turn["status"].as_str() {
            Some("inProgress") => turn["id"]
                .as_str()
                .filter(|id| valid_turn_id(id))
                .map(|id| Some(id.to_owned()))
                .ok_or_else(|| RpcError::Protocol("active turn has an invalid ID".into())),
            Some("completed" | "interrupted" | "failed") => Ok(None),
            _ => Err(RpcError::Protocol(
                "thread/turns/list: unknown turn status".into(),
            )),
        }
    }

    pub async fn turn_start(&mut self, thread: &str, text: &str) -> Result<String, RpcError> {
        let r = self
            .request(
                "turn/start",
                thread,
                json!({"threadId": thread, "input": [{"type": "text", "text": text}]}),
            )
            .await?;
        if r.pointer("/turn/id").is_none() {
            return Err(RpcError::Protocol(
                "turn/start returned no nested turn ID".into(),
            ));
        }
        returned_turn_id(&r)
    }

    pub async fn turn_steer(
        &mut self,
        thread: &str,
        turn: &str,
        text: &str,
    ) -> Result<String, RpcError> {
        let r = self
            .request(
                "turn/steer",
                thread,
                json!({
                    "threadId": thread,
                    "expectedTurnId": turn,
                    "input": [{"type": "text", "text": text}],
                }),
            )
            .await?;
        returned_turn_id(&r)
    }
}

fn valid_turn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.trim() == id
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn returned_turn_id(result: &Value) -> Result<String, RpcError> {
    let nested = result.pointer("/turn/id");
    let flat = result.get("turnId");
    // Compare before converting to strings so a malformed field cannot
    // be discarded in favor of a valid one.
    if let (Some(a), Some(b)) = (nested, flat)
        && a != b
    {
        return Err(RpcError::Protocol("conflicting turn IDs".into()));
    }
    nested
        .or(flat)
        .and_then(Value::as_str)
        .filter(|id| valid_turn_id(id))
        .map(str::to_owned)
        .ok_or_else(|| RpcError::Protocol("missing or invalid turn ID".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExpectedHookSource::{SessionFlags, User};
    use HookCoverageState::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    fn fixture(sources: [ExpectedHookSource; 3]) -> ([ExpectedHook; 3], Value) {
        let events = ["SessionStart", "UserPromptSubmit", "Stop"];
        let expected: [_; 3] = std::array::from_fn(|i| ExpectedHook {
            event: events[i].into(),
            source: sources[i],
            key: Some(format!("/private/{i}")),
            expected_hash: format!("hash{i}"),
            timeout_sec: 10,
        });
        let hooks = expected.each_ref().map(|h| {
            json!({
                "eventName":event_names(&h.event).1, "source":h.source, "key": h.key,
                "currentHash":h.expected_hash, "trustStatus":"trusted", "enabled":true,
                "handlerType":"command", "async":false, "matcher":null, "timeoutSec":10,
                "command":"my-host hook secret"
            })
        });
        (
            expected,
            json!({"data":[{"hooks":hooks,"cwd":"/work","errors":[],"warnings":[]}]}),
        )
    }

    fn owned(command: &str) -> bool {
        command.starts_with("my-host hook ")
    }

    fn coverage(expected: &[ExpectedHook], list: &Value) -> HookCoverageState {
        verify_hook_coverage(list, true, None, expected, &owned).overall
    }

    #[test]
    fn verifies_all_three_session_hooks() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        assert_eq!(coverage(&expected, &list), Verified);
        list["data"][0]["hooks"][0]["eventName"] = json!("SessionStart");
        let report = verify_hook_coverage(&list, true, None, &expected, &owned);
        assert_eq!(report.overall, Verified);
        assert_eq!(report.events.len(), 3);
        assert!(
            report
                .events
                .iter()
                .all(|e| e.reason == HookCoverageReason::Verified)
        );
        assert_eq!(coverage(&[], &list), Unknown);
    }

    #[test]
    fn empty_hooks_cannot_prove_coverage() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["hooks"] = json!([]);
        list["data"][0]["warnings"] = json!(["secret"]);
        let report = verify_hook_coverage(&list, true, None, &expected, &owned);
        assert_eq!(report.overall, Missing);
        assert_eq!(report.warnings_count, 1);
        assert_eq!(report.events[0].reason.as_str(), "no matching handler");
        assert!(!format!("{report:?}").contains("secret"));
    }

    #[test]
    fn missing_stop_is_reported_by_event() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["hooks"].as_array_mut().unwrap().pop();
        let report = verify_hook_coverage(&list, true, None, &expected, &owned);
        assert_eq!(report.overall, Missing);
        assert_eq!(report.events[2].event, "Stop");
        assert_eq!(report.events[2].state, Missing);
    }

    #[test]
    fn disabled_handler() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["hooks"][1]["enabled"] = false.into();
        assert_eq!(coverage(&expected, &list), Disabled);
    }

    #[test]
    fn modified_handler() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["hooks"][1]["trustStatus"] = "modified".into();
        assert_eq!(coverage(&expected, &list), Untrusted);
    }

    #[test]
    fn untrusted_or_changed_hash() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["hooks"][2]["trustStatus"] = "untrusted".into();
        assert_eq!(coverage(&expected, &list), Untrusted);
        list["data"][0]["hooks"][2]["trustStatus"] = "trusted".into();
        list["data"][0]["hooks"][2]["currentHash"] = "changed".into();
        assert_eq!(coverage(&expected, &list), Untrusted);
    }

    #[test]
    fn user_layer_can_cover_all_events() {
        let (expected, list) = fixture([User; 3]);
        assert_eq!(coverage(&expected, &list), Verified);
    }

    #[test]
    fn mixed_layers_require_the_expected_source() {
        let (expected, mut list) = fixture([User, SessionFlags, User]);
        assert_eq!(coverage(&expected, &list), Verified);
        list["data"][0]["hooks"][0]["source"] = "sessionFlags".into();
        assert_eq!(coverage(&expected, &list), Missing);
        list["data"][0]["hooks"]
            .as_array_mut()
            .unwrap()
            .retain(|h| h["source"] != "user");
        assert_eq!(coverage(&expected, &list), Missing);
    }

    #[test]
    fn unrelated_hooks_neither_interfere_nor_substitute() {
        let (expected, mut list) = fixture([User; 3]);
        for source in ["project", "plugin", "mdm", "system", "user"] {
            let mut other = list["data"][0]["hooks"][0].clone();
            other["source"] = source.into();
            if source == "user" {
                other["key"] = "unrelated".into();
                other["command"] = "unrelated".into();
                other["currentHash"] = "other".into();
            }
            other["trustStatus"] = "untrusted".into();
            list["data"][0]["hooks"].as_array_mut().unwrap().push(other);
        }
        assert_eq!(coverage(&expected, &list), Verified);
        let hooks = list["data"][0]["hooks"].as_array_mut().unwrap();
        hooks.remove(0);
        for h in hooks {
            h["trustStatus"] = "trusted".into();
        }
        assert_eq!(coverage(&expected, &list), Missing);
    }

    #[test]
    fn trusted_handlers_for_wrong_events_are_missing() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        for h in list["data"][0]["hooks"].as_array_mut().unwrap() {
            h["eventName"] = "preToolUse".into();
        }
        assert_eq!(coverage(&expected, &list), Missing);
    }

    #[test]
    fn only_duplicate_runnable_owned_handlers_conflict() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        let mut other = list["data"][0]["hooks"][0].clone();
        other["source"] = "user".into();
        other["command"] = "echo my-host hook".into();
        other["currentHash"] = "other".into();
        list["data"][0]["hooks"].as_array_mut().unwrap().push(other);
        assert_eq!(coverage(&expected, &list), Verified);
        list["data"][0]["hooks"][3]["command"] = "my-host hook start".into();
        assert_eq!(coverage(&expected, &list), Unknown);
        list["data"][0]["hooks"][3]["enabled"] = false.into();
        assert_eq!(coverage(&expected, &list), Verified);
    }

    #[tokio::test]
    async fn caller_can_detect_duplicates_without_granting_trust() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        let hooks = list["data"][0]["hooks"].as_array_mut().unwrap();
        let mut drifted = hooks[0].clone();
        drifted["source"] = "user".into();
        drifted["currentHash"] = "changed".into();
        hooks.push(drifted);
        let reply = json!({"id":1,"result":list}).to_string();
        let (mut client, _stream) = peer(&[&reply]).await;
        assert_eq!(
            client
                .check_hook_coverage(None, Some(Path::new("/work")), &expected)
                .await
                .overall,
            Verified
        );
        let (mut client, _stream) = peer(&[&reply]).await;
        let report = client
            .check_hook_coverage_with_owner(None, Some(Path::new("/work")), &expected, owned)
            .await;
        assert_eq!(report.overall, Unknown);
        assert_eq!(
            report.events[0].reason,
            HookCoverageReason::DuplicateHandlers
        );
    }

    async fn peer(replies: &[&str]) -> (Client, DuplexStream) {
        let (stream, mut peer) = tokio::io::duplex(8192);
        peer.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            .await
            .unwrap();
        for reply in replies {
            peer.write_all(&super::super::ws::client_frame(1, reply.as_bytes(), [0; 4]))
                .await
                .unwrap();
        }
        let ws = WebSocket::handshake(Box::new(stream)).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(peer.read_u8().await.unwrap());
        }
        (Client { ws, next_id: 1 }, peer)
    }

    #[tokio::test]
    async fn resume_rejects_invalid_ids_before_rpc() {
        let (mut client, _stream) = peer(&[]).await;
        for id in ["", " ", " thread", "thread ", "a\nb"] {
            assert!(matches!(
                client.resume_thread(id, None).await,
                Err(RpcError::Protocol(_))
            ));
        }
        assert_eq!(client.next_id, 1);
    }

    #[tokio::test]
    async fn resume_checks_returned_thread_identity() {
        for thread in [json!({"id":"secret"}), json!({}), Value::Null] {
            let reply = json!({"id":1,"result":{"thread":thread}}).to_string();
            let (mut client, _stream) = peer(&[&reply]).await;
            assert!(
                matches!(client.resume_thread("t", None).await, Err(RpcError::Protocol(message))
                if message == "thread/resume returned a mismatched thread ID")
            );
        }
        let (mut client, _stream) = peer(&[r#"{"id":1,"result":{"thread":{"id":"t"}}}"#]).await;
        assert!(client.resume_thread("t", None).await.is_ok());
    }

    #[tokio::test]
    async fn missing_result_or_identity_is_not_success() {
        let (mut client, _stream) = peer(&[r#"{"id":1}"#]).await;
        assert!(
            matches!(client.archive_thread("t").await, Err(RpcError::Protocol(msg)) if msg == "missing result")
        );
        for result in [
            Value::Null,
            json!({}),
            json!({"turnId":"","turn":{"id":""}}),
            json!({"turnId":1,"turn":{"id":1}}),
            json!({"turn":{"id":"\t"}}),
            json!({"turn":{"id":"a b"}}),
            json!({"turn":{"id":"a\0b"}}),
            json!({"turn":{"id":"a".repeat(129)}}),
            json!({"turnId":"  ","turn":{"id":"t2"}}),
            json!({"turnId":123,"turn":{"id":"t2"}}),
            json!({"turnId":"t2","turn":{"id":null}}),
            json!({"turnId":"t1","turn":{"id":"t2"}}),
        ] {
            let reply = json!({"id":1,"result":result}).to_string();
            let (mut client, _stream) = peer(&[&reply]).await;
            assert!(matches!(
                client.resume_thread("t", None).await,
                Err(RpcError::Protocol(_))
            ));
            let (mut client, _stream) = peer(&[&reply]).await;
            assert!(matches!(
                client.turn_start("t", "hi").await,
                Err(RpcError::Protocol(_))
            ));
            let (mut client, _stream) = peer(&[&reply]).await;
            assert!(matches!(
                client.turn_steer("t", "old", "hi").await,
                Err(RpcError::Protocol(_))
            ));
        }
    }

    #[tokio::test]
    async fn start_requires_a_valid_nested_id() {
        for id in [" ", "a\tb", "-flag", "a/b", &"x".repeat(129)] {
            let reply = json!({"id":1,"result":{"thread":{"id":id}}}).to_string();
            let (mut client, _stream) = peer(&[&reply]).await;
            assert!(matches!(
                client.start_thread(Path::new("/work"), None).await,
                Err(RpcError::Protocol(_))
            ));
        }
        let (mut client, _stream) = peer(&[r#"{"id":1,"result":{"turnId":"a"}}"#]).await;
        assert!(matches!(
            client.turn_start("t", "hi").await,
            Err(RpcError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn turn_ids_come_from_the_peer() {
        let (mut client, _stream) = peer(&[
            r#"{"id":1,"result":{"turn":{"id":"a"},"turnId":"a"}}"#,
            r#"{"id":2,"result":{"turnId":"b"}}"#,
            r#"{"id":3,"result":{"turn":{"id":"c"}}}"#,
        ])
        .await;
        assert_eq!(client.turn_start("t", "hi").await.unwrap(), "a");
        assert_eq!(client.turn_steer("t", "a", "hi").await.unwrap(), "b");
        assert_eq!(client.turn_steer("t", "b", "hi").await.unwrap(), "c");
    }

    async fn params(peer: &mut DuplexStream) -> Value {
        assert_eq!(peer.read_u8().await.unwrap(), 0x81);
        let len = peer.read_u8().await.unwrap() & 0x7f;
        assert!(len < 126);
        let mut mask = [0; 4];
        peer.read_exact(&mut mask).await.unwrap();
        let mut data = vec![0; len.into()];
        peer.read_exact(&mut data).await.unwrap();
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        let mut request: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(request["method"], "hooks/list");
        request["params"].take()
    }

    #[tokio::test(start_paused = true)]
    async fn unavailable_method_malformed_reply_and_timeout_are_unknown() {
        let (expected, _) = fixture([SessionFlags; 3]);
        for replies in [
            vec![r#"{"id":1,"error":{"code":-32601}}"#],
            vec!["bad JSON"],
            vec![],
        ] {
            let (mut client, _peer) = peer(&replies).await;
            assert_eq!(
                client
                    .check_hook_coverage(None, Some(Path::new("/work")), &expected)
                    .await
                    .overall,
                Unknown
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn never_query_unscoped_hooks() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        list["data"][0]["cwd"] = "/other".into();
        let reply = json!({"id":2,"result":list}).to_string();
        for error in [
            r#"{"id":1,"error":{"code":-32602}}"#,
            r#"{"id":1,"error":{"message":"thread not found"}}"#,
        ] {
            let (mut client, _stream) = peer(&[error, &reply]).await;
            for (id, cwd) in [
                (None, None),
                (Some(""), Some(Path::new("/work"))),
                (Some("bad id"), Some(Path::new("/work"))),
            ] {
                assert_eq!(
                    client.check_hook_coverage(id, cwd, &expected).await.overall,
                    Unknown
                );
                assert_eq!(client.next_id, 1);
            }
            assert_eq!(
                client
                    .check_hook_coverage(Some("missing"), None, &expected)
                    .await
                    .overall,
                Unknown
            );
            assert_eq!(client.next_id, 2);
        }
    }

    #[tokio::test]
    async fn thread_errors_never_substitute_workspace_coverage() {
        let (expected, list) = fixture([SessionFlags; 3]);
        let reply = json!({"id":2,"result":list}).to_string();
        let cwd = Some(Path::new("/work"));
        for error in [
            r#"{"id":1,"error":{"code":-32602}}"#,
            r#"{"id":1,"error":{"message":"thread not loaded"}}"#,
        ] {
            let (mut client, mut stream) = peer(&[error, &reply]).await;
            let report = client
                .check_hook_coverage(Some("missing"), cwd, &expected)
                .await;
            assert_eq!(report.overall, Unknown);
            assert_eq!(report.scope, HookCoverageScope::Unavailable);
            assert_eq!(client.next_id, 2);
            assert_eq!(params(&mut stream).await, json!({"threadId":"missing"}));

            let report = client.check_hook_coverage(None, cwd, &expected).await;
            assert_eq!(report.overall, Verified);
            assert_eq!(report.scope, HookCoverageScope::Workspace);
            assert_eq!(params(&mut stream).await, json!({"cwds":["/work"]}));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn thread_coverage_checks_cwd_and_timeout() {
        let (expected, list) = fixture([SessionFlags; 3]);
        let reply = json!({"id":1,"result":list}).to_string();
        for (replies, cwd, overall, scope) in [
            (
                vec![reply.as_str()],
                "/work",
                Verified,
                HookCoverageScope::Thread,
            ),
            (
                vec![reply.as_str()],
                "/other",
                Unknown,
                HookCoverageScope::Unavailable,
            ),
            (vec![], "/work", Unknown, HookCoverageScope::Unavailable),
        ] {
            let (mut client, mut stream) = peer(&replies).await;
            let report = client
                .check_hook_coverage(Some("t"), Some(Path::new(cwd)), &expected)
                .await;
            assert_eq!((report.overall, report.scope), (overall, scope));
            assert_eq!(params(&mut stream).await, json!({"threadId":"t"}));
        }
    }

    #[test]
    fn malformed_ambiguous_or_error_rows_are_unknown() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        assert_eq!(coverage(&expected, &json!({})), Unknown);
        let by_cwd = |list: &Value| {
            verify_hook_coverage(list, false, Some(Path::new("/work")), &expected, &owned).overall
        };
        let row = list["data"][0].clone();
        list["data"].as_array_mut().unwrap().push(row);
        assert_eq!(coverage(&expected, &list), Unknown);
        assert_eq!(by_cwd(&list), Unknown);
        list["data"][0]["cwd"] = "/other".into();
        list["data"][0]["hooks"] = json!([]);
        assert_eq!(by_cwd(&list), Verified);
        // A handler in a different workspace cannot fill a local gap.
        let stop = list["data"][1]["hooks"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        list["data"][0]["hooks"] = json!([stop]);
        assert_eq!(by_cwd(&list), Missing);
        list["data"][1]["errors"] = json!(["secret"]);
        assert_eq!(by_cwd(&list), Unknown);
        list["data"][1]["cwd"] = "/elsewhere".into();
        assert_eq!(by_cwd(&list), Unknown);
    }

    #[test]
    fn thread_and_workspace_queries_require_consistent_cwd() {
        let (expected, mut list) = fixture([SessionFlags; 3]);
        for cwd in [json!("/different"), Value::Null] {
            list["data"][0]["cwd"] = cwd;
            for thread in [true, false] {
                assert_eq!(
                    verify_hook_coverage(
                        &list,
                        thread,
                        Some(Path::new("/work")),
                        &expected,
                        &owned
                    )
                    .overall,
                    Unknown
                );
            }
        }
        list["data"]
            .as_array_mut()
            .unwrap()
            .push(json!({"cwd":"/work","hooks":[]}));
        assert_eq!(
            verify_hook_coverage(&list, false, Some(Path::new("/work")), &expected, &owned).overall,
            Unknown
        );
    }

    #[test]
    fn user_layer_requires_matching_key_even_with_exact_hash() {
        let (mut expected, mut list) = fixture([User; 3]);
        list["data"][0]["hooks"][0]
            .as_object_mut()
            .unwrap()
            .remove("key");
        assert_eq!(coverage(&expected, &list), Unknown);
        list["data"][0]["hooks"][0]["key"] = json!("different");
        assert_eq!(coverage(&expected, &list), Unknown);
        expected[0].key = None;
        assert_eq!(coverage(&expected, &list), Unknown);
    }

    #[test]
    fn pinned_duplicate_conflicts_even_with_a_different_home() {
        for pin in ["--home '/other instance'", "--home=/different"] {
            let (expected, mut list) = fixture([User; 3]);
            let mut duplicate = list["data"][0]["hooks"][0].clone();
            duplicate["command"] = format!("my-host hook session-start {pin}").into();
            duplicate["currentHash"] = "different".into();
            duplicate["key"] = "different".into();
            list["data"][0]["hooks"]
                .as_array_mut()
                .unwrap()
                .push(duplicate);
            assert_eq!(coverage(&expected, &list), Unknown);
        }
    }

    #[test]
    fn user_hook_mutation_after_launch_decision() {
        let (expected, mut list) = fixture([User; 3]);
        list["data"][0]["hooks"][2]["currentHash"] = "different".into();
        assert_eq!(coverage(&expected, &list), Untrusted);
        list["data"][0]["hooks"].as_array_mut().unwrap().pop();
        assert_eq!(coverage(&expected, &list), Missing);
    }

    #[test]
    fn require_pinned_key_and_synchronous_unconditional_command() {
        let (expected, list) = fixture([SessionFlags; 3]);
        for (field, value) in [
            ("key", json!("other")),
            ("handlerType", json!("prompt")),
            ("async", json!(true)),
            ("matcher", json!("conditional")),
            ("timeoutSec", json!(9)),
        ] {
            let mut invalid = list.clone();
            invalid["data"][0]["hooks"][0][field] = value;
            assert_ne!(coverage(&expected, &invalid), Verified, "{field}");
        }
    }

    #[test]
    fn short_peer_values_are_never_formatted() {
        let token = "tok-short";
        let err = RpcError::from_rpc(
            "thread/read",
            token,
            &json!({"message":"thread not loaded"}),
        );
        assert!(matches!(&err, RpcError::NotLoaded(id) if id == token));
        let state = ThreadState::parse(&json!({"type":token}));
        let active = ThreadState::parse(&json!({"type":"active","activeFlags":[token]}));
        let model = CodexModel::from_row(&json!({"id":token, "supportedReasoningEfforts":[{"reasoningEffort":token}],"serviceTiers":[{"id":token}]})).unwrap();
        assert!(!format!("{err} {err:?} {state:?} {active:?} {model:?}").contains(token));
    }

    #[tokio::test]
    async fn rpc_errors_do_not_echo_payloads() {
        let secret = "secret".repeat(500);
        let err = RpcError::from_rpc(
            "thread/read",
            &secret,
            &json!({"message":"thread not found"}),
        );
        assert!(!format!("{err} {err:?}").contains("secret"));
        for reply in [
            json!({"id":1,"error":{"code":-32602,"message":secret}}).to_string(),
            json!({"id":1,"result":{"data":[{"private":secret}]}}).to_string(),
            json!({"id":1,"result":{"data":secret}}).to_string(),
            secret,
        ] {
            let (mut client, _peer) = peer(&[&reply]).await;
            let err = client.models().await.unwrap_err();
            let text = format!("{err} {err:?}");
            assert!(!text.contains("secret") && text.len() < 256);
        }
    }

    #[test]
    fn a_model_list_row_gives_its_efforts_and_speed_tiers() {
        let row = json!({
            "id": "gpt-6-sol",
            "isDefault": true,
            "supportedReasoningEfforts": [
                {"reasoningEffort": "low", "description": "Fast"},
                {"reasoningEffort": "high"}
            ],
            "serviceTiers": [{"id": "priority", "name": "Fast"}]
        });
        assert_eq!(
            CodexModel::from_row(&row).unwrap(),
            CodexModel {
                id: "gpt-6-sol".into(),
                is_default: true,
                efforts: Some(vec!["low".into(), "high".into()]),
                tiers: Some(vec!["priority".into()]),
            }
        );
        // An older catalog's bare tier ids; an empty list is standard alone.
        let older = json!({"id": "a", "serviceTiers": [], "additionalSpeedTiers": ["fast"]});
        assert_eq!(
            CodexModel::from_row(&older).unwrap().tiers,
            Some(vec!["fast".into()])
        );
        let standard = json!({"id": "b", "serviceTiers": []});
        assert_eq!(CodexModel::from_row(&standard).unwrap().tiers, Some(vec![]));
        // Lists left out are unknown, not empty.
        let bare = CodexModel::from_row(&json!({"id": "c"})).unwrap();
        assert_eq!(
            (bare.efforts, bare.tiers, bare.is_default),
            (None, None, false)
        );
        assert!(CodexModel::from_row(&json!({"name": "no id"})).is_none());
    }

    #[test]
    fn thread_states() {
        assert_eq!(
            ThreadState::parse(&json!({"type": "idle"})),
            ThreadState::Idle
        );
        assert_eq!(
            ThreadState::parse(&json!({"type": "active", "activeFlags": ["waitingOnApproval"]})),
            ThreadState::Active {
                flags: vec!["waitingOnApproval".into()]
            }
        );
        assert_eq!(
            ThreadState::parse(&json!({"type": "notLoaded"})),
            ThreadState::NotLoaded
        );
        assert!(matches!(
            RpcError::from_rpc("thread/read", "t", &json!({"code": -32600, "message": "thread not loaded: t"})),
            RpcError::NotLoaded(t) if t == "t"
        ));
    }

    #[tokio::test]
    async fn active_turn_rejects_whitespace_or_oversized_turn_ids() {
        let oversized = "t".repeat(129);
        for bad in ["\t", "turn 1", oversized.as_str()] {
            let reply = json!({
                "id": 1,
                "result": {
                    "data": [{"id": bad, "status": "inProgress"}]
                }
            })
            .to_string();
            let (mut client, _peer) = peer(&[&reply]).await;
            assert!(matches!(
                client.active_turn("thread-1").await,
                Err(RpcError::Protocol(_))
            ));
        }
    }
}
