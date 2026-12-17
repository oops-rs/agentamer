use super::proto::{Checked, Fields, Invalid};
use crate::transcript::*;

fn label(text: &str) -> bool {
    !text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control)
}

pub(super) fn generation(data: &[u8], event: &mut Event) -> Checked<Option<i64>> {
    let generation = Fields::parse(data)?;
    let anchor = generation.first_step()?;
    let chat = generation.nested(1)?;
    let fields = chat.nested(4)?;
    event.timestamp = chat
        .nested(9)
        .and_then(|time| time.timestamp(4))
        .ok()
        .flatten();
    event.kind = if fields.number(6)? != Some(24) {
        Kind::Diagnostic(Diagnostic::UnsupportedProvider)
    } else if let Some(id) = fields.text(11)?.filter(|s| label(s)) {
        let input = fields.number(2)?;
        let creation = fields.number(4)?;
        let cached = fields.number(5)?;
        let output = fields.number(3)?;
        let reasoning = fields.number(9)?;
        let visible = fields.number(10)?;
        // Proto3 omits zero-valued scalar counters. An entirely absent
        // component group is weaker evidence and is kept unknown.
        let sum = input
            .unwrap_or_default()
            .checked_add(creation.unwrap_or_default())
            .and_then(|n| n.checked_add(cached.unwrap_or_default()));
        let split = reasoning
            .unwrap_or_default()
            .checked_add(visible.unwrap_or_default());
        if sum.is_none() || split.is_none() {
            Kind::Diagnostic(Diagnostic::Overflow)
        } else if output.is_some() && (reasoning.is_some() || visible.is_some()) && output != split
        {
            Kind::Diagnostic(Diagnostic::Ambiguous)
        } else if input
            .or(creation)
            .or(cached)
            .or(output)
            .or(visible)
            .or(reasoning)
            .is_none()
        {
            Kind::Diagnostic(Diagnostic::Malformed)
        } else {
            event.request_id = Some(id.into());
            event.model = fields
                .number(1)?
                .or(chat.number(3)?)
                .map(|code| format!("agy:{code}"));
            event.usage = Some(TokenUsage {
                input: input.or(creation).or(cached).and(sum),
                output,
                creation,
                cached,
                reasoning,
                visible,
                uncached: input,
                total: None,
            });
            Kind::Usage
        }
    } else {
        Kind::Diagnostic(Diagnostic::MissingIdentity)
    };
    Ok(anchor)
}

fn size(event: &mut Event, value: Option<&str>, key: Option<&[u8; 32]>) {
    if let Some(s) = value {
        event.bytes = Some(s.len() as u64);
        event.fingerprint = fingerprint(key, s.as_bytes());
    }
}

