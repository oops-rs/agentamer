//! Native launch arguments. Explicit executables, directories and session
//! identities come from the caller. No global configuration is installed.
use crate::pty::Launch;
pub use crate::scheme::Scheme;
use std::path::Path;

#[cfg(feature = "agy")]
pub mod agy;
#[cfg(feature = "claude")]
pub mod claude;
#[cfg(feature = "codex")]
pub mod codex;

/// Caller-selected stdio server. The executable is a path, not a shell command.
pub struct StdioServer<'a> {
    pub name: &'a str,
    pub command: &'a str,
    pub args: &'a [&'a str],
    /// Codex serializes these overrides into process argv via -c.
    /// Never include secrets here.
    pub env: &'a [(&'a str, &'a str)],
}

/// Caller-selected Streamable HTTP MCP server.
/// Pass only the environment variable name in `bearer_token_env_var` and supply
/// the token itself via process environment (such as `SessionConfig::env`),
/// never in `url` or `-c` arguments.
pub struct HttpServer<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub bearer_token_env_var: Option<&'a str>,
}

/// Common terminal and environment defaults for a new agent, including
/// when a caller launches its own ACP client inside the terminal.
pub fn command(program: &Path, cwd: &Path, scheme: Scheme) -> Launch {
    Launch::new(program)
        .current_dir(cwd)
        .env("TERM", "xterm-256color")
        // The daemon's own environment has no terminal in it (launchd gives
        // it none), and no viewer exists yet to ask. The PTY relays bytes
        // unchanged, so advertise 24-bit colour: without it the TUIs fall
        // back to the 256-colour palette and their themes look wrong.
        .env("COLORTERM", "truecolor")
        // Advertise dark/light background via COLORFGBG too: syntax highlighters
        // inside hosted TUIs (such as agy) often read it once at startup and
        // fall back to a light palette on a dark terminal when it is absent.
        .env("COLORFGBG", scheme.colorfgbg())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLAUDE_CODE_MESSAGING_SOCKET")
        .env_remove("CLAUDE_CODE_MESSAGING_TOKEN")
        .env_remove("CLAUDE_PID")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("ANTIGRAVITY_CONVERSATION_ID")
        .utf8_locale()
}

fn valid_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// Write in a private, per-launch directory owned and removed by the caller.
/// Refuse to follow or replace an existing settings file.
#[cfg(any(feature = "claude", feature = "agy"))]
fn settings(path: &Path, value: serde_json::Value) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let bytes = serde_json::to_vec(&value)?;
    let mut file = options.write(true).create_new(true).open(path)?;
    file.write_all(&bytes)
}
