use super::*;

fn string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn attachment(v: &Value) -> Block {
    let source = &v["source"];
    ["filePath", "path", "url", "file_id", "uuid"]
        .iter()
        .find_map(|key| string(&source[*key]).or_else(|| string(&v[*key])))
        .filter(|s| {
            !s.trim_start()
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        })
        .map(|reference| Block::Attachment {
            reference,
            media_type: string(&source["media_type"]).or_else(|| string(&v["media_type"])),
        })
        .unwrap_or(Block::Unsupported)
}

fn diff(v: &Value, blocks: &mut Vec<Block>) {
    let path = string(&v["file_path"]).or_else(|| string(&v["filePath"]));
    let before = string(&v["old_string"]).or_else(|| string(&v["oldString"]));
    let after = string(&v["new_string"])
        .or_else(|| string(&v["newString"]))
        .or_else(|| path.as_ref().and_then(|_| string(&v["content"])));
    let patch = string(&v["patch"]).or_else(|| {
        v["structuredPatch"]
            .as_array()
            .map(|_| v["structuredPatch"].to_string())
    });
    if before.is_some() || after.is_some() || patch.is_some() {
        blocks.push(Block::Diff {
            path,
            before,
            after,
            patch,
        });
    }
}

fn result_blocks(b: &Value, meta: &Value, blocks: &mut Vec<Block>) {
    let streams = meta["stdout"].is_string() || meta["stderr"].is_string();
    if let Some(s) = string(&meta["stdout"]) {
        blocks.push(Block::Output(s));
    }
    if let Some(s) = string(&meta["stderr"]) {
        blocks.push(Block::Stderr(s));
    }
    let content = &b["content"];
    for part in content
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(content))
    {
        match part["type"].as_str() {
            Some("thinking" | "redacted_thinking") => {}
            Some("image" | "document") => blocks.push(attachment(part)),
            _ if part.is_string() || part["type"] == "text" => {
                if !streams {
                    blocks.push(
                        string(part)
                            .or_else(|| string(&part["text"]))
                            .map(Block::Output)
                            .unwrap_or(Block::Unsupported),
                    );
                }
            }
            None if part.is_null() => {}
            _ => blocks.push(Block::Unsupported),
        }
    }
    diff(meta, blocks);
}

