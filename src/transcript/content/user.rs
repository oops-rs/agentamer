use std::borrow::Cow;

/// Presentation hints for user-role text. These patterns can also occur in
/// genuine prompts, so they cannot establish authorship or authorize actions.
/// The original content blocks remain available for lossless processing.
#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub enum UserText<'a> {
    /// Trimmed prompt with system reminders removed.
    Prompt(Cow<'a, str>),
    /// Empty text or a recognized runtime context or command prefix.
    Injected,
    /// A runtime marker for an interrupted turn.
    Interrupted,
}

impl std::fmt::Debug for UserText<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Prompt(_) => "Prompt(..)",
            Self::Injected => "Injected",
            Self::Interrupted => "Interrupted",
        })
    }
}

/// Classify the plain prompt portion of a user message after separating any
/// application-specific delivery envelopes. Join text fragments first since
/// reminders can span blocks. A reminder without a closing tag consumes the
/// rest of the input. Application-specific prefixes are left to the caller.
///
/// Use only for user-role messages. In particular, a prompt-like string in
/// a runtime-marked injected message does not turn it into a user message.
pub fn plain_user_text(text: &str) -> UserText<'_> {
    let text = strip_reminders(text.trim());
    if text.starts_with("[Request interrupted by user") && text.ends_with(']') {
        return UserText::Interrupted;
    }
    if text.is_empty()
        || [
            "# AGENTS.md instructions",
            "<environment_context>",
            "<local-command",
            "<command-name>",
            "<user_action>",
            "<subagent_notification>",
            "<task-notification>",
            "<queued-command",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
        return UserText::Injected;
    }
    UserText::Prompt(text)
}

fn strip_reminders(text: &str) -> Cow<'_, str> {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let Some((head, mut rest)) = text.split_once(OPEN) else {
        return Cow::Borrowed(text);
    };
    let mut clean = String::from(head);
    while let Some((_, tail)) = rest.split_once(CLOSE) {
        let Some((between, next)) = tail.split_once(OPEN) else {
            clean.push_str(tail);
            break;
        };
        clean.push_str(between);
        rest = next;
    }
    clean.truncate(clean.trim_end().len());
    clean.drain(..clean.len() - clean.trim_start().len());
    Cow::Owned(clean)
}

/// Extract the payload of an Antigravity SYSTEM_SDK hook delivery before
/// application envelope parsing. Accept only a leading `<USER_REQUEST>` pair
/// followed by whitespace or an `<ADDITIONAL_METADATA>` block. Otherwise
/// return the entire trimmed input. The message retains its original role.
pub fn unwrap_user_request(text: &str) -> &str {
    let text = text.trim();
    let Some((payload, tail)) = text
        .strip_prefix("<USER_REQUEST>")
        .and_then(|rest| rest.split_once("</USER_REQUEST>"))
    else {
        return text;
    };
    let tail = tail.trim();
    if tail.is_empty()
        || (tail.starts_with("<ADDITIONAL_METADATA>") && tail.ends_with("</ADDITIONAL_METADATA>"))
    {
        payload.trim()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_prefixes_only_match_at_the_start() {
        for marker in [
            "# AGENTS.md instructions for /project",
            "<environment_context>",
            "<local-command-stdout>",
            "<command-name>",
            "<user_action>",
            "<subagent_notification>",
            "<task-notification>",
            "<queued-command id='1'>",
        ] {
            assert_eq!(
                plain_user_text(&format!(" \n{marker} context")),
                UserText::Injected
            );
            let quoted = format!("explain {marker}");
            assert_eq!(
                plain_user_text(&quoted),
                UserText::Prompt(Cow::Borrowed(&quoted))
            );
        }
        assert_eq!(plain_user_text(" \n"), UserText::Injected);
    }

    #[test]
    fn reminders_are_removed_before_classification() {
        let reminder = "<system-reminder>hidden</system-reminder>";
        assert_eq!(plain_user_text(reminder), UserText::Injected);
        assert_eq!(
            plain_user_text(&format!("{reminder} \n <command-name>")),
            UserText::Injected
        );
        assert_eq!(
            plain_user_text(&format!("{reminder} 你好{reminder}世界  {reminder}")),
            UserText::Prompt("你好世界".into())
        );
        assert_eq!(
            plain_user_text("keep  <system-reminder>unfinished"),
            UserText::Prompt("keep".into())
        );
        assert_eq!(
            plain_user_text("<system-reminder>unfinished"),
            UserText::Injected
        );
        assert_eq!(
            plain_user_text(&format!(
                "{reminder} [Request interrupted by user for tool use]"
            )),
            UserText::Interrupted
        );
        assert!(matches!(
            plain_user_text("[Request interrupted by user] more"),
            UserText::Prompt(_)
        ));
    }

    #[test]
    fn plain_prompts_borrow_and_debug_hides_content() {
        let prompt = plain_user_text("  [senate] private \n");
        assert!(matches!(
            prompt,
            UserText::Prompt(Cow::Borrowed("[senate] private"))
        ));
        assert_eq!(format!("{prompt:?}"), "Prompt(..)");
    }

    #[test]
    fn unwrap_only_complete_hook_deliveries() {
        let request = "<USER_REQUEST> hello \n</USER_REQUEST>";
        assert_eq!(unwrap_user_request(request), "hello");
        assert_eq!(
            unwrap_user_request(&format!(
                "  {request}\n<ADDITIONAL_METADATA>meta</ADDITIONAL_METADATA>  "
            )),
            "hello"
        );
        for malformed in [
            "prefix <USER_REQUEST>hello</USER_REQUEST>",
            "<USER_REQUEST>hello",
            "<USER_REQUEST>hello</USER_REQUEST> extra",
            "<USER_REQUEST>hello</USER_REQUEST><ADDITIONAL_METADATA>",
        ] {
            assert_eq!(unwrap_user_request(malformed), malformed);
        }
    }
}