pub(super) fn step(
    row: &super::Record,
    event: &mut Event,
    source: &Source,
    #[cfg(feature = "transcript-content")] mut blocks: Option<&mut [Vec<Block>; 2]>,
) -> Checked<Option<Event>> {
    let (kind, status, metadata, data) = (row.kind, row.status, &row.metadata, &row.data);
    let meta = Fields::parse(metadata)?;
    event.timestamp = meta.timestamp(1)?;
    if status == 5 {
        return Ok(None);
    }
    let step = Fields::parse(data)?;
    if step.number(1)? != Some(kind as u64) || step.number(4)?.unwrap_or_default() != status as u64
    {
        return Err(Invalid);
    }
    match kind {
        14 => {
            event.kind = Kind::Message(match meta.number(3)? {
                Some(4) => Role::User,
                Some(6) => Role::Injected,
                _ => Role::Unknown,
            });
            let input = step.required(19)?;
            let user = input.user_text()?;
            size(event, user.as_deref(), None);
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks.as_deref_mut() {
                event.native_id = input.text(19)?.filter(|s| label(s)).map(String::from);
                if let Some(text) = user {
                    out[0].push(Block::Text(text));
                } else if let Some(query) = input.text(1)? {
                    out[0].push(Block::Query(query.into()));
                }
                for item in input.messages(3) {
                    let scope = item?.nested(2)?;
                    for tag in [1, 2] {
                        let path = scope.nested(tag)?;
                        attachment(&mut out[0], path.text(5)?.or(path.text(1)?), None);
                    }
                }
                for image in input.messages(5) {
                    let image = image?;
                    attachment(&mut out[0], image.text(4)?, image.text(2)?);
                }
                media(&input, 9, &mut out[0])?;
            }
        }
        15 => {
            let planner = step.required(20)?;
            let reply = planner.text(8)?.or(planner.text(1)?);
            if let Some(reply) = reply {
                event.kind = Kind::Message(Role::Assistant);
                size(event, Some(reply), None);
                #[cfg(feature = "transcript-content")]
                if let Some(out) = blocks.as_deref_mut() {
                    out[0].push(Block::Text(reply.into()));
                }
            }
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks.as_deref_mut() {
                event.native_id = planner
                    .text(6)?
                    .or(planner.text(15)?)
                    .filter(|s| label(s))
                    .map(String::from);
                media(&planner, 20, &mut out[0])?;
                if let Some(reason) = planner.number(12)? {
                    out[0].push(Block::Stop(format!("agy:{reason}")));
                }
            }
            if matches!(status, 6 | 12) {
                let mut interrupted = event.clone();
                interrupted.kind = Kind::TurnInterrupted;
                interrupted.bytes = None;
                return Ok(Some(interrupted));
            }
        }
        17 => {
            event.kind = Kind::RuntimeError;
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks.as_deref_mut() {
                let error = step.nested(24)?;
                if error.number(5)? == Some(1)
                    && let Some(msg) = error.nested(3)?.text(1)?.or(step.nested(31)?.text(1)?)
                {
                    out[0].push(Block::Error(msg.into()));
                }
            }
        }
        23 if status == 3 => {
            let _checkpoint = step.required(30)?;
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks.as_deref_mut() {
                for tag in [4, 5, 6] {
                    if let Some(text) = _checkpoint.text(tag)? {
                        out[0].push(Block::Text(text.into()));
                    }
                }
            }
            event.kind = Kind::Compaction(CompactionKind::Checkpoint);
        }
        23 => (),
        101 => {
            event.kind = Kind::Message(Role::System);
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks {
                let system = step.nested(114)?;
                if let Some(text) = system.text(1)? {
                    out[0].push(Block::Text(text.into()));
                }
                media(&system, 6, &mut out[0])?;
            }
        }
        132 => {
            let original = meta.nested(4)?;
            let edited = meta.nested(29)?;
            let name = edited
                .text(2)?
                .or(original.text(2)?)
                .filter(|s| label(s))
                .ok_or(Invalid)?;
            event.call_id = original.text(1)?.filter(|s| label(s)).map(String::from);
            event.tool_name = Some(name.into());
            event.kind = Kind::ToolCall;
            let args = edited.text(3)?.or(original.text(3)?);
            size(event, args, source.key.as_ref());
            #[cfg(feature = "transcript-content")]
            if let (Some(out), Some(args)) = (blocks.as_deref_mut(), args) {
                out[0].push(Block::Arguments(args.into()));
            }
            if !matches!(status, 3 | 4 | 6 | 7 | 12) {
                return Ok(None);
            }
            let result = step.required(140)?.nested(2)?;
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks.as_deref_mut() {
                if let Some(text) = result.text(1)? {
                    out[1].push(Block::Output(text.into()));
                }
                media(&result, 4, &mut out[1])?;
                attachment(&mut out[1], result.text(7)?, None);
                if let Some(msg) = step.nested(31)?.text(1)? {
                    out[1].push(Block::Error(msg.into()));
                }
            }
            let mut output = event.clone();
            output.kind = Kind::ToolResult;
            output.bytes = None;
            output.fingerprint = None;
            output.status = Some(match status {
                3 => Status::Success,
                6 | 12 => Status::Interrupted,
                _ => Status::Failure,
            });
            size(
                &mut output,
                result.text(1)?.or(step.nested(31)?.text(1)?),
                source.key.as_ref(),
            );
            if name == "run_command" {
                let payload = result.nested(6)?;
                if payload.text(1)? == Some("type.googleapis.com/exa.cortex.core.tools.RunCommand")
                {
                    let command = payload.required(2)?;
                    #[cfg(feature = "transcript-content")]
                    if let Some(out) = blocks {
                        if let Some(cmd) = command.text(6)? {
                            out[0].push(Block::Command(cmd.into()));
                        }
                        // Optional cwd must not invalidate command or exit evidence.
                        if let Ok(Some(cwd)) = command.text(7) {
                            out[0].push(Block::WorkingDirectory(cwd.into()));
                        }
                    }
                    if command.number(8)?.unwrap_or_default() == 0 {
                        output.exit_code = Some(
                            i32::try_from(command.number(1)?.unwrap_or_default() as i64)
                                .map_err(|_| Invalid)?,
                        );
                    }
                    if command.number(2)?.unwrap_or_default() != 0
                        || output.exit_code.is_some_and(|n| n != 0)
                    {
                        output.status = Some(Status::Failure);
                    }
                }
            }
            return Ok(Some(output));
        }
        _ => {
            event.kind = Kind::Diagnostic(Diagnostic::UnknownRecord);
            #[cfg(feature = "transcript-content")]
            if let Some(out) = blocks {
                out[0].push(Block::Unsupported);
            }
        }
    }
    Ok(None)
}

#[cfg(feature = "transcript-content")]
fn attachment(out: &mut Vec<Block>, reference: Option<&str>, mime: Option<&str>) {
    if let Some(reference) = reference.filter(|s| !s.is_empty()) {
        if reference
            .trim_start()
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            out.push(Block::Unsupported);
            return;
        }
        out.push(Block::Attachment {
            reference: reference.into(),
            media_type: mime.map(str::to_owned),
        });
    }
}
#[cfg(feature = "transcript-content")]
fn media(fields: &Fields<'_>, tag: u32, out: &mut Vec<Block>) -> Checked<()> {
    for item in fields.messages(tag) {
        let item = item?;
        attachment(
            out,
            item.text(5)?.or(item.text(25)?).or(item.text(8)?),
            item.text(1)?,
        );
    }
    Ok(())
}
