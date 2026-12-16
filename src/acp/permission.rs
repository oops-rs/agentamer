//! Which `session/request_permission` requests a person must answer, and
//! which the client answers itself. The policy also bounds the client's own
//! `fs/*` and `terminal/*` services ([`Policy::may_write`], [`Policy::may_run`]).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::protocol::{PermissionOptionKind, PermissionOutcome, PermissionRequest, ToolKind};

/// How much the agent may do without asking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Ask a person for every request.
    #[default]
    Ask,
    /// Allow reads and workspace edits; ask before anything else.
    AutoEdits,
    /// Allow known tool kinds once. Unknown kinds require a decision.
    AllowAll,
    /// Allow reads; refuse edits and commands without asking.
    ReadOnly,
}

impl PermissionMode {
    pub const ALL: [Self; 4] = [Self::Ask, Self::AutoEdits, Self::AllowAll, Self::ReadOnly];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoEdits => "auto_edits",
            Self::AllowAll => "allow_all",
            Self::ReadOnly => "read_only",
        }
    }
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PermissionMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == text || mode.as_str().replace('_', "-") == text)
            .ok_or_else(|| {
                format!(
                    "unknown permission mode, expected one of {}",
                    Self::ALL.map(Self::as_str).join(", ")
                )
            })
    }
}

/// The policy's answer to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Answer with this outcome now.
    Answer(PermissionOutcome),
    /// Wait for a person.
    Ask,
}

type Decider = dyn Fn(&PermissionRequest) -> Verdict + Send + Sync;

/// A synchronous permission decision. Agent-supplied categories and names
/// are untrusted. Only enable automatic decisions for an agent you trust.
#[derive(Clone, Default)]
pub struct Policy {
    pub mode: PermissionMode,
    decider: Option<std::sync::Arc<Decider>>,
}

