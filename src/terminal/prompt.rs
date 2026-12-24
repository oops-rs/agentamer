//! Detect choices that native permission events may miss, such as a trust
//! dialog at startup. The host combines two observations.
//!
//! - the TUI has written nothing for [`QUIET`]: a turn that is running
//!   keeps repainting its spinner or its timer;
//! - the bottom of the screen is a choice menu: options numbered in order,
//!   `1.` then `2.`, on nearby lines, one of them marked by the selection
//!   glyph a TUI puts before the highlighted option (`›`, `❯`, `>`, `▶`,
//!   `→`). That is how Claude Code, Codex and agy draw a selection, and
//!   prose rarely looks like it. A standalone “Esc to dismiss” footer also
//!   identifies a modal that needs input.
//!
//! A program that says it is blocked (`OSC 7501 ; state=blocked`,
//! [`super::emulation`]) needs neither: its word is enough.
//!
//! Once both hold the host writes a marker file, `screen-prompt`, with
//! the time the screen went quiet. The marker stays until the choice
//! disappears. The caller can combine these markers with native approval
//! signals. No screen text is written anywhere.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Program, observed_at, screen::Screen};

/// Default quiet period before inspecting the screen for prompts.
pub const QUIET: Duration = Duration::from_secs(15);
/// How long a quiet screen showing a transient mid-response API error waits
/// before the host records `api-drop` for the caller.
pub const API_DROP_QUIET: Duration = Duration::from_secs(3);
/// How often the host looks.
const EVERY: Duration = Duration::from_millis(500);
/// How many rows up from the last one drawn a menu is looked for in.
const BOTTOM_ROWS: usize = 20;
/// The most rows between two consecutive options.
const OPTION_GAP: usize = 4;
pub const MARKER: &str = "screen-prompt";
pub const API_DROP_MARKER: &str = "api-drop";
/// The glyphs a TUI puts before the highlighted option.
const SELECTED: [char; 5] = ['›', '❯', '>', '▶', '→'];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenPrompt {
    /// When the TUI last wrote, [`observed_at`]'s clock.
    pub since: u64,
}

/// A transient mid-response API disconnect visible on a quiet hosted screen.
/// Only the quiet timestamp and a deterministic hash of the matched banner are
/// recorded; no screen text is written anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiDrop {
    /// When the TUI last wrote, [`observed_at`]'s clock.
    pub since: u64,
    /// Deterministic fingerprint of the normalized error banner.
    pub fingerprint: u64,
}

/// One row as an option: its number, and whether it is marked selected.
fn option(row: &str) -> Option<(u32, bool)> {
    // A dialog drawn in a box starts its rows with the box's side.
    let row = row.trim_start_matches(|c: char| c == '│' || c.is_whitespace());
    let (selected, rest) = match row.chars().next() {
        Some(c) if SELECTED.contains(&c) => (true, row[c.len_utf8()..].trim_start()),
        _ => (false, row),
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return None;
    }
    let after = &rest[digits..];
    let label = after
        .strip_prefix('.')
        .or_else(|| after.strip_prefix(')'))?;
    // `1. Yes`: a separator, then words.
    if !label.starts_with(' ') || label.trim().is_empty() {
        return None;
    }
    Some((rest[..digits].parse().ok()?, selected))
}

/// Whether the bottom of the screen is a choice menu.
pub fn looks_like_choice(rows: &[String]) -> bool {
    // The bottom of what is drawn: a TUI may leave the rows below blank.
    let end = rows
        .iter()
        .rposition(|row| !row.trim().is_empty())
        .map_or(0, |last| last + 1);
    let start = end.saturating_sub(BOTTOM_ROWS);
    let options: Vec<(usize, u32, bool)> = rows[start..end]
        .iter()
        .enumerate()
        .filter_map(|(at, row)| option(row).map(|(n, selected)| (at, n, selected)))
        .collect();
    // A run of options 1, 2, … on nearby rows, with one selected.
    let mut run: Option<(usize, u32, bool)> = None;
    for &(at, n, selected) in &options {
        run = match run {
            Some((last, prev, marked)) if n == prev + 1 && at - last <= OPTION_GAP => {
                if marked || selected {
                    return true;
                }
                Some((at, n, false))
            }
            _ if n == 1 => Some((at, 1, selected)),
            _ => None,
        };
    }
    // Unnumbered confirmation menus (such as Claude Code's "Quick safety
    // check" trust dialog): a footer saying "enter to confirm" and
    // "esc to cancel", with a highlighted choice line above it.
    let window = &rows[start..end];
    let has_confirm_footer = window.iter().any(|row| {
        let lower = row.to_ascii_lowercase();
        lower.contains("enter to confirm") && lower.contains("esc to cancel")
    });
    if has_confirm_footer {
        let has_selected = window.iter().any(|row| {
            let trimmed = row.trim_start_matches(|c: char| c == '│' || c.is_whitespace());
            trimmed
                .chars()
                .next()
                .is_some_and(|c| SELECTED.contains(&c))
                && !trimmed[trimmed.chars().next().map_or(0, char::len_utf8)..]
                    .trim()
                    .is_empty()
        });
        if has_selected {
            return true;
        }
    }
    false
}

