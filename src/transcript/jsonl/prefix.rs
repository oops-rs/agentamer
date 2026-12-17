//! Best-effort tool identity for oversized JSONL diagnostics.
use super::{Diagnostic, Event, Kind, Runtime};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;

pub(crate) const BUDGET: usize = 4096;

#[derive(Default)]
struct Fields {
    kind: Option<String>,
    id: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    tool_use_id: Option<String>,
}

#[derive(Default)]
struct Record {
    envelope: Option<String>,
    payload: Fields,
    item: Fields,
    block: Option<Fields>,
}

// Only visit native envelope paths. In particular, never search arguments,
// nested output, or reasoning for strings resembling identity fields.
enum Path<'a> {
    Root(Runtime, &'a mut Record),
    Payload(&'a mut Record),
    Message(&'a mut Record),
    Blocks(&'a mut Option<Fields>),
    Tool(&'a mut Fields),
}

impl<'de> DeserializeSeed<'de> for Path<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        match self {
            Self::Blocks(_) => de.deserialize_seq(self),
            _ => de.deserialize_map(self),
        }
    }
}

impl<'de> Visitor<'de> for Path<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("native transcript object or content array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if let Self::Blocks(blocks) = self {
            loop {
                let mut block = Fields::default();
                let result = seq.next_element_seed(Path::Tool(&mut block));
                // Preserve the partial last block on EOF. A physical
                // diagnostic cannot identify two calls unambiguously.
                let is_tool = matches!(block.kind.as_deref(), Some("tool_result" | "tool_use"))
                    || (block.kind.is_none() && block.tool_use_id.is_some());
                if is_tool && blocks.replace(block).is_some() {
                    return Err(serde::de::Error::custom("multiple tool identities"));
                }
                if result?.is_none() {
                    break;
                }
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match (&mut self, key.as_str()) {
                (Self::Root(_, r), "type") => r.envelope = Some(map.next_value()?),
                (Self::Root(Runtime::Codex, r), "payload") => {
                    map.next_value_seed(Path::Payload(r))?
                }
                (Self::Root(Runtime::Claude, r), "message") => {
                    map.next_value_seed(Path::Message(r))?
                }
                (Self::Message(r), "content") => map.next_value_seed(Path::Blocks(&mut r.block))?,
                (Self::Payload(r), "item") => map.next_value_seed(Path::Tool(&mut r.item))?,
                (Self::Payload(r), k) => r.payload.read(k, &mut map)?,
                (Self::Tool(fields), k) => fields.read(k, &mut map)?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

impl Fields {
    fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
        let target = match key {
            "type" => {
                self.kind = Some(map.next_value()?);
                return Ok(());
            }
            "id" => &mut self.id,
            "call_id" => &mut self.call_id,
            "tool_use_id" => &mut self.tool_use_id,
            "name" => &mut self.name,
            _ => {
                map.next_value::<IgnoredAny>()?;
                return Ok(());
            }
        };
        *target = map
            .next_value::<Option<String>>()?
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control));
        Ok(())
    }
}

pub(crate) fn annotate(event: &mut Event, prefix: &[u8]) {
    if event.kind != Kind::Diagnostic(Diagnostic::Oversized) {
        return;
    }
    let mut record = Record::default();
    let mut de = serde_json::Deserializer::from_slice(&prefix[..prefix.len().min(BUDGET)]);
    // EOF is expected. The visitor commits a field only after decoding its
    // closing quote, even if a later field ends inside a UTF-8 sequence.
    if Path::Root(event.runtime, &mut record)
        .deserialize(&mut de)
        .is_err_and(|e| !e.is_eof())
    {
        return;
    }
    let envelope = record.envelope.as_deref();
    let p = record.payload;
    let kind = p.kind.as_deref();
    let (id, name) = match event.runtime {
        Runtime::Codex
            if matches!(envelope, None | Some("event_msg"))
                && matches!(p.kind.as_deref(), Some("item_started" | "item_completed"))
                && record.item.kind.as_deref() == Some("CommandExecution") =>
        {
            (record.item.id, Some("exec_command".into()))
        }
        Runtime::Codex if matches!(envelope, None | Some("response_item")) => match kind {
            Some("function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call") => {
                let name = p.name.or_else(|| match kind {
                    Some("local_shell_call") => Some("local_shell".into()),
                    Some("web_search_call") => Some("web_search".into()),
                    _ => None,
                });
                (p.call_id.or(p.id), name)
            }
            Some("function_call_output" | "custom_tool_call_output") | None
                if p.call_id.is_some() =>
            {
                (p.call_id, p.name)
            }
            _ => return,
        },
        Runtime::Claude => {
            let Some(b) = record.block else { return };
            match (envelope, b.kind.as_deref()) {
                (None | Some("assistant"), Some("tool_use")) => (b.id, b.name),
                (None | Some("user"), Some("tool_result") | None) => (b.tool_use_id, b.name),
                _ => return,
            }
        }
        _ => return,
    };
    event.call_id = id;
    event.tool_name = name;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(runtime: Runtime, prefix: &[u8], id: Option<&str>, name: Option<&str>) {
        let mut event = Event {
            kind: Kind::Diagnostic(Diagnostic::Oversized),
            runtime,
            position: 73,
            bytes: Some(9999),
            ..Event::default()
        };
        let expected = Event {
            call_id: id.map(String::from),
            tool_name: name.map(String::from),
            ..event.clone()
        };
        annotate(&mut event, prefix);
        assert_eq!(event.call_id, expected.call_id);
        assert_eq!(event.tool_name, expected.tool_name);
        assert_eq!(event, expected);
    }

    #[test]
    fn codex_payloads_and_command_items() {
        check(Runtime::Codex, br#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"edit","call_id":"a\u0031","input":"..."#, Some("a1"), Some("edit"));
        check(
            Runtime::Codex,
            br#"{"payload":{"call_id":"call-1","output":"Process exited"#,
            Some("call-1"),
            None,
        );
        check(Runtime::Codex, br#"{"type":"event_msg","payload":{"type":"item_completed","item":{"id":"c","type":"CommandExecution","aggregated_output":"..."#, Some("c"), Some("exec_command"));
    }

    #[test]
    fn claude_blocks_do_not_mix_fields() {
        check(Runtime::Claude, br#"{"message":{"content":[{"type":"text","name":"wrong"},{"tool_use_id":"b","content":[{"text":"..."#, Some("b"), None);
        check(Runtime::Claude, br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Bash","input":{"id":"wrong","name":"..."#, Some("a"), Some("Bash"));
        check(Runtime::Claude, br#"{"message":{"content":[{"type":"tool_result","tool_use_id":"a"},{"type":"tool_result","tool_use_id":"b","content":"..."#, None, None);
    }

    #[test]
    fn ignores_nested_and_non_tool_data() {
        check(
            Runtime::Codex,
            br#"{"payload":{"type":"reasoning","call_id":"wrong","name":"wrong","summary":"..."#,
            None,
            None,
        );
        check(Runtime::Codex, br#"{"payload":{"type":"function_call_output","output":{"call_id":"wrong","name":"wrong","text":"..."#, None, None);
        check(
            Runtime::Claude,
            br#"{"message":{"content":[{"type":"thinking","tool_use_id":"wrong","thinking":"..."#,
            None,
            None,
        );
    }

    #[test]
    fn only_complete_valid_labels_inside_budget() {
        let line = br#"{"payload":{"type":"function_call_output","call_id":"ok""#;
        for n in 0..line.len() {
            check(Runtime::Codex, &line[..n], None, None);
        }
        let mut padded = vec![b' '; BUDGET - line.len()];
        padded.extend_from_slice(line);
        check(Runtime::Codex, &padded, Some("ok"), None);
        padded.insert(0, b' ');
        check(Runtime::Codex, &padded, None, None);
        check(
            Runtime::Claude,
            br#"{"message":{"content":[{"type":"tool_use","id":"a\nb","name":""}"#,
            None,
            None,
        );
        let long = format!(
            r#"{{"payload":{{"call_id":"{}","output":"..."#,
            "x".repeat(257)
        );
        check(Runtime::Codex, long.as_bytes(), None, None);
    }
}
