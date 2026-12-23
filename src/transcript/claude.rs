//! Claude Code JSONL. Shared JSONL decoding for metadata and opt-in content.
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
    message: Option<String>,
    #[serde(default)]
    reference: Option<String>,
    request: Option<String>,
    key: String,
}

impl State {
    // Keep the original accounting key when the provider ID first appears
    // mid-stream. A different explicit provider ID is a separate attempt.
    fn correlate(
        &mut self,
        request: Option<String>,
        message: Option<String>,
        reference: Option<String>,
    ) -> Option<String> {
        let by_request = request.as_ref().and_then(|id| {
            self.aliases
                .iter()
                .rev()
                .find(|a| a.request.as_ref() == Some(id))
        });
        let compatible =
            |a: &&Alias| request.is_none() || a.request.is_none() || request == a.request;
        let by_reference = reference.as_ref().and_then(|id| {
            self.aliases
                .iter()
                .rev()
                .filter(compatible)
                .find(|a| a.reference.as_ref() == Some(id))
        });
        let by_message = message.as_ref().and_then(|id| {
            self.aliases
                .iter()
                .rev()
                .find(|a| a.message.as_ref() == Some(id))
                .filter(compatible)
        });
        let previous = by_request.or(by_reference).or(by_message);
        let key = previous
            .map(|a| &a.key)
            .or(request.as_ref())
            .or(message.as_ref())
            .or(reference.as_ref())?
            .clone();
        let request = request.or_else(|| previous.and_then(|a| a.request.clone()));
        let reference = reference.or_else(|| previous.and_then(|a| a.reference.clone()));
        let message = message.or_else(|| previous.and_then(|a| a.message.clone()));
        // Preserve prior message and provider aliases when a later record
        // carries only a subset of the identifiers.
        self.aliases
            .retain(|a| !(a.message == message && a.reference == reference && a.key == key));
        if self.aliases.len() >= 128 {
            self.aliases.pop_front();
        }
        self.aliases.push_back(Alias {
            message,
            request,
            reference,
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
    let count = |n: &Value| match n {
        Value::Null => Ok(None),
        _ => n.as_u64().map(Some).ok_or(Diagnostic::Malformed),
    };
    let uncached = count(&value["input_tokens"])?;
    let creation = count(&value["cache_creation_input_tokens"])?;
    let cached = count(&value["cache_read_input_tokens"])?;
    let input = match (uncached, creation, cached) {
        (Some(a), Some(b), Some(c)) => Some(
            a.checked_add(b)
                .and_then(|n| n.checked_add(c))
                .ok_or(Diagnostic::Overflow)?,
        ),
        _ => None,
    };
    let output = count(&value["output_tokens"])?;
    let reasoning = count(&value["output_tokens_details"]["thinking_tokens"])?;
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

// Run before projection, UUID deduplication and usage correlation. A
// later root must never authorize earlier rows, even on reverse pages.
pub(super) fn confirm_root(
    source: &Source,
    line: &jsonl::Line<'_>,
    session: &mut Option<String>,
) -> Result<bool, Error> {
    let Some(expected) = source.expected.as_ref() else {
        return Ok(true);
    };
    if session.is_some() {
        return Ok(true);
    }
    let mut event = Event::default();
    if line.oversized || decode(line, &mut event).is_err() || event.sidechain {
        return Ok(false);
    }
    let Some(id) = event.session_id else {
        return Ok(false);
    };
    if &id != expected {
        return Err(Error::SessionMismatch);
    }
    *session = Some(id);
    Ok(true)
}

fn decode<'a>(line: &'a jsonl::Line<'_>, base: &mut Event) -> Result<&'a Value, Diagnostic> {
    let record = line.value(line.raw())?;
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
    Ok(record)
}

#[cfg(feature = "transcript-content")]
mod projection;

#[cfg(feature = "transcript-content")]
pub(super) fn project(
    line: &jsonl::Line<'_>,
    mut base: Event,
    out: &mut Vec<ContentRecord>,
    reasoning: bool,
    summaries: bool,
) -> Result<(), Diagnostic> {
    let record = decode(line, &mut base)?;
    super::content::check_projection(record)?;
    let leaf_id = label(&record["leafUuid"]);
    if record["type"] == "summary" && base.parent_id.is_none() {
        base.parent_id.clone_from(&leaf_id);
    }
    let begin = out.len();
    projection::emit(record, base, out, reasoning, summaries)?;
    #[cfg(feature = "portable-transcript")]
    let row = {
        let content = &record["message"]["content"];
        let text_only = content.is_string()
            || content.as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .all(|b| b.is_string() || (b["type"] == "text" && b["text"].is_string()))
            });
        (
            u16::try_from(out.len() - begin).map_err(|_| Diagnostic::Oversized)?,
            text_only,
        )
    };
    for projected in &mut out[begin..] {
        #[cfg(feature = "portable-transcript")]
        {
            projected.claude_row = row;
        }
        projected.leaf_id.clone_from(&leaf_id);
        projected.origin = match record["type"].as_str() {
            Some("summary") => ContentOrigin::ClaudeSummary,
            Some("user") if record["isCompactSummary"] == true => {
                ContentOrigin::ClaudeCompactSummary
            }
            Some("attachment") => ContentOrigin::ClaudeAttachment,
            Some("system") => ContentOrigin::ClaudeSystem,
            Some("assistant") if record["isApiErrorMessage"] == true => {
                ContentOrigin::ClaudeAssistantError
            }
            _ => ContentOrigin::Native,
        };
        if matches!(projected.event.kind, Kind::Diagnostic(_)) {
            projected
                .blocks
                .retain(|block| matches!(block, Block::Unsupported));
            continue;
        }
        projected.message_id = label(&record["message"]["id"]);
        projected.request_ref = label(&record["requestRef"]);
    }
    if let Some(cwd) = record["cwd"].as_str()
        && let Some(first) = out.get_mut(begin)
        && !matches!(first.event.kind, Kind::Diagnostic(_))
    {
        first.blocks.push(Block::WorkingDirectory(cwd.into()));
    }
    Ok(())
}

pub(super) fn parse(
    line: &jsonl::Line<'_>,
    state: &mut State,
    mut base: Event,
    out: &mut Vec<Event>,
    key: Option<&[u8; 32]>,
) -> Result<(), Diagnostic> {
    let record = decode(line, &mut base)?;
    let message = &record["message"];
    let assistant = record["type"] == "assistant";
    let synthetic = message["model"] == "<synthetic>" || record["isSynthetic"] == true;
    if assistant && !synthetic && record["isApiErrorMessage"] != true {
        base.model = label(&message["model"]);
        let request = label(&record["requestId"]);
        let message_id = label(&message["id"]);
        let reference = label(&record["requestRef"]);
        base.request_id = if base.sidechain {
            request.or(message_id).or(reference)
        } else {
            state.correlate(request, message_id, reference)
        };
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
    let role = classify(record, &mut base, synthetic);
    if role == Some(Role::Assistant) && !message["usage"].is_null() {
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
                    Some("image" | "document") => e.kind = Kind::Message(role),
                    Some("tool_use") if role == Role::Assistant => {
                        e.kind = Kind::ToolCall;
                        e.call_id = label(&b["id"]);
                        e.tool_name = label(&b["name"]);
                        if let Some(input) = b.get("input") {
                            let mut sorted;
                            let input = if key.is_some() {
                                sorted = input.clone();
                                sorted.sort_all_objects();
                                &sorted
                            } else {
                                input
                            };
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

fn classify(record: &Value, base: &mut Event, synthetic: bool) -> Option<Role> {
    match record["type"].as_str() {
        Some("assistant") if record["isApiErrorMessage"] == true => {
            base.kind = Kind::RuntimeError;
            None
        }
        Some("assistant") if !synthetic => Some(Role::Assistant),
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
                // Timing, hook and recap rows keep their place in the parent
                // chain. Their text stays out of the projection.
                Some("turn_duration" | "stop_hook_summary" | "local_command" | "away_summary") => {
                    Kind::Metadata
                }
                _ => Kind::Diagnostic(Diagnostic::UnknownRecord),
            };
            base.bytes = record["content"].as_str().map(|s| s.len() as u64);
            None
        }
        Some("attachment") => {
            let a = &record["attachment"];
            if a["type"].as_str().is_some_and(internal_attachment) {
                base.kind = Kind::Metadata;
                return None;
            }
            let (role, content) = match a["type"].as_str() {
                Some("queued_command") => (Role::Unknown, &a["prompt"]),
                Some("hook_additional_context") => (Role::Injected, &a["content"]),
                _ => (Role::Unknown, &Value::Null),
            };
            base.kind = Kind::Message(role);
            base.bytes = text(content).map(|s| s.len() as u64);
            None
        }
        Some(kind) if bookkeeping(kind) => {
            base.kind = Kind::Metadata;
            None
        }
        _ => {
            base.kind = Kind::Diagnostic(Diagnostic::UnknownRecord);
            None
        }
    }
}

// Rows Claude Code writes for itself, seen in 2.1.350 to 2.1.357. List them
// exactly: any other type stays UnknownRecord and shows a format change.
fn bookkeeping(kind: &str) -> bool {
    matches!(
        kind,
        "agent-name"
            | "ai-title"
            | "api-request"
            | "api-request-blob"
            | "api-request-route"
            | "api-request-shape"
            | "artifact-autoreact-ledger"
            | "atis-latch"
            | "call-started"
            | "continued-in"
            | "cost-state"
            | "custom-title"
            | "data-flow-records"
            | "derived-from"
            | "file-history-delta"
            | "file-history-snapshot"
            | "last-prompt"
            | "mode"
            | "permission-mode"
            | "pr-link"
            | "queue-operation"
            | "session-owner"
            | "tools-used"
    )
}

// Context that Claude Code adds or records on its own. Attachments that can
// hold a person's input, a delivery or a file reference are not listed.
fn internal_attachment(kind: &str) -> bool {
    matches!(
        kind,
        "agent_listing_delta"
            | "auto_mode"
            | "command_permissions"
            | "credential_org"
            | "critical_system_reminder"
            | "date"
            | "deferred_tools_delta"
            | "deferred_tools_record"
            | "environment"
            | "hook_success"
            | "instructions"
            | "invoked_skills"
            | "mcp_instructions_delta"
            | "model"
            | "prompt_snapshot"
            | "remote_session_change"
            | "session_context"
            | "silent_turn_reminder"
            | "skill_listing"
            | "task_reminder"
            | "task_status"
            | "thinking_drop"
    )
}