/// Whether the bottom of the screen may be a choice menu whose options sit
/// further apart than `OPTION_GAP`: a selected option and an option
/// numbered next to it, however many rows lie between them. A question
/// whose options carry long descriptions draws that way. This is wider
/// than [`looks_like_choice`] and only holds typing back, where a false
/// alarm costs a delay and a miss answers the question.
pub fn may_be_choice(rows: &[String]) -> bool {
    if looks_like_choice(rows) {
        return true;
    }
    let end = rows
        .iter()
        .rposition(|row| !row.trim().is_empty())
        .map_or(0, |last| last + 1);
    let start = end.saturating_sub(BOTTOM_ROWS);
    let options: Vec<(u32, bool)> = rows[start..end]
        .iter()
        .filter_map(|row| option(row))
        .collect();
    options.iter().any(|&(n, selected)| {
        selected
            && options
                .iter()
                .any(|&(m, _)| m == n + 1 || m.checked_add(1) == Some(n))
    })
}

/// A modal can also end with a standalone dismissal hint inside a box,
/// or an authentication/login-expiry banner asking the person to `/login`.
pub fn looks_like_prompt(rows: &[String]) -> bool {
    let footer = rows
        .iter()
        .rev()
        .map(|row| row.trim_matches(|c: char| c.is_whitespace() || "│─╰╯└┘".contains(c)))
        .find(|row| !row.is_empty());
    footer.is_some_and(|text| {
        text.eq_ignore_ascii_case("esc to dismiss")
            || text.eq_ignore_ascii_case("press esc to dismiss")
    }) || looks_like_choice(rows)
        || looks_like_auth_prompt(rows)
}

/// Whether the bottom of a quiet hosted screen shows a login/auth-expiry
/// prompt (e.g. Claude Code's `Login reached its time limit · Please run /login`).
pub fn looks_like_auth_prompt(rows: &[String]) -> bool {
    let end = rows
        .iter()
        .rposition(|row| !row.trim().is_empty())
        .map_or(0, |last| last + 1);
    let start = end.saturating_sub(BOTTOM_ROWS);
    rows[start..end].iter().any(|row| {
        let lower = row.to_ascii_lowercase();
        lower.contains("please run /login")
            || lower.contains("login reached its time limit")
            || lower.contains("oauth token has expired")
            || lower.contains("run /login to authenticate")
    })
}

/// Whether `text` describes a transient API disconnect / server drop that is
/// safe to auto-continue, rather than an auth, billing, quota, or invalid
/// request error that requires human intervention.
pub fn is_transient_api_drop_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const NON_TRANSIENT: &[&str] = &[
        "401",
        "403",
        "400",
        "402",
        "authentication",
        "/login",
        "oauth",
        "rate limit",
        "rate_limit",
        "usage limit",
        "5-hour limit",
        "hit your",
        "credit balance",
        "billing",
        "prompt is too long",
        "context window",
        "invalid_request",
        "invalid api key",
        "permission_error",
    ];
    if NON_TRANSIENT.iter().any(|needle| lower.contains(needle)) {
        return false;
    }
    const TRANSIENT: &[&str] = &[
        "connection lost mid-response",
        "the response above may be incomplete",
        "response stopped arriving",
        "connection dropped",
        "econnreset",
        "socket hang up",
        "premature close",
        "connection error",
        "network error",
        "fetch failed",
        "request timed out",
        "stream idle timeout",
        "etimedout",
        "api error: terminated",
        "stream terminated",
        "overloaded",
        "api error: 500",
        "api error: 502",
        "api error: 503",
        "api error: 504",
        "api error: 529",
        "internal server error",
        "bad gateway",
        "service unavailable",
    ];
    TRANSIENT.iter().any(|needle| lower.contains(needle))
}

fn strip_banner_prefix(row: &str) -> &str {
    row.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '│' | '⎿' | '⏺' | '●' | '✖' | '✗' | '✕' | '⚠' | '·' | '•')
    })
    .trim_end()
}

fn is_horizontal_rule(row: &str) -> bool {
    let trimmed = row.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            matches!(
                c,
                '─' | '━'
                    | '═'
                    | '-'
                    | '_'
                    | '╭'
                    | '╮'
                    | '╰'
                    | '╯'
                    | '┌'
                    | '┐'
                    | '└'
                    | '┘'
            )
        })
}

fn is_prompt_bar_row(row: &str) -> bool {
    let trimmed = row.trim_start_matches(|c: char| c == '│' || c.is_whitespace());
    matches!(trimmed.chars().next(), Some('❯' | '>'))
}

fn is_assistant_turn_row(row: &str) -> bool {
    let trimmed = row.trim_start();
    matches!(trimmed.chars().next(), Some('⏺' | '●'))
}

