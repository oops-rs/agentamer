use super::{Event, Runtime};
use serde::{Deserialize, Serialize};

/// What a native tool does, for display and counting. Names come from the
/// transcript, so never use a category to grant or skip an approval.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ToolCategory {
    Shell,
    Read,
    /// Change part of an existing file. A Codex patch can also add or delete.
    Edit,
    /// Create or replace a whole file.
    Write,
    /// Search or list local files.
    Search,
    WebSearch,
    WebFetch,
    SubAgent,
    /// The agent's own task list.
    Plan,
    Mcp,
    /// Any other name, including tools added by later CLI versions.
    Other,
}

impl ToolCategory {
    /// Classify an exact tool name as written by `runtime`. Names of one
    /// runtime are `Other` in another.
    pub fn of(runtime: Runtime, name: &str) -> Self {
        let mcp = || {
            name.strip_prefix("mcp__")
                .and_then(|rest| rest.split_once("__"))
                .is_some_and(|(server, tool)| !server.is_empty() && !tool.is_empty())
        };
        match runtime {
            Runtime::Claude => match name {
                "Bash" | "PowerShell" => Self::Shell,
                "Read" => Self::Read,
                "Edit" | "MultiEdit" | "NotebookEdit" => Self::Edit,
                "Write" => Self::Write,
                "Grep" | "Glob" | "LS" => Self::Search,
                "WebSearch" => Self::WebSearch,
                "WebFetch" => Self::WebFetch,
                "Agent" | "Task" => Self::SubAgent,
                "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" => Self::Plan,
                _ if mcp() => Self::Mcp,
                _ => Self::Other,
            },
            // `exec` runs a script whose nested calls have their own items.
            Runtime::Codex => match name {
                "exec_command" | "write_stdin" | "shell" | "shell_command" | "local_shell" => {
                    Self::Shell
                }
                "read_file" | "view_image" => Self::Read,
                "apply_patch" => Self::Edit,
                "web_search" => Self::WebSearch,
                "spawn_agent" => Self::SubAgent,
                "update_plan" => Self::Plan,
                _ if mcp() => Self::Mcp,
                _ => Self::Other,
            },
            Runtime::Agy => match name {
                "run_command" | "send_command_input" | "command_status" => Self::Shell,
                "read_file" | "view_file" | "view_file_outline" | "view_code_item" => Self::Read,
                "edit_file" | "replace_file_content" | "multi_replace_file_content" => Self::Edit,
                "write_file" | "write_to_file" => Self::Write,
                "grep_search" | "search_directory" | "find_by_name" | "list_dir" => Self::Search,
                "search_web" => Self::WebSearch,
                "read_url_content" | "fetch_url" => Self::WebFetch,
                "invoke_subagent" => Self::SubAgent,
                "update_steps" => Self::Plan,
                "call_mcp_tool" => Self::Mcp,
                _ => Self::Other,
            },
        }
    }
}

impl Event {
    /// Category of `tool_name`, when the record names a tool. A result often
    /// has no name: take it from the call with the same `call_id`.
    pub fn tool_category(&self) -> Option<ToolCategory> {
        self.tool_name
            .as_deref()
            .map(|name| ToolCategory::of(self.runtime, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_exact_and_scoped_to_their_runtime() {
        use ToolCategory::*;
        for (runtime, name, expected) in [
            (Runtime::Claude, "Bash", Shell),
            (Runtime::Claude, "NotebookEdit", Edit),
            (Runtime::Claude, "Write", Write),
            (Runtime::Claude, "Agent", SubAgent),
            (Runtime::Claude, "mcp__senate__ask", Mcp),
            (Runtime::Claude, "mcp__senate", Other),
            (Runtime::Claude, "mcp____ask", Other),
            (Runtime::Claude, "bash", Other),
            (Runtime::Claude, "run_command", Other),
            (Runtime::Codex, "exec_command", Shell),
            (Runtime::Codex, "exec", Other),
            (Runtime::Codex, "apply_patch", Edit),
            (Runtime::Codex, "mcp__senate__ask", Mcp),
            (Runtime::Codex, "Bash", Other),
            (Runtime::Agy, "run_command", Shell),
            (Runtime::Agy, " run_command", Other),
            (Runtime::Agy, "search_web", WebSearch),
            (Runtime::Agy, "call_mcp_tool", Mcp),
            (Runtime::Agy, "mcp__senate__ask", Other),
            (Runtime::Agy, "", Other),
        ] {
            assert_eq!(ToolCategory::of(runtime, name), expected, "{name}");
        }
        let mut event = Event::default();
        assert_eq!(event.tool_category(), None);
        event.tool_name = Some("web_search".into());
        assert_eq!(event.tool_category(), Some(WebSearch));
    }
}