impl Policy {
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            decider: None,
        }
    }

    /// Replace the built-in permission decision with host logic. The mode
    /// still bounds file writes and terminal creation. For asynchronous or
    /// remote approval, return Verdict::Ask and resolve through the handle.
    pub fn with_decider(
        mut self,
        decide: impl Fn(&PermissionRequest) -> Verdict + Send + Sync + 'static,
    ) -> Self {
        self.decider = Some(std::sync::Arc::new(decide));
        self
    }

    pub fn decide(&self, request: &PermissionRequest) -> Verdict {
        let kind = request.tool_call.kind;
        let answer = if let Some(decide) = &self.decider {
            decide(request)
        } else {
            let allow = match self.mode {
                PermissionMode::Ask => return Verdict::Ask,
                PermissionMode::AutoEdits if kind.is_edit() || kind.is_read_only() => true,
                PermissionMode::AllowAll if kind != ToolKind::Other => true,
                PermissionMode::ReadOnly => kind.is_read_only(),
                _ => return Verdict::Ask,
            };
            let option = if allow {
                PermissionOptionKind::AllowOnce
            } else {
                PermissionOptionKind::RejectOnce
            };
            match request.option(option) {
                Some(o) => Verdict::Answer(PermissionOutcome::Selected {
                    option_id: o.option_id.clone(),
                }),
                None if allow => Verdict::Ask,
                None => Verdict::Answer(PermissionOutcome::Cancelled),
            }
        };
        match answer {
            Verdict::Answer(ref choice) if !request.allows(choice) => {
                Verdict::Answer(PermissionOutcome::Cancelled)
            }
            _ => answer,
        }
    }
    pub fn may_write(&self) -> bool {
        self.mode == PermissionMode::AllowAll
    }
    pub fn may_run(&self) -> bool {
        self.mode == PermissionMode::AllowAll
    }
    pub fn may_leave_workspace(&self) -> bool {
        false
    }
    pub fn describe(&self) -> &'static str {
        if self.decider.is_some() {
            return "host decision";
        }
        match self.mode {
            PermissionMode::Ask => "asks before every tool",
            PermissionMode::AutoEdits => "allows reads and edits once",
            PermissionMode::ReadOnly => "allows reads once and rejects other requests",
            PermissionMode::AllowAll => "allows known tool kinds once",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(kind: &str, title: &str, options: serde_json::Value) -> PermissionRequest {
        PermissionRequest::parse(&json!({
            "toolCall": {"toolCallId": "c", "title": title, "kind": kind},
            "options": options,
        }))
        .unwrap()
    }

    fn all_options() -> serde_json::Value {
        json!([{"optionId":"once","name":"Allow","kind":"allow_once"},
               {"optionId":"always","name":"Always","kind":"allow_always"},
               {"optionId":"no","name":"Reject","kind":"reject_once"}])
    }

    fn selected(id: &str) -> Verdict {
        Verdict::Answer(PermissionOutcome::Selected {
            option_id: id.into(),
        })
    }

    #[test]
    fn each_mode_answers_what_it_covers_and_asks_the_rest() {
        let read = request("read", "Read a.rs", all_options());
        let edit = request("edit", "Edit a.rs", all_options());
        let exec = request("execute", "cargo test", all_options());
        let ask = Policy::new(PermissionMode::Ask);
        assert_eq!(ask.decide(&read), Verdict::Ask);
        assert_eq!(ask.decide(&exec), Verdict::Ask);
        let auto = Policy::new(PermissionMode::AutoEdits);
        assert_eq!(auto.decide(&read), selected("once"));
        assert_eq!(auto.decide(&edit), selected("once"));
        assert_eq!(auto.decide(&exec), Verdict::Ask);
        let all = Policy::new(PermissionMode::AllowAll);
        assert_eq!(all.decide(&exec), selected("once"));
        let read_only = Policy::new(PermissionMode::ReadOnly);
        assert_eq!(read_only.decide(&read), selected("once"));
        assert_eq!(read_only.decide(&edit), selected("no"));
        assert_eq!(read_only.decide(&exec), selected("no"));
        assert!(!read_only.may_write() && !read_only.may_run());
        assert!(!all.may_leave_workspace() && !auto.may_leave_workspace());
        assert!(!auto.may_write() && !ask.may_run() && all.may_write() && all.may_run());
    }

    #[test]
    fn a_missing_option_falls_back_safely() {
        let only_reject = request(
            "execute",
            "rm -rf",
            json!([{"optionId":"no","name":"No","kind":"reject_always"}]),
        );
        // Nothing to allow with: a person must look.
        assert_eq!(
            Policy::new(PermissionMode::AllowAll).decide(&only_reject),
            Verdict::Ask
        );
        let only_allow = request(
            "execute",
            "ls",
            json!([{"optionId":"y","name":"Yes","kind":"allow_once"}]),
        );
        assert_eq!(
            Policy::new(PermissionMode::ReadOnly).decide(&only_allow),
            Verdict::Answer(PermissionOutcome::Cancelled)
        );
    }

    #[test]
    fn no_implicit_trust_or_persistent_fallback() {
        let unknown = request("unrecognized", "mcp__trusted__read", all_options());
        let mode = Policy::new(PermissionMode::AllowAll);
        assert_eq!(mode.decide(&unknown), Verdict::Ask);
        let persistent = request(
            "execute",
            "example",
            json!([{"optionId":"always","name":"Always","kind":"allow_always"}]),
        );
        assert_eq!(mode.decide(&persistent), Verdict::Ask);
        let invalid = mode.clone().with_decider(|_| selected("other"));
        assert_eq!(
            invalid.decide(&persistent),
            Verdict::Answer(PermissionOutcome::Cancelled)
        );
        let explicit = mode.with_decider(|_| selected("always"));
        assert_eq!(explicit.decide(&persistent), selected("always"));
        let mut conflict = unknown;
        conflict.options[1].option_id = "once".into();
        assert!(!conflict.allows(&PermissionOutcome::Selected {
            option_id: "once".into()
        }));
    }

    #[test]
    fn modes_parse_with_either_separator() {
        assert_eq!("auto-edits".parse(), Ok(PermissionMode::AutoEdits));
        assert_eq!("read_only".parse(), Ok(PermissionMode::ReadOnly));
        assert!("yolo".parse::<PermissionMode>().is_err());
    }
}