fn fnv1a_64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Whether the bottom of the screen shows a transient Claude Code mid-response
/// API disconnect banner sitting directly above the idle input prompt (with no
/// active choice menu or auth prompt). Returns a deterministic fingerprint of
/// the normalized banner text when matched.
pub fn looks_like_api_drop(rows: &[String]) -> Option<u64> {
    if looks_like_prompt(rows) || may_be_choice(rows) {
        return None;
    }
    let end = rows
        .iter()
        .rposition(|row| !row.trim().is_empty())
        .map_or(0, |last| last + 1);
    let start = end.saturating_sub(BOTTOM_ROWS);
    let window = &rows[start..end];
    // Find the bottom-most row whose banner-stripped text starts with `API Error:`.
    let api_idx = window.iter().rposition(|row| {
        strip_banner_prefix(row)
            .to_ascii_lowercase()
            .starts_with("api error:")
    })?;
    // Gather the banner line plus up to 2 immediately following wrapped lines
    // (stopping at blank lines, rules, prompts, or a new assistant marker).
    let mut joined = strip_banner_prefix(&window[api_idx]).to_owned();
    let mut banner_end = api_idx + 1;
    while banner_end < window.len() && banner_end <= api_idx + 2 {
        let next = &window[banner_end];
        let trimmed = next.trim();
        if trimmed.is_empty()
            || is_horizontal_rule(next)
            || is_prompt_bar_row(next)
            || is_assistant_turn_row(next)
        {
            break;
        }
        joined.push(' ');
        joined.push_str(strip_banner_prefix(next));
        banner_end += 1;
    }
    if !is_transient_api_drop_text(&joined) {
        return None;
    }
    // Verify the error sits at the tail of the conversation (directly above the
    // input prompt / status chrome), not scrolled prose above a finished reply.
    let mut content_before_chrome = 0usize;
    let mut entered_chrome = false;
    for row in &window[banner_end..] {
        let trimmed = row.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_assistant_turn_row(row) {
            return None;
        }
        if is_horizontal_rule(row) || is_prompt_bar_row(row) {
            entered_chrome = true;
            continue;
        }
        if !entered_chrome {
            content_before_chrome += 1;
            if content_before_chrome > 2 {
                return None;
            }
        }
    }
    let normalized: String = joined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    Some(fnv1a_64(&normalized))
}

/// The options of the choice menu at the bottom of the screen, numbered in
/// order from 1, with the label of each, if [`looks_like_choice`] sees one.
fn bottom_menu(rows: &[String]) -> Option<Vec<(u32, String)>> {
    let end = rows
        .iter()
        .rposition(|row| !row.trim().is_empty())
        .map_or(0, |last| last + 1);
    let start = end.saturating_sub(BOTTOM_ROWS);
    let mut runs: Vec<Vec<(u32, String)>> = Vec::new();
    let mut last_at = 0;
    for (at, row) in rows[start..end].iter().enumerate() {
        let row = row.trim_matches(|c: char| c == '│' || c.is_whitespace());
        let Some((n, _)) = option(row) else { continue };
        let label = row
            .trim_start_matches(|c: char| SELECTED.contains(&c) || c.is_whitespace())
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches(['.', ')'])
            .trim()
            .to_owned();
        match runs.last_mut() {
            Some(run)
                if run.last().is_some_and(|(prev, _)| n == prev + 1)
                    && at - last_at <= OPTION_GAP =>
            {
                run.push((n, label));
            }
            _ if n == 1 => runs.push(vec![(1, label)]),
            _ => {}
        }
        last_at = at;
    }
    looks_like_choice(rows).then(|| runs.pop()).flatten()
}

/// How a person answers a Claude Code permission dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChoice {
    /// `1. Yes`.
    Once,
    /// `Yes, and don't ask again …` or `Yes, allow all edits …`.
    Always,
    /// `No, and tell Claude what to do differently`.
    Deny,
}

/// Why a choice cannot be made on this screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoChoice {
    /// The requested dialog is absent or ambiguous at the bottom of the screen.
    NotShown,
    /// The dialog offers no such option (not every prompt has "always").
    NoOption,
}

/// The key that picks `choice` in the Claude Code permission dialog at the
/// bottom of the screen: the option's number, which Claude Code takes as
/// choosing it. The dialog is told by its options: `1. Yes` first, an
/// option starting `No` among them, and nothing that is neither.
pub fn permission_key(rows: &[String], choice: PermissionChoice) -> Result<char, NoChoice> {
    let menu = bottom_menu(rows).ok_or(NoChoice::NotShown)?;
    let yes = |label: &str| label == "Yes";
    let always = |label: &str| label.starts_with("Yes, ");
    let no = |label: &str| label == "No" || label.starts_with("No,") || label.starts_with("No ");
    let shaped = menu.first().is_some_and(|(_, label)| yes(label))
        && menu.iter().any(|(_, label)| no(label))
        && menu
            .iter()
            .all(|(_, label)| yes(label) || always(label) || no(label));
    if !shaped || menu.len() > 9 {
        return Err(NoChoice::NotShown);
    }
    let wanted: &dyn Fn(&str) -> bool = match choice {
        PermissionChoice::Once => &yes,
        PermissionChoice::Always => &always,
        PermissionChoice::Deny => &no,
    };
    let (n, _) = menu
        .iter()
        .find(|(_, label)| wanted(label))
        .ok_or(NoChoice::NoOption)?;
    char::from_digit(*n, 10).ok_or(NoChoice::NotShown)
}

