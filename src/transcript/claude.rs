//! Claude Code JSONL. Emit only allow-listed metadata, never block text.
use super::*;
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct State {
    records: VecDeque<String>,
    #[serde(default)]
    aliases: VecDeque<Alias>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Alias {
    message: String,
    request: Option<String>,
    key: String,
}

impl State {
    // Keep the original accounting key when the provider ID first appears
    // mid-stream. A different explicit provider ID is a separate attempt.
    fn correlate(&mut self, request: Option<String>, message: Option<String>) -> Option<String> {
        let by_request = request.as_ref().and_then(|id| {
            self.aliases
                .iter()
                .rev()
                .find(|a| a.request.as_ref() == Some(id))
        });
        let Some(message) = message else {
            return by_request.map(|a| a.key.clone()).or(request);
        };
        let previous = self.aliases.iter().rev().find(|a| a.message == message);
        let compatible =
            previous.filter(|a| request.is_none() || a.request.is_none() || request == a.request);
        let key = by_request
            .or(compatible)
            .map(|a| a.key.clone())
            .or_else(|| request.clone())
            .unwrap_or_else(|| message.clone());
        let request = request.or_else(|| compatible.and_then(|a| a.request.clone()));
        self.aliases
            .retain(|a| a.message != message || a.request.is_some() && a.request != request);
        if self.aliases.len() >= 128 {
            self.aliases.pop_front();
        }
        self.aliases.push_back(Alias {
            message,
            request,
            key: key.clone(),
        });
        Some(key)
    }
}

fn label(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control))
        .map(str::to_owned)
}

fn usage(value: &Value) -> Result<TokenUsage, Diagnostic> {
    let uncached = value["input_tokens"].as_u64();
    let creation = value["cache_creation_input_tokens"].as_u64();
    let cached = value["cache_read_input_tokens"].as_u64();
    let input = match (uncached, creation, cached) {
        (Some(a), Some(b), Some(c)) => Some(
            a.checked_add(b)
                .and_then(|n| n.checked_add(c))
                .ok_or(Diagnostic::Overflow)?,
        ),
        _ => None,
    };
    let output = value["output_tokens"].as_u64();
    let reasoning = value["output_tokens_details"]["thinking_tokens"].as_u64();
    let result = TokenUsage {
        input,
        uncached,
        creation,
        cached,
        output,
        reasoning,
        ..Default::default()
    };
    if result == TokenUsage::default() {
        return Err(Diagnostic::Malformed);
    }
    Ok(result)
}

fn text(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.into());
    }
    let mut parts = value
        .as_array()?
        .iter()
        .filter_map(|v| match v["type"].as_str() {
            Some("text") => v["text"].as_str(),
            _ => v.as_str(),
        })
        .peekable();
    parts.peek()?;
    Some(parts.collect::<Vec<_>>().join("\n"))
}