pub(super) fn emit(
    r: &Value,
    mut base: Event,
    out: &mut Vec<ContentRecord>,
    reasoning: bool,
    _summaries: bool,
) -> Result<(), Diagnostic> {
    let m = &r["message"];
    base.turn_id = label(&r["turnId"]);
    base.request_id = label(&r["requestId"])
        .or_else(|| label(&m["id"]))
        .or_else(|| label(&r["requestRef"]));
    base.model = label(&m["model"]);
    let synthetic = m["model"] == "<synthetic>" || r["isSynthetic"] == true;
    let role = classify(r, &mut base, synthetic);
    let mut tail = Vec::new();
    if let Some(s) = label(&m["stop_reason"]) {
        tail.push(Block::Stop(s));
    }
    if r["type"] == "system" && r["subtype"] == "interrupted" {
        base.kind = Kind::TurnInterrupted;
        base.status = Some(Status::Interrupted);
    }
    if base.kind == Kind::RuntimeError {
        if let Some(class) = label(&r["error"]["type"]).or_else(|| label(&r["error"])) {
            tail.push(Block::ErrorClass(class));
        }
        base.status = Some(Status::Failure);
        if let Some(s) = string(&r["error"]["message"]) {
            tail.push(Block::Error(s));
        }
    }
    let content = match r["type"].as_str() {
        Some("assistant" | "user") => &m["content"],
        // Internal rows keep their identity and links, never their contents.
        _ if base.kind == Kind::Metadata => &Value::Null,
        Some("system") if r["content"].is_null() && r["message"].is_string() => &r["message"],
        Some("system") => &r["content"],
        Some("summary") => {
            base.kind = Kind::Message(Role::Summary);
            &r["summary"]
        }
        Some("attachment") => {
            let a = &r["attachment"];
            match a["type"].as_str() {
                Some("queued_command") => &a["prompt"],
                Some("hook_additional_context") => &a["content"],
                _ => {
                    tail.push(attachment(a));
                    &Value::Null
                }
            }
        }
        _ => {
            tail.push(Block::Unsupported);
            &Value::Null
        }
    };
    let parts = content
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(content));
    if parts.len() > 256 {
        return Err(Diagnostic::Oversized);
    }
    let single = parts.iter().filter(|b| b["type"] == "tool_result").count() == 1;
    let start = out.len();
    if let Some(role) = role {
        base.kind = Kind::Message(role);
    }
    for b in parts {
        let mut e = base.clone();
        let mut blocks = Vec::new();
        match b["type"].as_str() {
            Some("thinking" | "redacted_thinking") if reasoning => {
                e.kind = Kind::Reasoning;
                e.bytes = None;
                e.fingerprint = None;
                e.status = None;
                #[cfg(feature = "transcript-reasoning-summaries")]
                if _summaries
                    && role == Some(Role::Assistant)
                    && m["role"] == "assistant"
                    && b["type"] == "thinking"
                    && m["model"].as_str().is_some_and(summarizes_thinking)
                    && let Some(summary) = b["thinking"].as_str().filter(|s| !s.is_empty())
                {
                    blocks.push(Block::ReasoningSummary(summary.into()));
                }
            }
            Some("thinking" | "redacted_thinking") => continue,
            None if b.is_null() => continue,
            _ if b.is_string() || b["type"] == "text" => {
                if let Some(s) = string(b).or_else(|| string(&b["text"])) {
                    e.bytes = Some(s.len() as u64);
                    blocks.push(if e.kind == Kind::RuntimeError {
                        Block::Error(s)
                    } else {
                        Block::Text(s)
                    });
                } else {
                    e.kind = Kind::Diagnostic(Diagnostic::Malformed);
                    blocks.push(Block::Unsupported);
                }
            }
            Some("tool_use") if role == Some(Role::Assistant) => {
                e.kind = Kind::ToolCall;
                e.call_id = label(&b["id"]);
                e.tool_name = label(&b["name"]);
                if let Some(input) = b.get("input") {
                    let args = input.to_string();
                    e.bytes = Some(args.len() as u64);
                    blocks.push(Block::Arguments(args));
                    if let Some(cmd) = string(&input["command"]) {
                        blocks.push(Block::Command(cmd));
                    }
                    diff(input, &mut blocks);
                } else {
                    blocks.push(Block::Unsupported);
                }
            }
            Some("tool_result") if r["type"] == "user" => {
                let meta = if single {
                    &r["toolUseResult"]
                } else {
                    &Value::Null
                };
                tool_result(&mut e, b, meta, None);
                result_blocks(b, meta, &mut blocks);
            }
            Some("image" | "document") => blocks.push(attachment(b)),
            _ => {
                e.kind = Kind::Diagnostic(Diagnostic::UnknownRecord);
                blocks.push(Block::Unsupported);
            }
        }
        out.push(ContentRecord::new(e, blocks));
    }
    if out.len() == start {
        if tail.is_empty() && role.is_some() {
            base.kind = Kind::Diagnostic(if content.is_null() {
                Diagnostic::Malformed
            } else {
                Diagnostic::Unsupported
            });
        }
        out.push(ContentRecord::new(base, tail));
    } else if !tail.is_empty()
        && let Some(last) = out.last_mut()
    {
        // Unsupported fragments stay diagnostic-only. Preserve the native
        // envelope evidence under its own index instead of redacting it.
        if matches!(last.event.kind, Kind::Diagnostic(_) | Kind::Reasoning) {
            out.push(ContentRecord::new(base, tail));
        } else {
            last.blocks.extend(tail);
        }
    }
    Ok(())
}

// Anthropic documents that thinking text is only ever a summary, except for
// accounts granted raw thinking. Claude 3.7 predates that. Accept the
// first-party ID form `claude-<family>-<major>[-<minor>][-<yyyymmdd>]` from
// Claude 4 on, so new models work without a release. Everything else,
// including Claude 3, decorated proxy names and other vendors, stays hidden.
#[cfg(feature = "transcript-reasoning-summaries")]
fn summarizes_thinking(model: &str) -> bool {
    fn number(s: &str) -> Option<u32> {
        (!s.starts_with('0') || s == "0")
            .then_some(s)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))?
            .parse()
            .ok()
    }
    let Some((family, version)) = model
        .strip_prefix("claude-")
        .and_then(|rest| rest.split_once('-'))
    else {
        return false;
    };
    if family.is_empty() || !family.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let mut parts: Vec<_> = version.split('-').collect();
    if parts.len() > 1 && parts.last().is_some_and(|p| p.len() == 8) {
        let date = parts.pop().and_then(number);
        if !date.is_some_and(|d| (20_250_000..30_000_000).contains(&d)) {
            return false;
        }
    }
    let short = |s: &str| number(s).filter(|_| s.len() <= 2);
    match parts[..] {
        [major] => short(major).is_some_and(|n| n >= 4),
        [major, minor] => short(major).is_some_and(|n| n >= 4) && short(minor).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