/// Encode a person's explicit answer to Claude Code's folder trust dialog.
/// Pass true for trust and false for exit. A numbered choice takes a digit
/// alone. Otherwise move from the visible highlight and press Enter.
/// Inspect the current screen immediately before writing the returned bytes.
/// Screen text alone cannot establish which program drew the dialog.
pub fn trust_keys(rows: &[String], trust: bool) -> Result<Vec<u8>, NoChoice> {
    fn choice(row: &str) -> (&str, bool) {
        match row.strip_prefix(SELECTED) {
            Some(rest) => (rest.trim_start(), true),
            None => (row, false),
        }
    }

    // A worktree notice can push the workspace header above BOTTOM_ROWS.
    // Walk back only to the nearest workspace header in the same panel.
    fn workspace<'a>(above: impl Iterator<Item = &'a str>) -> bool {
        let mut question = false;
        for row in above {
            if row.starts_with("Accessing workspace:") {
                return question;
            }
            if is_horizontal_rule(row)
                || row.starts_with(SELECTED)
                || option(row).is_some()
                || row.starts_with("Yes,")
                || row.starts_with("No,")
            {
                return false;
            }
            question |= row
                .starts_with("Quick safety check: Is this a project you created or one you trust?");
        }
        false
    }

    // Match the suffix so an old choice above newer output cannot be used.
    let mut bottom = rows
        .iter()
        .rev()
        .skip_while(|row| row.trim().is_empty())
        .take(30)
        .map(|row| row.trim_matches(|c: char| c == '│' || c.is_whitespace()))
        .filter(|row| !row.is_empty())
        .peekable();
    let frame = |row: &&str| row.starts_with(['╰', '└']) && is_horizontal_rule(row);
    bottom.next_if(frame);
    if bottom
        .next_if(|row| row.eq_ignore_ascii_case("enter to confirm · esc to cancel"))
        .is_some()
    {
        bottom.next_if(frame);
    }
    let (second, lower) = choice(bottom.next().ok_or(NoChoice::NotShown)?);
    let (first, upper) = choice(bottom.next().ok_or(NoChoice::NotShown)?);
    if upper == lower {
        return Err(NoChoice::NotShown);
    }
    match (first, second) {
        ("1. Yes, proceed", "2. No, exit")
            if bottom.next() == Some("Do you trust the files in this folder?") =>
        {
            Ok(vec![if trust { b'1' } else { b'2' }])
        }
        (
            "No, exit",
            "Yes, I trust this folder" | "Yes, I trust this folder and its repository",
        ) if workspace(&mut bottom) => {
            let mut keys = Vec::new();
            if trust != lower {
                keys.extend_from_slice(if trust { b"\x1b[B" } else { b"\x1b[A" });
            }
            keys.push(b'\r');
            Ok(keys)
        }
        _ => Err(NoChoice::NotShown),
    }
}