fn tool_result(event: &mut Event, block: &Value, meta: &Value, key: Option<&[u8; 32]>) {
    event.kind = Kind::ToolResult;
    event.call_id = label(&block["tool_use_id"]);
    event.exit_code = meta["exit_code"]
        .as_i64()
        .or_else(|| meta["exitCode"].as_i64())
        .and_then(|n| i32::try_from(n).ok());
    event.status = Some(if meta["interrupted"] == true {
        Status::Interrupted
    } else if block["is_error"] == true || event.exit_code.is_some_and(|n| n != 0) {
        Status::Failure
    } else if block["is_error"] == false || event.exit_code == Some(0) {
        Status::Success
    } else {
        Status::Unknown
    });
    let output = if meta["stdout"].is_string() || meta["stderr"].is_string() {
        Some(
            ["stdout", "stderr"]
                .iter()
                .filter_map(|k| meta[*k].as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else {
        text(&block["content"])
    };
    if let Some(output) = output {
        event.bytes = Some(output.len() as u64);
        event.fingerprint = fingerprint(key, output.as_bytes());
    }
}

pub(super) fn parse(
    line: &[u8],
    state: &mut State,
    mut base: Event,
    out: &mut Vec<Event>,
    key: Option<&[u8; 32]>,
) -> Result<(), Diagnostic> {
    if super::jsonl::dense(line) {
        return Err(Diagnostic::Oversized);
    }
    let record: Value = serde_json::from_slice(line).map_err(|_| Diagnostic::Malformed)?;
    if !record["isSidechain"].is_null() && !record["isSidechain"].is_boolean() {
        return Err(Diagnostic::Malformed);
    }
    base.sidechain = record["isSidechain"] == true;
    if !record["sessionId"].is_null() {
        base.session_id = Some(
            label(&record["sessionId"])
                .filter(|s| {
                    s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
                .ok_or(Diagnostic::MissingIdentity)?,
        );
    }
    base.native_id = label(&record["uuid"]);
    base.parent_id = label(&record["parentUuid"]);
    base.timestamp = label(&record["timestamp"]);
    let message = &record["message"];
    let assistant = record["type"] == "assistant";
    let synthetic = message["model"] == "<synthetic>" || record["isSynthetic"] == true;
    if assistant && !synthetic && record["isApiErrorMessage"] != true {
        base.model = label(&message["model"]);
        let request = label(&record["requestId"]);
        let message_id = label(&message["id"]);
        base.request_id = if base.sidechain {
            request.or(message_id)
        } else {
            state.correlate(request, message_id)
        }
        .or_else(|| label(&record["requestRef"]));
    }
    if message["content"].as_array().is_some_and(|b| b.len() > 256) {
        base.kind = Kind::Diagnostic(Diagnostic::Oversized);
        out.push(base);
        return Ok(());
    }
    // A repeated UUID can carry fresher usage but is not a fresh content block.
    let replay = if let Some(id) = base.native_id.as_ref().filter(|_| !base.sidechain) {
        if state.records.contains(id) {
            true
        } else {
            if state.records.len() >= 128 {
                state.records.pop_front();
            }
            state.records.push_back(id.clone());
            false
        }
    } else {
        false
    };
    let start = out.len();
    let role = match record["type"].as_str() {
        Some("assistant") if record["isApiErrorMessage"] == true => {
            base.kind = Kind::RuntimeError;
            None
        }
        Some("assistant") if !synthetic => {
            if !message["usage"].is_null() {
                let mut e = base.clone();
                e.kind = if e.request_id.is_none() {
                    Kind::Diagnostic(Diagnostic::MissingIdentity)
                } else {
                    match usage(&message["usage"]) {
                        Ok(tokens) => {
                            e.usage = Some(tokens);
                            Kind::Usage
                        }
                        Err(d) => Kind::Diagnostic(d),
                    }
                };
                out.push(e);
            }
            Some(Role::Assistant)
        }
        Some("assistant") => Some(Role::Injected),
        Some("user") if record["isCompactSummary"] == true => Some(Role::Summary),
        Some("user") if record["isMeta"] == true || record["isVisibleInTranscriptOnly"] == true => {
            Some(Role::Injected)
        }
        Some("user") => Some(Role::User),
        Some("system") => {
            base.kind = match record["subtype"].as_str() {
                Some("compact_boundary") => Kind::Compaction(CompactionKind::Full),
                Some("microcompact_boundary") => Kind::Compaction(CompactionKind::Micro),
                Some("api_error" | "error") => Kind::RuntimeError,
                Some("informational") => Kind::Message(Role::System),
                _ => Kind::Diagnostic(Diagnostic::UnknownRecord),
            };
            base.bytes = record["content"].as_str().map(|s| s.len() as u64);
            None
        }
        Some("attachment") => {
            let a = &record["attachment"];
            let (role, content) = match a["type"].as_str() {
                Some("queued_command") => (Role::Unknown, &a["prompt"]),
                Some("hook_additional_context") => (Role::Injected, &a["content"]),
                _ => (Role::Unknown, &Value::Null),
            };
            base.kind = Kind::Message(role);
            base.bytes = text(content).map(|s| s.len() as u64);
            None
        }
        _ => {
            base.kind = Kind::Diagnostic(Diagnostic::UnknownRecord);
            None
        }
    };
    if replay {
        base.kind = Kind::Metadata;
    } else if let Some(role) = role {
        let content = &message["content"];
        if let Some(s) = content.as_str() {
            base.kind = Kind::Message(role);
            base.bytes = Some(s.len() as u64);
        } else if let Some(blocks) = content.as_array() {
            let single = blocks.iter().filter(|b| b["type"] == "tool_result").count() == 1;
            for b in blocks {
                let mut e = base.clone();
                match b["type"].as_str() {
                    Some("text") => {
                        e.kind = Kind::Message(role);
                        e.bytes = b["text"].as_str().map(|s| s.len() as u64);
                    }
                    Some("tool_use") if role == Role::Assistant => {
                        e.kind = Kind::ToolCall;
                        e.call_id = label(&b["id"]);
                        e.tool_name = label(&b["name"]);
                        if let Some(input) = b.get("input") {
                            let data =
                                serde_json::to_vec(input).map_err(|_| Diagnostic::Malformed)?;
                            e.bytes = Some(data.len() as u64);
                            e.fingerprint = fingerprint(key, &data);
                        }
                    }
                    Some("tool_result") if !assistant => tool_result(
                        &mut e,
                        b,
                        if single {
                            &record["toolUseResult"]
                        } else {
                            &Value::Null
                        },
                        key,
                    ),
                    Some("thinking" | "redacted_thinking") => continue,
                    _ => e.kind = Kind::Diagnostic(Diagnostic::UnknownRecord),
                }
                out.push(e);
            }
        }
    }
    if out.len() == start {
        out.push(base);
    }
    Ok(())
}
