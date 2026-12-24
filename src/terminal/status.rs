//! Records of the program status protocol, revision 0.4 (`OSC 7501`).
//! The rules and the choices made here are in the [emulation docs](super::emulation).
use super::{Program, emulation::ProgramStatus};

/// Longest sequence read, from `OSC` through its terminator.
pub(super) const SEQUENCE_MAX: usize = 4096;
const RECORDS: usize = 256;

/// Every state and kind [`Status::report`] accepts.
pub(super) const SUPPORT: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

struct Record {
    /// Empty for the root record.
    id: String,
    status: ProgramStatus,
}

#[derive(Default)]
pub(super) struct Status {
    /// Least recently updated first.
    records: Vec<Record>,
    /// What `OSC 9;4` or `OSC 133` last implied, newer than any record.
    hint: Option<ProgramStatus>,
    /// A valid report arrived since the last full reset.
    reported: bool,
    /// A valid report arrived since the last shell prompt.
    in_command: bool,
}

struct Report {
    id: Option<String>,
    /// `None` clears.
    status: Option<ProgramStatus>,
}

impl Status {
    /// Apply the body of a report. An invalid one changes nothing.
    pub fn report(&mut self, body: &[u8]) -> bool {
        let Some(report) = Report::parse(body) else {
            return false;
        };
        self.reported = true;
        self.in_command = true;
        self.hint = None;
        let id = report.id.as_deref().unwrap_or_default();
        match report.status {
            Some(status) => {
                self.records.retain(|r| r.id != id);
                if self.records.len() == RECORDS {
                    self.records.remove(0);
                }
                self.records.push(Record {
                    id: id.into(),
                    status,
                });
            }
            None => self.records.retain(|r| {
                !id.is_empty()
                    && r.id
                        .strip_prefix(id)
                        .is_none_or(|rest| !rest.is_empty() && !rest.starts_with('/'))
            }),
        }
        true
    }

    /// `OSC 9;4`: a mapped hint would hide a report, so it stays ignored
    /// until the next full reset.
    pub fn progress(&mut self, hint: Option<ProgramStatus>) -> bool {
        !self.reported && {
            self.hint = hint;
            true
        }
    }

    /// `OSC 133;C` and `D` describe the whole command. A program that
    /// reports from within it knows better.
    pub fn command(&mut self, hint: ProgramStatus) -> bool {
        !self.in_command && {
            self.hint = Some(hint);
            true
        }
    }

    /// `OSC 133;A`: whatever ran has ended.
    pub fn prompt(&mut self) {
        self.exited();
        self.in_command = false;
    }

    /// Only results outlive a program. The protocol lets a terminal keep
    /// `idle`, but a program that is gone waits for nothing.
    pub fn exited(&mut self) {
        let lasts = |s: &ProgramStatus| matches!(s.state, Program::Done | Program::Error);
        self.records.retain(|r| lasts(&r.status));
        self.hint = self.hint.take().filter(lasts);
    }

    /// The one status shown for all records.
    pub fn current(&self) -> Option<ProgramStatus> {
        let root = || self.records.iter().find(|r| r.id.is_empty());
        // The root speaks for the program. Then the latest record does.
        let find = |state| {
            root()
                .into_iter()
                .chain(self.records.iter().rev())
                .find(|r| r.status.state == state)
        };
        find(Program::Blocked)
            .or_else(|| find(Program::Working))
            .map(|r| &r.status)
            .or(self.hint.as_ref())
            .or_else(|| {
                root()
                    .or_else(|| find(Program::Error))
                    .or_else(|| find(Program::Done))
                    .or_else(|| find(Program::Idle))
                    .map(|r| &r.status)
            })
            .cloned()
    }
}

impl Report {
    fn parse(body: &[u8]) -> Option<Self> {
        let (mut state, mut id, mut kind) = (None, None, None);
        for pair in body.split(|b| *b == b':') {
            let Some(equals) = pair.iter().position(|b| *b == b'=') else {
                continue;
            };
            let key = pair[..equals].trim_ascii();
            let value = pair[equals + 1..].trim_ascii();
            if key.len() > 16 {
                return None;
            }
            if key.is_empty()
                || !key.iter().all(u8::is_ascii_lowercase)
                || !value.iter().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
                })
            {
                continue;
            }
            let value = std::str::from_utf8(value).ok()?;
            match key {
                b"state" => state = Some(value),
                b"id" => {
                    if value.len() > 128 || value.split('/').count() > 8 {
                        return None;
                    }
                    id = Some(value);
                }
                b"kind" => kind = Some(value),
                b"app" if value.len() > 32 => return None,
                // Checked because a bad one voids the report, then dropped.
                b"title" => text(value, 256, 192)?,
                b"msg" => text(value, 2732, 2048)?,
                _ => {}
            }
        }
        if let Some(id) = id
            && !id.split('/').all(|segment| {
                (1..=32).contains(&segment.len())
                    && segment.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-')
                    })
            })
        {
            return None;
        }
        let state = match state? {
            "idle" => Some(Program::Idle),
            "working" => Some(Program::Working),
            "done" => Some(Program::Done),
            "blocked" => Some(Program::Blocked),
            "error" => Some(Program::Error),
            "clear" => None,
            _ => return None,
        };
        Some(Self {
            id: id.map(str::to_owned),
            status: state.map(|state| ProgramStatus {
                state,
                kind: kind
                    .filter(|kind| {
                        state == Program::Blocked
                            && matches!(*kind, "permission" | "question" | "auth")
                    })
                    .map(str::to_owned),
            }),
        })
    }
}

/// Whether `value` is one line of base64 text within its limits.
fn text(value: &str, encoded: usize, decoded: usize) -> Option<()> {
    if value.len() > encoded {
        return None;
    }
    let digits = value.trim_end_matches('=');
    let padding = value.len() - digits.len();
    if digits.len() % 4 == 1 || (padding > 0 && (padding > 2 || !value.len().is_multiple_of(4))) {
        return None;
    }
    let mut bytes = Vec::with_capacity(digits.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0);
    for digit in digits.bytes() {
        let digit = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(digit);
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
        }
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    (bytes.len() <= decoded && !text.chars().any(char::is_control)).then_some(())
}