// Both wire formats contain only decimal u64 fields. Keep the JSON codec
// out of terminal-only builds and check the format with serde in tests.
fn write_marker(path: &Path, value: Option<String>) -> std::io::Result<()> {
    match value {
        Some(data) => {
            use std::{
                fs,
                io::Write,
                sync::atomic::{AtomicUsize, Ordering},
            };
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(std::io::ErrorKind::InvalidInput)?;
            let staged = path.with_file_name(format!(
                ".{name}.tmp.{}.{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = fs::OpenOptions::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.write(true).create_new(true).open(&staged)?;
            let written = file.write_all(data.as_bytes());
            drop(file);
            written
                .and_then(|()| fs::rename(&staged, path))
                .inspect_err(|_| {
                    let _ = fs::remove_file(&staged);
                })
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// Record a choice or a transient API disconnect once the screen is quiet, and
/// keep each marker while it remains visible. A repaint alone does not settle
/// a prompt. Supply an absolute path to a private, caller-owned directory.
pub async fn watch(dir: &Path, screen: &Screen, quiet: Duration) -> anyhow::Result<()> {
    anyhow::ensure!(dir.is_absolute(), "marker directory must be absolute");
    let marker = dir.join(MARKER);
    let api_drop_marker = dir.join(API_DROP_MARKER);
    let quiet = u64::try_from(quiet.as_nanos()).unwrap_or(u64::MAX);
    let api_drop_quiet = u64::try_from(API_DROP_QUIET.as_nanos()).unwrap_or(u64::MAX);
    let mut shown: Option<ScreenPrompt> = None;
    let mut api_drop_shown: Option<ApiDrop> = None;
    // The last screen read, and what it looked like: an idle TUI's screen
    // is read once, not twice a second for as long as it stays idle.
    let mut looked: Option<(u64, bool, Option<u64>)> = None;
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let since = screen.last_output();
        let elapsed = observed_at().saturating_sub(since);
        let program = screen.program();
        let blocked = program.filter(|report| report.state == Program::Blocked);
        let working = program.is_some_and(|report| report.state == Program::Working);

        let inspect = |looked: &mut Option<(u64, bool, Option<u64>)>| -> (bool, Option<u64>) {
            // Before the rows: a change in between is seen at the next tick.
            let revision = screen.revision();
            match *looked {
                Some((at, prompt, drop)) if at == revision => (prompt, drop),
                _ => {
                    let rows = screen.rows();
                    let prompt = looks_like_prompt(&rows);
                    let drop = if prompt {
                        None
                    } else {
                        looks_like_api_drop(&rows)
                    };
                    *looked = Some((revision, prompt, drop));
                    (prompt, drop)
                }
            }
        };

        let now = if let Some(report) = blocked {
            shown.or(Some(ScreenPrompt { since: report.at }))
        } else if (shown.is_some() || elapsed >= quiet) && inspect(&mut looked).0 {
            shown.or(Some(ScreenPrompt { since }))
        } else {
            None
        };
        if now != shown {
            match write_marker(&marker, now.map(|m| format!(r#"{{"since":{}}}"#, m.since))) {
                Ok(()) => shown = now,
                Err(error) => tracing::warn!(%error, "recording a prompt on the hosted screen"),
            }
        }

        let drop_now = if now.is_some() || blocked.is_some() || working {
            None
        } else if api_drop_shown.is_some() || elapsed >= api_drop_quiet {
            inspect(&mut looked)
                .1
                .map(|fingerprint| match api_drop_shown {
                    Some(prev) if prev.fingerprint == fingerprint => prev,
                    _ => ApiDrop { since, fingerprint },
                })
        } else {
            None
        };
        if drop_now != api_drop_shown {
            match write_marker(
                &api_drop_marker,
                drop_now
                    .map(|m| format!(r#"{{"since":{},"fingerprint":{}}}"#, m.since, m.fingerprint)),
            ) {
                Ok(()) => api_drop_shown = drop_now,
                Err(error) => {
                    tracing::warn!(%error, "recording an API disconnect on the hosted screen")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn marker_does_not_follow_old_staging_symlink() -> std::io::Result<()> {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("unrelated");
        fs::write(&target, "original")?;
        symlink(&target, dir.path().join("screen-prompt.tmp"))?;
        let marker = dir.path().join(MARKER);
        write_marker(&marker, Some("updated".into()))?;
        assert_eq!(fs::read_to_string(target)?, "original");
        assert_eq!(fs::read_to_string(&marker)?, "updated");
        assert_eq!(fs::metadata(marker)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn failed_marker_rename_cleans_up_staging_file() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let marker = dir.path().join(MARKER);
        std::fs::create_dir(&marker)?;
        assert!(write_marker(&marker, Some("data".into())).is_err());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    fn screen(rows: &[&str]) -> Vec<String> {
        let mut screen = vec![String::new(); 24 - rows.len().min(24)];
        screen.extend(rows.iter().map(|r| (*r).to_owned()));
        screen
    }

    #[test]
    fn a_question_with_long_descriptions_may_be_a_choice() {
        // Options spread out by descriptions an agent wrote: too far apart
        // for a menu, near enough to hold a typed Enter back.
        let rows = screen(&[
            "Which approach should I take?",
            "❯ 1. Rewrite the parser",
            "     Replace the hand-written parser with a generated one,",
            "     which touches every caller of the tokenizer and needs",
            "     a migration of the stored fixtures, plus a review of",
            "     the error messages users see today.",
            "  2. Patch the bug",
            "Enter to select · Esc to cancel",
        ]);
        assert!(!looks_like_choice(&rows));
        assert!(may_be_choice(&rows));
        // A person's earlier message that starts with a number is not one.
        assert!(!may_be_choice(&screen(&[
            "> 1. fix the build first",
            "",
            "Done. The build passes now.",
            "",
            "❯ ",
        ])));
    }

    #[test]
    fn a_dismissible_overlay_waits_for_input() {
        let rows = screen(&[
            "│ New features │",
            "│ Esc to dismiss │",
            "╰────────────────╯",
        ]);
        assert!(looks_like_prompt(&rows));
        assert_eq!(
            permission_key(&rows, PermissionChoice::Once),
            Err(NoChoice::NotShown)
        );
        assert!(!looks_like_prompt(&screen(&[
            "Esc to dismiss",
            "› Type your prompt"
        ])));
    }

    #[test]
    fn the_menus_runtimes_draw_are_choices() {
        // Codex, at startup after `setup install` changed its hooks.
        assert!(looks_like_choice(&screen(&[
            "  Hooks need review",
            "  3 hooks are new or changed.",
            "",
            "› 1. Review hooks",
            "  2. Trust all and continue",
            "  3. Continue without them",
            "",
            "  Press enter to confirm or esc to go back",
        ])));
        // Claude Code (older numbered trust dialog).
        assert!(looks_like_choice(&screen(&[
            " Do you trust the files in this folder?",
            " ❯ 1. Yes, proceed",
            "   2. No, exit",
            "",
            " Enter to confirm · Esc to cancel",
        ])));
        // Claude Code (newer unnumbered "Quick safety check" trust dialog).
        assert!(looks_like_choice(&screen(&[
            " Quick safety check: Is this a project you created or one you trust?",
            "",
            " ❯ No, exit",
            "   Yes, I trust this folder",
            "",
            " enter to confirm · esc to cancel",
        ])));
        // The selection need not be on the first option.
        assert!(looks_like_choice(&screen(
            &["   1) Keep", " > 2) Replace",]
        )));
        // Drawn at the top of a screen otherwise blank.
        let mut top = vec!["› 1. Yes".to_owned(), "  2. No".to_owned()];
        top.extend(std::iter::repeat_n(String::new(), 40));
        assert!(looks_like_choice(&top));
    }

    #[test]
    fn prose_and_idle_prompts_are_not() {
        // An answer with a numbered list, then the idle input.
        assert!(!looks_like_choice(&screen(&[
            "Here is the plan:",
            "1. Read the code",
            "2. Fix the bug",
            "3. Add a test",
            "",
            "────────────────",
            "> ",
            "────────────────",
        ])));
        // A selection glyph but only one option, or out of order.
        assert!(!looks_like_choice(&screen(&["› 1. Only"])));
        assert!(!looks_like_choice(&screen(&["› 2. Two", "  1. One"])));
        // Options too far apart to be one menu.
        assert!(!looks_like_choice(&screen(&[
            "› 1. One",
            "",
            "",
            "",
            "",
            "",
            "  2. Two",
        ])));
        // A version number is not an option.
        assert!(!looks_like_choice(&screen(&["› 1.2.3", "  2.0.0"])));
        // A menu scrolled far above the bottom is not waiting.
        let mut old = vec!["› 1. Yes".to_owned(), "  2. No".to_owned()];
        old.extend(std::iter::repeat_n("output".to_owned(), BOTTOM_ROWS));
        assert!(!looks_like_choice(&old));
    }

    /// Claude Code 2.x, a Bash permission dialog.
    const BASH_DIALOG: &[&str] = &[
        " Bash command",
        "",
        "   cargo test",
        "   Run the tests",
        "",
        " Do you want to proceed?",
        " ❯ 1. Yes",
        "   2. Yes, and don't ask again for cargo test commands in /work",
        "   3. No, and tell Claude what to do differently (esc)",
    ];

    #[test]
    fn claude_permission_dialogs_are_answered_by_their_option_number() {
        let rows = screen(BASH_DIALOG);
        assert_eq!(permission_key(&rows, PermissionChoice::Once), Ok('1'));
        assert_eq!(permission_key(&rows, PermissionChoice::Always), Ok('2'));
        assert_eq!(permission_key(&rows, PermissionChoice::Deny), Ok('3'));
        // An edit dialog drawn in a box; the selection moved.
        let boxed = screen(&[
            "│ Do you want to make this edit to main.rs?                  │",
            "│   1. Yes                                                   │",
            "│ ❯ 2. Yes, allow all edits during this session (shift+tab) │",
            "│   3. No, and tell Claude what to do differently (esc)      │",
        ]);
        assert_eq!(permission_key(&boxed, PermissionChoice::Always), Ok('2'));
        assert_eq!(permission_key(&boxed, PermissionChoice::Deny), Ok('3'));
        // Without an "always" option, only that choice is refused.
        let two = screen(&[" Do you want to proceed?", " ❯ 1. Yes", "   2. No"]);
        assert_eq!(permission_key(&two, PermissionChoice::Deny), Ok('2'));
        assert_eq!(
            permission_key(&two, PermissionChoice::Always),
            Err(NoChoice::NoOption)
        );
    }

    #[test]
    fn trust_answers_follow_the_highlight_and_dialog_style() {
        for (question, first, second, numbered) in [
            (
                "Do you trust the files in this folder?",
                "1. Yes, proceed",
                "2. No, exit",
                true,
            ),
            (
                "Quick safety check: Is this a project you created or one you trust?",
                "No, exit",
                "Yes, I trust this folder",
                false,
            ),
        ] {
            for lower in [false, true] {
                let top = format!("{} {first}", if lower { " " } else { "❯" });
                let bottom = format!("{} {second}", if lower { "›" } else { " " });
                let header = if numbered { "" } else { "Accessing workspace:" };
                let plain = screen(&[header, question, "", &top, &bottom]);
                let boxed = screen(&[
                    "╭────────────╮",
                    &format!("│ {header} │"),
                    &format!("│ {question} │"),
                    "│            │",
                    &format!("│ {top} │"),
                    &format!("│ {bottom} │"),
                    "╰────────────╯",
                    " Enter to confirm · Esc to cancel",
                    "",
                ]);
                for mut rows in [plain, boxed] {
                    let (yes, no): (&[u8], &[u8]) = match (numbered, lower) {
                        (true, _) => (b"1", b"2"),
                        (false, true) => (b"\r", b"\x1b[A\r"),
                        (false, false) => (b"\x1b[B\r", b"\r"),
                    };
                    assert_eq!(trust_keys(&rows, true), Ok(yes.to_vec()));
                    assert_eq!(trust_keys(&rows, false), Ok(no.to_vec()));
                    assert_eq!(
                        permission_key(&rows, PermissionChoice::Once),
                        Err(NoChoice::NotShown)
                    );
                    rows.push("❯ ".into());
                    assert_eq!(trust_keys(&rows, true), Err(NoChoice::NotShown));
                    rows.extend(std::iter::repeat_n("output".into(), BOTTOM_ROWS));
                    assert_eq!(trust_keys(&rows, false), Err(NoChoice::NotShown));
                }
            }
        }
    }

    // Synthetic rows from the 100-column Claude Code 2.1.352 layouts.
    const PLAIN_TRUST: &str = " Accessing workspace:

 /w/proj

 Quick safety check: Is this a project you created or one you trust? (Like your own code, a
 well-known open source project, or work from your team). If not, take a moment to review what's in
 this folder first.

 Claude Code'll be able to read, edit, and execute files here.

 Files here can run code and change settings without asking.
 Security guide: https://code.claude.com/docs/en/security

 ❯ No, exit
   Yes, I trust this folder

 enter to confirm · esc to cancel";

    const WORKTREE_TRUST: &str = " Accessing workspace:

 /w/wt

 Quick safety check: Is this a project you created or one you trust? (Like your own code, a
 well-known open source project, or work from your team). If not, take a moment to review what's in
 this folder first.

 Claude Code'll be able to read, edit, and execute files here.

 Files here can run code and change settings without asking.
 Security guide: https://code.claude.com/docs/en/security

 This folder is part of the repository at:
 /w/proj
 Saying yes trusts that whole repository, including anything added there later, and its settings
 can run commands.

 ❯ No, exit
   Yes, I trust this folder and its repository

 enter to confirm · esc to cancel";

    #[test]
    fn trust_wrapped_workspace_dialogs_with_absolute_column_moves() {
        let narrow = " Accessing workspace:

 /w/wt

 Quick safety check: Is this a project you created or one you trust? (Like your
 own code, a well-known open source project, or work from your team). If not,
 take a moment to review what's in this folder first.

 Claude Code'll be able to read, edit, and execute files here.

 Files here can run code and change settings without asking.
 Security guide: https://code.claude.com/docs/en/security

 This folder is part of the repository at:
 /w/proj
 Saying yes trusts that whole repository, including anything added there later,
 and its settings can run commands.

 ❯ No, exit
   Yes, I trust this folder and its repository

 enter to confirm · esc to cancel";
        for (cols, text) in [(100, PLAIN_TRUST), (100, WORKTREE_TRUST), (80, narrow)] {
            for lower in [false, true] {
                let selected = if lower {
                    text.replace(" ❯ No,", "   No,")
                        .replace("   Yes,", " ❯ Yes,")
                } else {
                    text.to_owned()
                };
                let term = Screen::new(30, cols);
                for line in selected.lines() {
                    assert!(line.chars().count() <= usize::from(cols), "{line}");
                    let mut col = 1;
                    for word in line.split(' ') {
                        if !word.is_empty() {
                            term.output(format!("\x1b[{col}G{word}").as_bytes());
                        }
                        col += word.chars().count() + 1;
                    }
                    term.output(b"\r\n");
                }
                let rows = term.rows();
                assert_eq!(trust_keys(&rows, lower), Ok(vec![b'\r']));
                let arrow = if lower { b'A' } else { b'B' };
                assert_eq!(trust_keys(&rows, !lower), Ok(vec![27, b'[', arrow, b'\r']));
                assert_eq!(
                    permission_key(&rows, PermissionChoice::Once),
                    Err(NoChoice::NotShown)
                );
            }
        }
    }

    #[test]
    fn trust_requires_the_exact_question_options_and_one_selection() {
        let q = "Quick safety check: Is this a project you created or one you trust?";
        let yes = "Yes, I trust this folder";
        let header = "Accessing workspace:";
        let mut distant = vec![header.to_owned()];
        distant.extend(std::iter::repeat_n(String::new(), 27));
        distant.extend([q.to_owned(), "❯ No, exit".into(), yes.into()]);
        for rows in [
            distant,
            screen(BASH_DIALOG),
            screen(&[
                "Do you want to proceed?",
                "❯ 1. Yes, proceed",
                "2. No, exit",
            ]),
            screen(&[
                "Example: Do you trust the files in this folder?",
                "❯ 1. Yes, proceed",
                "2. No, exit",
            ]),
            screen(&[
                "Do you trust the files in this folder?",
                "❯ 1. Yes",
                "2. No, exit",
            ]),
            screen(&[q, "❯ No, exit", yes]),
            screen(&[header, "❯ No, exit", yes]),
            screen(&[header, q, "────────", "❯ No, exit", yes]),
            screen(&[header, q, header, "❯ No, exit", yes]),
            screen(&[
                header,
                q,
                "Yes, trust every listed worktree",
                "❯ No, exit",
                yes,
            ]),
            screen(&[header, q, "❯ No, exit", "Yes, trust this repository"]),
            screen(&[header, q, "❯ No, exit", "Yes, trust every listed worktree"]),
            screen(&[header, q, "No, exit", yes]),
            screen(&[header, q, "❯ No, exit", "❯ Yes, I trust this folder"]),
            screen(&[header, q, "❯ No, exit", "Yes, I trust this folder forever"]),
            screen(&[header, q, "❯ No, exit", yes, "Another choice"]),
            screen(&[
                header,
                q,
                "❯ No, exit",
                yes,
                "enter to confirm · esc to cancel",
                "New output",
            ]),
        ] {
            for trust in [true, false] {
                assert_eq!(trust_keys(&rows, trust), Err(NoChoice::NotShown));
            }
        }
    }

    #[test]
    fn other_menus_are_not_permission_dialogs() {
        // The trust question at startup has a Yes, but its options are not
        // a permission dialog's.
        let trust = screen(&[
            " Do you trust the files in this folder?",
            " ❯ 1. Yes, proceed",
            "   2. No, exit",
        ]);
        assert_eq!(
            permission_key(&trust, PermissionChoice::Once),
            Err(NoChoice::NotShown)
        );
        let hooks = screen(&[
            "› 1. Review hooks",
            "  2. Trust all and continue",
            "  3. Continue without them",
        ]);
        assert_eq!(
            permission_key(&hooks, PermissionChoice::Deny),
            Err(NoChoice::NotShown)
        );
        assert_eq!(trust_keys(&hooks, true), Err(NoChoice::NotShown));
        // An idle prompt, and a dialog scrolled away.
        assert_eq!(
            permission_key(&screen(&["> "]), PermissionChoice::Once),
            Err(NoChoice::NotShown)
        );
        let mut old = screen(BASH_DIALOG);
        old.extend(std::iter::repeat_n("output".to_owned(), BOTTOM_ROWS));
        assert_eq!(
            permission_key(&old, PermissionChoice::Once),
            Err(NoChoice::NotShown)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_program_that_says_it_is_blocked_needs_no_quiet_or_menu() {
        let dir = tempfile::tempdir().unwrap();
        let screen = Screen::new(24, 80);
        screen.output(b"Allow this edit?");
        let marker = dir.path().join(MARKER);
        let watching = watch(dir.path(), &screen, QUIET);
        tokio::pin!(watching);
        screen.report_program(Some(Program::Blocked));
        let at = screen.program().unwrap().at;
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let prompt: ScreenPrompt =
            serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        assert_eq!(prompt.since, at);
        // Back at work: the wait is over, though nothing was redrawn.
        screen.report_program(Some(Program::Working));
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        assert!(!marker.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn the_marker_is_kept_while_a_quiet_screen_shows_a_choice() {
        // Paused time drives the ticks; the quiet is measured on the
        // monotonic clock, so it is faked by an old last output.
        let dir = tempfile::tempdir().unwrap();
        let screen = Screen::new(24, 80);
        screen.output(b"\x1b[20;1H\xe2\x80\xba 1. Yes\r\n  2. No");
        let marker = dir.path().join(MARKER);
        let watching = watch(dir.path(), &screen, QUIET);
        tokio::pin!(watching);
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(3)) => {}
        }
        // Just written: not quiet yet.
        assert!(!marker.exists());
        screen.set_last_output(observed_at().saturating_sub(QUIET.as_nanos() as u64 + 1));
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        let prompt: ScreenPrompt =
            serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        assert_eq!(prompt.since, screen.last_output());
        // A repaint with the same choices keeps the original notice.
        screen.output(b"\x1b[20;1H  1. Yes\r\n\xe2\x80\xba 2. No");
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        let redrawn: ScreenPrompt =
            serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        assert_eq!(redrawn, prompt);
        // The choices disappear: the wait is over.
        screen.output(b"\x1b[2J");
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        assert!(!marker.exists());
    }

    #[test]
    fn login_timeout_banner_is_detected_as_a_prompt() {
        let rows = vec![
            "Working on request #1031".to_owned(),
            "∷ Login reached its time limit · Please run /login".to_owned(),
            "".to_owned(),
        ];
        assert!(looks_like_auth_prompt(&rows));
        assert!(looks_like_prompt(&rows));

        let expired = vec!["Error: OAuth token has expired".to_owned()];
        assert!(looks_like_prompt(&expired));

        let normal = vec!["Updated the login handler in auth.rs".to_owned()];
        assert!(!looks_like_auth_prompt(&normal));
        assert!(!looks_like_prompt(&normal));
    }

    #[test]
    fn transient_claude_api_drops_are_detected_and_prose_is_ignored() {
        // Exact Claude Code mid-response disconnect above idle prompt chrome.
        let mid_response = screen(&[
            "⏺ I will update the handler now and verify all call sites.",
            "  ⎿  API Error: Connection lost mid-response. The response above may be incomplete.",
            "",
            "────────────────────────────────────────────────────────",
            "❯ ",
            "────────────────────────────────────────────────────────",
            "  ⏵⏵ accept edits on (shift+tab to cycle)",
        ]);
        assert!(looks_like_api_drop(&mid_response).is_some());

        // Wrapped across two lines in a narrower terminal.
        let wrapped = screen(&[
            "  ⎿ API Error: Connection lost mid-response.",
            "     The response above may be incomplete.",
            "",
            "❯ ",
        ]);
        assert!(looks_like_api_drop(&wrapped).is_some());

        // Other real transient Claude server errors.
        let econnreset = screen(&[
            "  ⎿  API Error: Connection dropped (ECONNRESET). A VPN, firewall, or security software can cause this.",
            "❯ ",
        ]);
        assert!(looks_like_api_drop(&econnreset).is_some());

        let stopped = screen(&[
            "  ⎿  API Error: The response stopped arriving. The response above may be incomplete.",
            "❯ ",
        ]);
        assert!(looks_like_api_drop(&stopped).is_some());

        // Non-transient auth / rate-limit / billing errors must NOT match.
        let rate_limit = screen(&[
            "  ⎿  API Error: 429 rate_limit_error: You've hit your 5-hour limit",
            "❯ ",
        ]);
        assert_eq!(looks_like_api_drop(&rate_limit), None);

        let auth = screen(&[
            "  ⎿  API Error: 401 authentication_error · Please run /login",
            "❯ ",
        ]);
        assert_eq!(looks_like_api_drop(&auth), None);

        let billing = screen(&["  ⎿  API Error: 400 credit balance is too low", "❯ "]);
        assert_eq!(looks_like_api_drop(&billing), None);

        // Prose or code discussing the error string must NOT match.
        let prose = screen(&[
            "⏺ We handle `API Error: Connection lost mid-response.` in prompt.rs.",
            "  All unit tests pass.",
            "❯ ",
        ]);
        assert_eq!(looks_like_api_drop(&prose), None);

        // An earlier API error followed by a newer assistant reply must NOT match.
        let recovered = screen(&[
            "  ⎿  API Error: Connection lost mid-response. The response above may be incomplete.",
            "⏺ Continuing from where I left off: everything is now committed.",
            "❯ ",
        ]);
        assert_eq!(looks_like_api_drop(&recovered), None);

        // If a choice menu is shown below the error, prompt detection wins.
        let with_menu = screen(&[
            "  ⎿  API Error: Connection lost mid-response. The response above may be incomplete.",
            " ❯ 1. Yes",
            "   2. No",
        ]);
        assert_eq!(looks_like_api_drop(&with_menu), None);
    }

    #[tokio::test(start_paused = true)]
    async fn api_drop_marker_is_recorded_when_quiet_and_cleared_when_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let screen = Screen::new(24, 80);
        screen.output(
            b"\x1b[18;1H  \xe2\x8e\xbf  API Error: Connection lost mid-response. The response above may be incomplete.\r\n\xe2\x9d\xaf ",
        );
        let marker = dir.path().join(API_DROP_MARKER);
        let watching = watch(dir.path(), &screen, QUIET);
        tokio::pin!(watching);

        // Not quiet yet.
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        assert!(!marker.exists());

        // Past API_DROP_QUIET: marker is written.
        screen.set_last_output(observed_at().saturating_sub(API_DROP_QUIET.as_nanos() as u64 + 1));
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let drop: ApiDrop = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
        assert_eq!(drop.since, screen.last_output());

        // Screen clears / resumes: marker is removed.
        screen.output(b"\x1b[2J\x1b[1;1HWorking...");
        tokio::select! {
            _ = &mut watching => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        assert!(!marker.exists());
    }
}
