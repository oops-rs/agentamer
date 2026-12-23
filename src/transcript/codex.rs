//! Codex rollout records. See docs/codex-format.md for persistence evidence.

use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};

// Borrow the payload so a compaction need never build a replacement tree.
#[derive(Deserialize)]
pub(super) struct Record<'a> {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Installation<'a> {
    compaction_response_id: Option<String>,
    #[serde(borrow)]
    window_id: Option<&'a RawValue>,
    #[serde(borrow)]
    previous_window_id: Option<&'a RawValue>,
    window_number: Option<u64>,
    message: Option<String>,
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(str::to_owned)
}

fn thread_id(value: &Value) -> Result<String, Diagnostic> {
    text(value)
        .filter(|s| {
            s.len() <= 128
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .ok_or(Diagnostic::MissingIdentity)
}

fn installed_window(raw: &RawValue) -> Option<String> {
    if raw.get().len() > 1024 {
        return None;
    }
    window(&crate::checked_json::parse(raw.get().as_bytes())?)
}

fn window(id: &Value) -> Option<String> {
    if id["salt"] == "window" {
        return Some(format!(
            "window:{}:{}",
            id["ordinal"].as_u64()?,
            id["value"].as_u64()?
        ));
    }
    text(id).or_else(|| id.as_u64().map(|v| v.to_string()))
}

fn body(raw: &Value) -> Option<std::borrow::Cow<'_, str>> {
    if let Some(s) = raw.as_str() {
        return Some(s.into());
    }
    let blocks = raw.as_array().or_else(|| raw["content"].as_array())?;
    let mut parts = blocks
        .iter()
        .filter(|b| {
            matches!(
                b["type"].as_str(),
                Some("input_text" | "output_text" | "text")
            )
        })
        .filter_map(|b| b["text"].as_str());
    let mut body = std::borrow::Cow::Borrowed(parts.next()?);
    for part in parts {
        body.to_mut().push_str(part);
    }
    Some(body)
}

fn shell_exit(output: &str) -> Option<i64> {
    if !output.starts_with("Chunk ID:") {
        return None;
    }
    output
        .lines()
        .take(8)
        .take_while(|s| !matches!(*s, "Output:" | "Final output:"))
        .find_map(|line| {
            line.strip_prefix("Process exited with code ")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct State {
    model: Option<String>,
    turn: Option<String>,
    child: bool,
    recent: std::collections::VecDeque<String>,
    counters: Option<TokenUsage>,
    boundary_pending: bool,
    last_window: Option<String>,
    last_compaction: Option<String>,
}

fn usage(raw: &Value) -> Result<Option<TokenUsage>, Diagnostic> {
    if raw.is_null() {
        return Ok(None);
    }
    if !raw.is_object() {
        return Err(Diagnostic::Malformed);
    }
    let count = |key: &str| match &raw[key] {
        Value::Null => Ok(None),
        n => n.as_u64().map(Some).ok_or(Diagnostic::Malformed),
    };
    let u = TokenUsage {
        input: count("input_tokens")?,
        output: count("output_tokens")?,
        cached: count("cached_input_tokens")?,
        creation: count("cache_write_input_tokens")?,
        reasoning: count("reasoning_output_tokens")?,
        total: count("total_tokens")?,
        ..Default::default()
    };
    Ok((u != TokenUsage::default()).then_some(u))
}

impl State {
    fn snapshot(&mut self, info: &Value, e: &mut Event) -> Result<Kind, Diagnostic> {
        e.context_window = info["model_context_window"].as_u64();
        if !self.recent.is_empty() {
            // Sampling counters can differ from thread spending, notably on retries.
            return Ok(Kind::Snapshot);
        }
        e.cumulative = usage(&info["total_token_usage"])?;
        e.usage = usage(&info["last_token_usage"])?.filter(|u| {
            !(u.total.is_some_and(|n| n > 0) && u.input == Some(0) && u.output == Some(0))
        });
        // A change in field coverage alone is not evidence of another request.
        let changed = e.cumulative.is_some_and(|new| {
            self.counters.is_none_or(|old| {
                [
                    (old.input, new.input),
                    (old.output, new.output),
                    (old.total, new.total),
                ]
                .into_iter()
                .any(|(a, b)| a.zip(b).is_some_and(|(x, y)| x != y))
            })
        });
        if e.cumulative.is_some() {
            self.counters = e.cumulative;
        }
        if changed && e.usage.is_some() {
            self.boundary_pending = false;
            Ok(Kind::Usage)
        } else {
            Ok(Kind::Snapshot)
        }
    }

    fn installation(
        &mut self,
        payload: &RawValue,
        mut e: Event,
        out: &mut Vec<Event>,
    ) -> Result<Option<String>, Diagnostic> {
        let item: Installation =
            serde_json::from_str(payload.get()).map_err(|_| Diagnostic::Malformed)?;
        e.request_id = item
            .compaction_response_id
            .filter(|s| !s.is_empty() && s.len() <= 256);
        e.window_id = item
            .window_id
            .and_then(installed_window)
            .or_else(|| item.window_number.map(|n| n.to_string()));
        e.previous_window_id = item.previous_window_id.and_then(installed_window);
        self.boundary_pending = true;
        if (e.window_id.is_some() && e.window_id == self.last_window)
            || (e.request_id.is_some() && e.request_id == self.last_compaction)
        {
            return Ok(None);
        }
        self.last_window = e.window_id.clone();
        self.last_compaction = e.request_id.clone();
        e.kind = Kind::Compaction(CompactionKind::Full);
        out.push(e.clone());
        if let Some(message) = item.message.filter(|s| !s.is_empty()) {
            e.kind = Kind::Message(Role::Summary);
            e.bytes = Some(message.len() as u64);
            out.push(e);
            return Ok(Some(message));
        }
        Ok(None)
    }
}

fn result(e: &mut Event, raw: &Value, failed: bool, code: Option<i64>, key: Option<&[u8; 32]>) {
    let output = body(raw);
    e.exit_code = code
        .or_else(|| output.as_deref().and_then(shell_exit))
        .and_then(|n| n.try_into().ok());
    e.status = Some(
        if failed
            || e.exit_code.is_some_and(|n| n != 0)
            || raw["success"] == false
            || raw["isError"] == true
        {
            Status::Failure
        } else if e.exit_code == Some(0) || raw["success"] == true || raw["isError"] == false {
            Status::Success
        } else {
            Status::Unknown
        },
    );
    if let Some(s) = output {
        e.bytes = Some(s.len() as u64);
        e.fingerprint = fingerprint(key, s.as_bytes());
    }
}

fn response(p: &Value, e: &mut Event, key: Option<&[u8; 32]>) -> Result<Kind, Diagnostic> {
    e.native_id = text(&p["id"])
        .or_else(|| text(&p["id"]["id"]))
        .or(e.native_id.take());
    match p["type"].as_str() {
        Some("message") => {
            e.bytes = body(&p["content"]).map(|s| s.len() as u64);
            Ok(Kind::Message(match p["role"].as_str() {
                Some("user") => Role::User,
                Some("assistant") => Role::Assistant,
                Some("system") => Role::System,
                Some("developer") => Role::Injected,
                _ => Role::Unknown,
            }))
        }
        Some("function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call") => {
            e.call_id = text(&p["call_id"]).or_else(|| e.native_id.clone());
            e.tool_name = text(&p["name"]).or_else(|| match p["type"].as_str() {
                Some("local_shell_call") => Some("local_shell".into()),
                Some("web_search_call") => Some("web_search".into()),
                _ => None,
            });
            if let Some(args) = p["arguments"].as_str().or_else(|| p["input"].as_str()) {
                e.bytes = Some(args.len() as u64);
                e.fingerprint = fingerprint(key, args.as_bytes());
            }
            Ok(Kind::ToolCall)
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            e.call_id = text(&p["call_id"]);
            result(
                e,
                &p["output"],
                p["is_error"] == true,
                p["output"]["exit_code"].as_i64(),
                key,
            );
            Ok(Kind::ToolResult)
        }
        // A compaction item carries ciphertext, for example history a reviewer
        // thread starts from. Only the compacted record is a boundary.
        Some("reasoning" | "additional_tools" | "configuration_update" | "compaction") => {
            Ok(Kind::Metadata)
        }
        _ => Err(Diagnostic::UnknownRecord),
    }
}

pub(super) fn parse(
    line: &jsonl::Line<'_>,
    state: &mut State,
    mut e: Event,
    out: &mut Vec<Event>,
    key: Option<&[u8; 32]>,
) -> Result<(), Diagnostic> {
    e.model = state.model.clone();
    e.turn_id = state.turn.clone();
    e.sidechain = state.child;
    let Decoded::Payload(kind, payload) = decode(line, state, &mut e, out)? else {
        return Ok(());
    };
    classify(kind, payload, state, e, out, key)
}

enum Decoded<'a> {
    Skip,
    Installed(#[cfg_attr(not(feature = "transcript-content"), allow(dead_code))] Option<String>),
    Payload(&'a str, &'a Value),
}

fn decode<'a>(
    line: &'a jsonl::Line<'_>,
    state: &mut State,
    e: &mut Event,
    out: &mut Vec<Event>,
) -> Result<Decoded<'a>, Diagnostic> {
    let record = line
        .envelope
        .get_or_init(|| serde_json::from_slice(line.raw()).map_err(|_| Diagnostic::Malformed))
        .as_ref()
        .map_err(|d| *d)?;
    if record.kind != "session_meta" && e.session_id.is_none() {
        e.session_id = line.expected.cloned();
    }
    e.timestamp = record.timestamp.as_ref().filter(|s| s.len() <= 64).cloned();
    if matches!(
        record.kind.as_str(),
        "world_state" | "retained_context" | "dynamic_tools_updated"
    ) {
        return Ok(Decoded::Skip);
    }
    if record.kind == "compacted" {
        let summary = state.installation(record.payload, e.clone(), out)?;
        return Ok(Decoded::Installed(summary));
    }
    let p = line.value(record.payload.get().as_bytes())?;
    if !p.is_object() {
        return Err(Diagnostic::Malformed);
    }
    if !p["thread_id"].is_null() {
        let thread = thread_id(&p["thread_id"])?;
        if e.session_id.as_ref().is_some_and(|id| id != &thread) {
            return Ok(Decoded::Skip);
        }
        e.session_id = Some(thread);
    }
    if let Some(turn) = text(&p["turn_id"]) {
        e.turn_id = Some(turn);
    }
    Ok(Decoded::Payload(&record.kind, p))
}

fn classify(
    kind: &str,
    p: &Value,
    state: &mut State,
    mut e: Event,
    out: &mut Vec<Event>,
    key: Option<&[u8; 32]>,
) -> Result<(), Diagnostic> {
    e.kind = match kind {
        "session_meta" => {
            let resumed = e.session_id.is_some();
            e.session_id = Some(thread_id(p.get("id").unwrap_or(&p["session_id"]))?);
            e.window_id = window(&p["context_window"]["window_id"]);
            e.parent_id = text(&p["parent_thread_id"])
                .or_else(|| text(&p["source"]["subagent"]["thread_spawn"]["parent_thread_id"]));
            // A resumed header may omit the parent. Scope belongs to the
            // selected native thread and cannot be cleared by omission.
            state.child = e.sidechain
                || p["thread_source"] == "subagent"
                || e.parent_id.is_some()
                || p["source"].get("subagent").is_some();
            e.sidechain = state.child;
            if resumed {
                Kind::SessionResumed
            } else {
                Kind::SessionStarted
            }
        }
        "turn_context" => {
            state.model = text(&p["model"]);
            state.turn = e.turn_id.clone();
            e.model = state.model.clone();
            Kind::Metadata
        }
        "token_usage_record" => {
            let id = text(&p["response_id"]).ok_or(Diagnostic::MissingIdentity)?;
            e.model = text(&p["model"]).or(e.model);
            e.usage = Some(usage(&p["usage"])?.ok_or(Diagnostic::Malformed)?);
            e.cumulative = usage(&p["thread_token_usage"])?;
            // Retain native replay evidence for upserts without rewinding later
            // records to a prior model or losing a pending notification.
            if !state.recent.contains(&id) {
                if state.recent.len() >= 256 {
                    state.recent.pop_front();
                }
                state.recent.push_back(id.clone());
                state.model = e.model.clone();
                state.boundary_pending = false;
            }
            e.request_id = Some(id);
            Kind::Usage
        }
        "response_item" => response(p, &mut e, key)?,
        "event_msg" => match p["type"].as_str() {
            Some("thread_settings_applied") => {
                if let Some(model) = text(&p["thread_settings"]["model"]) {
                    state.model = Some(model);
                    e.model = state.model.clone();
                }
                Kind::Metadata
            }
            Some("token_count") => state.snapshot(&p["info"], &mut e)?,
            Some("task_started" | "turn_started") => {
                e.context_window = p["model_context_window"].as_u64();
                state.turn = e.turn_id.clone();
                Kind::TurnStarted
            }
            Some("task_complete" | "turn_complete") => {
                state.turn = None;
                if !p["error"].is_null() {
                    out.push(Event {
                        kind: Kind::RuntimeError,
                        ..e.clone()
                    });
                }
                Kind::TurnCompleted
            }
            Some("turn_aborted") => {
                state.turn = None;
                Kind::TurnInterrupted
            }
            Some("error") => Kind::RuntimeError,
            // Saved only for the separate auto-review model. Codex excludes this
            // usage from the thread total, so it is not a request of the thread.
            Some("raw_response_completed") => Kind::Metadata,
            Some("context_compacted") => {
                if std::mem::take(&mut state.boundary_pending) {
                    return Ok(());
                }
                Kind::Compaction(CompactionKind::Full)
            }
            Some("item_started" | "item_completed") if p["item"]["type"] == "CommandExecution" => {
                let item = &p["item"];
                e.tool_name = Some("exec_command".into());
                e.call_id = text(&item["id"]);
                if p["type"] == "item_started" {
                    Kind::ToolCall
                } else {
                    result(
                        &mut e,
                        &item["aggregated_output"],
                        item["status"] == "failed",
                        item["exit_code"].as_i64(),
                        key,
                    );
                    Kind::ToolResult
                }
            }
            Some(
                "item_completed" | "item_started" | "agent_message" | "user_message"
                | "agent_reasoning",
            ) => return Ok(()),
            _ => return Err(Diagnostic::UnknownRecord),
        },
        _ => return Err(Diagnostic::UnknownRecord),
    };
    out.push(e);
    Ok(())
}

#[cfg(feature = "transcript-content")]
mod projection;

#[cfg(feature = "transcript-content")]
pub(super) fn project(
    line: &jsonl::Line<'_>,
    base: Event,
    out: &mut Vec<ContentRecord>,
    reasoning: bool,
    summaries: bool,
) -> Result<(), Diagnostic> {
    projection::project(line, base, out, reasoning, summaries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "release microbenchmark for replacement-history parsing"]
    fn history_ablation() {
        use std::{hint::black_box, time::Instant};
        let item = r#"{"type":"message","content":"synthetic"}"#;
        let data = format!(
            r#"{{"type":"compacted","payload":{{"window_id":"new","replacement_history":[{}]}}}}"#,
            vec![item; 65536].join(",")
        );
        for full in [true, false, true, false] {
            let start = Instant::now();
            for _ in 0..5 {
                if full {
                    let v: Value = serde_json::from_str(black_box(&data)).unwrap();
                    assert_eq!(v["payload"]["window_id"], "new");
                } else {
                    let mut events = Vec::new();
                    parse(
                        &jsonl::Line::new(black_box(data.as_bytes()), None),
                        &mut State::default(),
                        Event::default(),
                        &mut events,
                        None,
                    )
                    .unwrap();
                    assert_eq!(events[0].window_id.as_deref(), Some("new"));
                }
            }
            println!(
                "bytes={} tree={full} n=5 elapsed={:?}",
                data.len(),
                start.elapsed()
            );
        }
    }
}

#[cfg(all(test, feature = "transcript-content"))]
mod content_tests;
