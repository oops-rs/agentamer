use super::*;

pub(super) fn project(
    line: &jsonl::Line<'_>,
    mut base: Event,
    out: &mut Vec<ContentRecord>,
    reasoning: bool,
    _summaries: bool,
) -> Result<(), Diagnostic> {
    // Physical replay must not suppress a repeated installation or infer prior turns.
    let mut state = State::default();
    let mut events = Vec::new();
    let (kind, p) = match decode(line, &mut state, &mut base, &mut events)? {
        Decoded::Skip => return Ok(()),
        Decoded::Installed(mut summary) => {
            for event in events {
                let blocks = if event.kind == Kind::Message(Role::Summary) {
                    summary.take().map(Block::Text).into_iter().collect()
                } else {
                    vec![]
                };
                out.push(ContentRecord::new(event, blocks));
            }
            return Ok(());
        }
        Decoded::Payload(k, p) => (k, p),
    };
    crate::transcript::content::check_projection(p)?;
    base.parent_id = text(&p["parent_id"]).or_else(|| text(&p["parent_item_id"]));
    base.native_id = text(&p["id"])
        .or_else(|| text(&p["item_id"]))
        .or_else(|| text(&p["client_id"]));
    let is_item = kind == "event_msg"
        && matches!(p["type"].as_str(), Some("item_started" | "item_completed"));
    let raw = if is_item { &p["item"] } else { p };
    if is_item {
        base.native_id = text(&raw["id"]).or(base.native_id);
        base.parent_id = text(&raw["parent_id"]).or(base.parent_id);
    }
    classify(kind, p, &mut state, base.clone(), &mut events, None)?;
    if events.is_empty() && kind == "event_msg" {
        base.kind = match p["type"].as_str() {
            Some("user_message") => Kind::Message(Role::User),
            Some("agent_message") => Kind::Message(Role::Assistant),
            Some("item_started" | "item_completed") => match p["item"]["type"].as_str() {
                Some("UserMessage") => Kind::Message(Role::User),
                Some("AgentMessage") => Kind::Message(Role::Assistant),
                Some("Reasoning") if reasoning => Kind::Reasoning,
                Some("Reasoning" | "ContextCompaction") => Kind::Metadata,
                Some("Extension") if p["item"]["kind"] == "clock.sleep" => Kind::Metadata,
                // Calls nested in a script have no response_item of their own.
                Some(item @ ("McpToolCall" | "ImageView")) => {
                    base.tool_name = Some(if item == "ImageView" {
                        "view_image".into()
                    } else {
                        let part = |v| text(v).ok_or(Diagnostic::MissingIdentity);
                        format!(
                            "mcp__{}__{}",
                            part(&p["item"]["server"])?,
                            part(&p["item"]["tool"])?
                        )
                    });
                    base.call_id = base.native_id.clone();
                    if p["type"] == "item_started" {
                        Kind::ToolCall
                    } else {
                        Kind::ToolResult
                    }
                }
                Some("FileChange" | "Extension") => {
                    base.tool_name = Some(
                        match p["item"]["type"].as_str() {
                            Some("FileChange") => "apply_patch",
                            _ if p["item"]["kind"] == "web.search" => "web_search",
                            _ => return Err(Diagnostic::UnknownRecord),
                        }
                        .into(),
                    );
                    base.call_id = base.native_id.clone();
                    if p["type"] == "item_started" {
                        Kind::ToolCall
                    } else {
                        Kind::ToolResult
                    }
                }
                _ => return Err(Diagnostic::UnknownRecord),
            },
            _ => return Ok(()),
        };
        events.push(base);
    }
    for mut event in events {
        let mut blocks = vec![];
        if reasoning && kind == "response_item" && p["type"] == "reasoning" {
            event.kind = Kind::Reasoning;
            event.bytes = None;
            event.fingerprint = None;
            #[cfg(feature = "transcript-reasoning-summaries")]
            if _summaries && let Some(parts) = p["summary"].as_array() {
                // Never fall back to reasoning_text or notification payloads.
                let summary = parts
                    .iter()
                    .filter(|part| part["type"] == "summary_text")
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !summary.is_empty() {
                    blocks.push(Block::ReasoningSummary(summary));
                }
            }
        }
        match event.kind {
            Kind::Message(Role::Unknown) => blocks.push(Block::Unsupported),
            Kind::Message(_) => {
                fragments(
                    raw.get("content").unwrap_or(&raw["message"]),
                    false,
                    &mut blocks,
                );
                for field in ["images", "local_images"] {
                    for reference in raw[field].as_array().into_iter().flatten() {
                        attachment(reference, &mut blocks);
                    }
                }
            }
            Kind::ToolCall | Kind::ToolResult => match raw["type"].as_str() {
                Some("McpToolCall") => mcp(raw, &mut event, &mut blocks),
                Some("ImageView") => attachment(&raw["path"], &mut blocks),
                _ => tool(raw, &mut event, &mut blocks)?,
            },
            Kind::RuntimeError => {
                let error = if p["type"] == "error" { p } else { &p["error"] };
                if let Some(msg) = error.as_str().or_else(|| error["message"].as_str()) {
                    blocks.push(Block::Error(msg.into()));
                }
                let info = &error["codex_error_info"];
                if let Some(class) = info
                    .as_str()
                    .or_else(|| info.as_object()?.keys().next().map(String::as_str))
                {
                    blocks.push(Block::ErrorClass(class.into()));
                }
                event.status = Some(Status::Failure);
            }
            Kind::TurnInterrupted => {
                event.status = Some(Status::Interrupted);
                if let Some(reason) = p["reason"].as_str() {
                    blocks.push(Block::Stop(reason.into()));
                }
            }
            Kind::TurnCompleted => {
                if let Some(msg) = p["last_agent_message"].as_str() {
                    blocks.push(Block::Text(msg.into()));
                }
                if !p["error"].is_null() {
                    event.status = Some(Status::Failure);
                }
            }
            _ => {}
        }
        if !matches!(
            event.kind,
            Kind::Metadata | Kind::RuntimeError | Kind::Reasoning
        ) && let Some(stop) = raw["stop_reason"]
            .as_str()
            .or_else(|| raw["finish_reason"].as_str())
        {
            blocks.push(Block::Stop(stop.into()));
        }
        if matches!(
            event.kind,
            Kind::SessionStarted
                | Kind::SessionResumed
                | Kind::Metadata
                | Kind::ToolCall
                | Kind::ToolResult
        ) && let Some(cwd) = raw["cwd"].as_str()
        {
            blocks.push(Block::WorkingDirectory(cwd.into()));
        }
        let mut record = ContentRecord::new(event, blocks);
        if kind == "event_msg" {
            record.origin = ContentOrigin::CodexNotification;
        }
        out.push(record);
    }
    Ok(())
}

