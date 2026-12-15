//! Claude Code native session selection and local observer hooks.
use crate::pty::Launch;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub mod inbox;

/// Apply a new or resumed Claude session and a caller-supplied approval
/// observer command. The caller owns shell quoting and the private directory.
pub fn session(
    cmd: Launch,
    id: &str,
    resume: bool,
    dir: &Path,
    hook_cmd: &str,
) -> std::io::Result<Launch> {
    session_with_config(
        cmd,
        id,
        resume,
        dir,
        SessionConfig {
            observer: hook_cmd,
            accept_inbound: false,
            lifecycle: &[],
            timeout: 10,
            env: &[],
            server: None,
        },
    )
}

/// The caller supplies only lifecycle events and servers missing from user settings.
pub struct SessionConfig<'a> {
    pub observer: &'a str,
    /// Accept authenticated messages on Claude's native inbox socket.
    pub accept_inbound: bool,
    pub lifecycle: &'a [(&'a str, String)],
    pub timeout: u64,
    /// Per-session settings environment overrides.
    pub env: &'a [(&'a str, &'a str)],
    pub server: Option<super::StdioServer<'a>>,
}

/// Accept a hyphenated UUID with exactly 32 ASCII hexadecimal digits.
pub fn valid_id(id: &str) -> bool {
    super::valid_uuid(id)
}

/// Select a UUID and write overlays inside an absolute private directory.
pub fn session_with_config(
    cmd: Launch,
    id: &str,
    resume: bool,
    dir: &Path,
    config: SessionConfig<'_>,
) -> std::io::Result<Launch> {
    if !valid_id(id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Claude session selection requires a valid UUID",
        ));
    }
    if !dir.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Claude settings directory must be absolute",
        ));
    }
    let settings = dir.join("approval-hooks.json");
    let hook = |matcher: &str| {
        serde_json::json!([{
            "matcher": matcher, "hooks": [{
                "type": "command", "timeout": 4,
                "command": config.observer
            }]
        }])
    };
    let mut overlay = serde_json::json!({"hooks": {
        "PermissionRequest": hook("*"),
        "Notification": hook("permission_prompt"),
        "PostToolUse": hook("*"),
        "PostToolUseFailure": hook("*"),
    }});
    if config.accept_inbound {
        overlay["crossSessionInbound"] = "accept".into();
    }
    if !config.env.is_empty() {
        let mut env_map = serde_json::Map::new();
        for (k, v) in config.env {
            env_map.insert((*k).to_owned(), Value::String((*v).to_owned()));
        }
        overlay["env"] = Value::Object(env_map);
    }
    for (event, command) in config.lifecycle {
        overlay["hooks"][event] = serde_json::json!([{"hooks": [{
            "type":"command", "command":command, "timeout":config.timeout
        }]}]);
    }
    super::settings(&settings, overlay)?;
    let flag = if resume { "--resume" } else { "--session-id" };
    let mut cmd = cmd
        .arg(format!("{flag}={id}"))
        .arg("--settings")
        .arg(settings);
    if let Some(server) = config.server {
        let path = dir.join("claude-mcp.json");
        let mut server_obj = serde_json::json!({
            "command": server.command,
            "args": server.args,
        });
        if !server.env.is_empty() {
            let mut env_map = serde_json::Map::new();
            for (k, v) in server.env {
                env_map.insert((*k).to_owned(), Value::String((*v).to_owned()));
            }
            server_obj["env"] = Value::Object(env_map);
        }
        super::settings(
            &path,
            serde_json::json!({"mcpServers": {
                (server.name): server_obj
            }}),
        )?;
        cmd = cmd.arg("--mcp-config").arg(path);
    }
    Ok(cmd)
}

/// Bounded display text. Tool arguments can still contain secrets.
pub fn tool_label(tool: &str) -> String {
    let mut chars = tool.chars().filter_map(|c| match c {
        '\u{00ad}'
        | '\u{034f}'
        | '\u{061c}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e0fff}' => None,
        '\u{2028}' | '\u{2029}' => Some(' '),
        c if c.is_control() => Some(' '),
        c => Some(c),
    });
    let mut label: String = chars.by_ref().take(600).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

/// The native approval hook's observations for a hosted Claude session.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ClaudeApprovalSignal {
    Requested {
        tool: String,
        fingerprint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmation_label: Option<String>,
    },
    Pending,
    Finished {
        fingerprint: String,
        #[serde(default)]
        failed: bool,
        #[serde(default)]
        interrupted: bool,
    },
}