fn attachment(value: &Value, blocks: &mut Vec<Block>) {
    blocks.push(
        match value.as_str().filter(|s| {
            !s.is_empty()
                && !s
                    .trim_start()
                    .get(..5)
                    .is_some_and(|v| v.eq_ignore_ascii_case("data:"))
        }) {
            Some(s) => Block::Attachment {
                reference: s.into(),
                media_type: None,
            },
            None => Block::Unsupported,
        },
    );
}

fn fragments(raw: &Value, output: bool, blocks: &mut Vec<Block>) {
    let make = if output { Block::Output } else { Block::Text };
    if let Some(s) = raw.as_str() {
        blocks.push(make(s.into()));
        return;
    }
    let Some(parts) = raw.as_array() else {
        blocks.push(Block::Unsupported);
        return;
    };
    for part in parts {
        match part["type"].as_str() {
            Some("text" | "Text" | "input_text" | "output_text") => blocks.push(
                part["text"]
                    .as_str()
                    .map(|s| make(s.into()))
                    .unwrap_or(Block::Unsupported),
            ),
            Some("input_image" | "image") => {
                attachment(part.get("image_url").unwrap_or(&part["url"]), blocks)
            }
            Some("local_image") => attachment(&part["path"], blocks),
            Some("input_file") => {
                attachment(part.get("file_id").unwrap_or(&part["file_url"]), blocks)
            }
            _ => blocks.push(Block::Unsupported),
        }
    }
}

fn string(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}

// Keep the original Arguments. Split only on unprefixed file headers,
// never on hunk text. The slices together retain the exact input bytes.
fn patch_diffs(patch: &str, blocks: &mut Vec<Block>) -> Result<(), Diagnostic> {
    let mut start = 0;
    let mut path = None;
    let mut offset = 0;
    let mut files = 0;
    let mut emit = |path: Option<&str>, part: &str| {
        blocks.push(Block::Diff {
            path: path.map(str::to_owned),
            before: None,
            after: None,
            patch: Some(part.into()),
        });
    };
    for line in patch.split_inclusive('\n') {
        let header = line.trim_end_matches(['\r', '\n']);
        if header == "*** End Patch" {
            break;
        }
        if let Some(next) = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|prefix| header.strip_prefix(prefix))
            .filter(|name| !name.trim().is_empty())
        {
            // Freeform strings bypass the JSON collection limit.
            files += 1;
            if files > 4096 {
                return Err(Diagnostic::Oversized);
            }
            if path.is_some() {
                emit(path, &patch[start..offset]);
                start = offset;
            }
            path = Some(next);
        }
        offset += line.len();
    }
    emit(path, &patch[start..]);
    Ok(())
}