// Claude 2.1.327 supplies tool_name and tool_input on PermissionRequest,
// with no tool_use_id. Its later result can be matched by the same input.
pub fn approval_signal(hook: &Value) -> Option<ClaudeApprovalSignal> {
    let event = hook.get("hook_event_name")?.as_str()?;
    if event == "Notification" {
        return (hook.get("notification_type")?.as_str()? == "permission_prompt")
            .then_some(ClaudeApprovalSignal::Pending);
    }
    let tool = hook.get("tool_name")?.as_str()?;
    let mut input = hook.get("tool_input")?.clone();
    // Downstream crates can enable serde_json/preserve_order.
    input.sort_all_objects();
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(tool, &input)).ok()?)
    );
    match event {
        "PermissionRequest" => {
            let command = input.get("command").and_then(Value::as_str);
            let description = command
                .and_then(|command| command.lines().next())
                .map_or_else(|| tool.to_owned(), |line| format!("{tool}: {line}"));
            Some(ClaudeApprovalSignal::Requested {
                tool: tool_label(command.unwrap_or(tool)),
                fingerprint,
                confirmation_label: Some(tool_label(&description)),
            })
        }
        "PostToolUse" | "PostToolUseFailure" => {
            let failed = event == "PostToolUseFailure";
            Some(ClaudeApprovalSignal::Finished {
                fingerprint,
                failed,
                interrupted: failed
                    && hook.get("is_interrupt").and_then(Value::as_bool) == Some(true),
            })
        }
        _ => None,
    }
}

impl std::fmt::Debug for ClaudeApprovalSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Requested { .. } => "Requested",
            Self::Pending => "Pending",
            Self::Finished { .. } => "Finished",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_session_creates_no_overlay() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        for id in [
            "",
            " ",
            " id",
            "id ",
            "a\nb",
            "not an id",
            "/tmp/x.jsonl",
            "id",
            "00000000-0000-4000-8000-00000000000g",
            "000000000000-4000-8000-00000000-0001",
        ] {
            let result = session(Launch::new("fixture"), id, true, dir.path(), "hook");
            assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput));
        }
        let id = "00000000-0000-4000-8000-00000000000A";
        assert!(valid_id(id));
        let result = session(
            Launch::new("fixture"),
            id,
            false,
            Path::new("relative"),
            "hook",
        );
        assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput));
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn fingerprint_ignores_object_order_inside_arrays() {
        let signal = |input| {
            approval_signal(&serde_json::json!({
                "hook_event_name":"PostToolUse", "tool_name":"shell", "tool_input":input
            }))
            .unwrap()
        };
        let first = signal(serde_json::json!({"z":[{"b":1,"a":2}], "a":3}));
        assert_eq!(
            first,
            signal(serde_json::json!({"a":3,"z":[{"a":2,"b":1}]}))
        );
        assert_ne!(
            first,
            signal(serde_json::json!({"a":3,"z":[{"a":1,"b":2}]}))
        );
    }

    #[test]
    fn tool_outcomes_keep_the_same_request_fingerprint() {
        let mut hook = serde_json::json!({
            "hook_event_name":"PermissionRequest", "tool_name":"shell", "tool_input":{}
        });
        let Some(ClaudeApprovalSignal::Requested { fingerprint, .. }) = approval_signal(&hook)
        else {
            panic!("expected request");
        };
        for (event, interrupt, failed, interrupted) in [
            ("PostToolUse", true, false, false),
            ("PostToolUseFailure", false, true, false),
            ("PostToolUseFailure", true, true, true),
        ] {
            hook["hook_event_name"] = event.into();
            hook["is_interrupt"] = interrupt.into();
            assert_eq!(
                approval_signal(&hook),
                Some(ClaudeApprovalSignal::Finished {
                    fingerprint: fingerprint.clone(),
                    failed,
                    interrupted
                })
            );
        }
    }

    #[test]
    fn legacy_completion_defaults_flags_to_false() -> serde_json::Result<()> {
        let old = r#"{"event":"finished","fingerprint":"abc"}"#;
        assert_eq!(
            serde_json::from_str::<ClaudeApprovalSignal>(old)?,
            ClaudeApprovalSignal::Finished {
                fingerprint: "abc".into(),
                failed: false,
                interrupted: false
            }
        );
        Ok(())
    }

    #[test]
    fn debug_omits_command_text() {
        let signal = approval_signal(&serde_json::json!({
            "hook_event_name":"PermissionRequest", "tool_name":"shell",
            "tool_input":{"command":"echo secret"}
        }))
        .expect("approval");
        assert!(!format!("{signal:?}").contains("secret"));
    }
}