// Server-defined arguments: a field named command or query proves nothing.
fn mcp(raw: &Value, event: &mut Event, blocks: &mut Vec<Block>) {
    if !raw["arguments"].is_null() {
        blocks.push(Block::Arguments(string(&raw["arguments"])));
    }
    if event.kind != Kind::ToolResult {
        return;
    }
    let result = &raw["result"];
    let start = blocks.len();
    if !result["content"].is_null() {
        fragments(&result["content"], true, blocks);
    }
    let bytes = blocks[start..].iter().map(|b| match b {
        Block::Output(s) => s.len() as u64,
        _ => 0,
    });
    event.bytes = Some(bytes.sum());
    if let Some(message) = raw["error"]["message"].as_str() {
        blocks.push(Block::Error(message.into()));
    }
    event.status = Some(match raw["status"].as_str() {
        _ if result["isError"] == true => Status::Failure,
        Some("failed") => Status::Failure,
        Some("completed") => Status::Success,
        _ => Status::Unknown,
    });
}

fn tool(raw: &Value, event: &mut Event, blocks: &mut Vec<Block>) -> Result<(), Diagnostic> {
    let args = raw
        .get("arguments")
        .or_else(|| raw.get("input"))
        .or_else(|| raw.get("action"));
    let parsed = args
        .and_then(Value::as_str)
        .filter(|s| s.trim_start().starts_with('{') && !super::super::jsonl::dense(s.as_bytes()))
        .and_then(|s| crate::checked_json::parse(s.as_bytes()));
    if let Some(args) = args {
        blocks.push(Block::Arguments(string(args)));
        if event.tool_name.as_deref() == Some("apply_patch")
            && let Some(patch) = args.as_str()
        {
            patch_diffs(patch, blocks)?;
        }
    }
    let params = parsed.as_ref().or(args).unwrap_or(raw);
    if let Some(cmd) = params.get("cmd").or_else(|| params.get("command"))
        && (cmd.is_string()
            || cmd
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string)))
    {
        blocks.push(Block::Command(string(cmd)));
    }
    if let Some(query) = raw["query"].as_str() {
        blocks.push(Block::Arguments(query.into()));
    }
    if let Some(changes) = raw["changes"].as_object() {
        for (path, change) in changes {
            let content = || change["content"].as_str().map(str::to_owned);
            blocks.push(Block::Diff {
                path: Some(path.clone()),
                before: if change["type"] == "delete" {
                    content()
                } else {
                    None
                },
                after: if change["type"] == "add" {
                    content()
                } else {
                    None
                },
                patch: change["unified_diff"].as_str().map(str::to_owned),
            });
            if let Some(to) = change["move_path"].as_str() {
                blocks.push(Block::Move {
                    from: path.clone(),
                    to: to.into(),
                });
            }
        }
    }
    let output = raw.get("output").unwrap_or(&raw["aggregated_output"]);
    if !output.is_null() {
        fragments(
            output
                .get("content")
                .or_else(|| output.get("stdout"))
                .unwrap_or(output),
            true,
            blocks,
        );
    }
    if let Some(stderr) = output["stderr"].as_str().or_else(|| raw["stderr"].as_str()) {
        blocks.push(Block::Stderr(stderr.into()));
    }
    match raw["status"].as_str() {
        Some("cancelled" | "interrupted") => event.status = Some(Status::Interrupted),
        Some("failed" | "declined") => event.status = Some(Status::Failure),
        Some("completed" | "success") if event.status != Some(Status::Failure) => {
            event.status = Some(Status::Success)
        }
        _ => {}
    }
    Ok(())
}

impl ContentRecord {
    /// Codex result text with a leading Chunk ID envelope removed when present.
    /// Joins output fragments with newlines. Raw blocks and exit evidence stay intact.
    /// Only call for shell results identified by the corresponding tool call.
    pub fn codex_shell_output(&self) -> Option<std::borrow::Cow<'_, str>> {
        use std::borrow::Cow;
        if self.event.runtime != Runtime::Codex || self.event.kind != Kind::ToolResult {
            return None;
        }
        let mut fragments = self.blocks.iter().filter_map(|block| match block {
            Block::Output(text) => Some(text.as_str()),
            _ => None,
        });
        let mut text = Cow::Borrowed(fragments.next()?);
        for fragment in fragments {
            text.to_mut().push('\n');
            text.to_mut().push_str(fragment);
        }
        if text.starts_with("Chunk ID:") {
            // Match shell_exit's eight-line header. The first delimiter
            // ends the header even when the body contains another one.
            let mut offset = 0;
            for line in text.split_inclusive('\n').take(8) {
                offset += line.len();
                if matches!(
                    line.trim_end_matches(['\r', '\n']),
                    "Output:" | "Final output:"
                ) {
                    match &mut text {
                        Cow::Borrowed(s) => *s = &s[offset..],
                        Cow::Owned(s) => {
                            s.drain(..offset);
                        }
                    }
                    break;
                }
                if line.trim().is_empty() {
                    break;
                }
            }
        }
        Some(text)
    }
}
