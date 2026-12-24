//! Terminal colour queries and reporting modes for hosted TUIs.
//!
//! The host provides a virtual palette when headless or when the viewer
//! lacks a reply. The attached terminal can answer its supported probes.
//! Active reporting modes are replayed on attachment.
//!
//! # Program status
//!
//! A program can say what state it is in, rather than leave the host to
//! guess from its screen. The host implements revision 0.4 of the
//! [program status protocol](https://www.superlogical.com/rex/docs/build/program-status):
//!
//! ```text
//! OSC 7501 ; state=<state> [: kind=<kind>] [: id=<id>] [: <key>=<value>]... ST
//! OSC 7501 ; ? ST
//! ```
//!
//! The host answers the query itself, with or without a viewer, and lists
//! the states and kinds it accepts. It consumes every `OSC 7501`, valid or
//! not: the viewer's terminal never sees one. It checks `title` and `msg`
//! as the protocol requires, but keeps neither them, `app` nor `progress`.
//!
//! Each `id` has its own record, and a report without one sets the root
//! record. [`Emulation::take_program`] gives one status for all of them:
//!
//! 1. `blocked` if any record is, with the root's `kind` or else that of
//!    the latest blocked record;
//! 2. `working` if any record is;
//! 3. the root record's state;
//! 4. without a root record, `error`, `done` or `idle`, in that order.
//!
//! A program is therefore `idle` only when nothing below it is running or
//! waiting on a person. A program has to clear or finish its children: a
//! child left `working` keeps the whole program `working`.
//!
//! When the program exits ([`Emulation::program_exited`]) or a shell prompt
//! starts (`OSC 133 ; A`), only `done` and `error` records remain. A full
//! reset (`ESC c`) removes them all.
//!
//! Two other sequences are hints, and still reach the viewer's terminal,
//! which may draw them. Neither a query nor an invalid report silences them:
//!
//! - the `OSC 9 ; 4 ; <st> [; <pr>]` progress indicator (ConEmu, Windows
//!   Terminal, Ghostty): `1`/`3` working, `2` error, `0` withdrawn. Ignored
//!   from the first valid report to the next full reset;
//! - shell integration marks, `OSC 133 ; C` (a command runs) and
//!   `OSC 133 ; D [; <exit>]` (it ended: done, or error when nonzero).
//!   Ignored from a valid report to the next shell prompt, so the result
//!   of one command does not hide that the next one runs.
//!
//! # The clipboard
//!
//! A TUI may set the clipboard (`OSC 52 ; <sel> ; <base64>`), but it may
//! not read it: `OSC 52 ; <sel> ; ?` never reaches the viewer's terminal,
//! whose answer would type the person's clipboard into the session.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{Program, status};

/// Reporting modes whose state the viewer's terminal has to share with the
/// TUI. The attach client turns the same modes off when it detaches.
const REPORTING: [u16; 5] = [9, 1000, 1001, 1002, 1003];
const ENCODING: [u16; 4] = [1005, 1006, 1015, 1016];
const OTHER_MODES: [u16; 3] = [1004, 2004, 2031];
/// The terminal reports light/dark changes as `CSI ? 997 ; 1|2 n`.
const THEME_NOTIFY: u16 = 2031;
const SYNCHRONIZED_OUTPUT: u16 = 2026;
pub const BEGIN_SYNC: &[u8] = b"\x1b[?2026h";
pub const END_SYNC: &[u8] = b"\x1b[?2026l";
/// Longest unfinished sequence kept between two chunks of output.
const CARRY: usize = 32;
/// The longest of the OSCs below read, terminator included; a longer one
/// is passed on unread. `OSC 7501` has its own limit and is never passed on.
const OSC_MAX: usize = 512;

/// The OSCs the host reads, besides colour questions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Osc {
    /// `OSC 7501 ;`: a program's status report or the support query.
    Status,
    /// `OSC 9 ; 4 ;`: a progress indicator.
    Progress,
    /// `OSC 133 ;`: a shell integration mark.
    Shell,
    /// `OSC 52 ;`: the clipboard.
    Clipboard,
}

const READ: [(&[u8], Osc); 4] = [
    (b"7501;", Osc::Status),
    (b"9;4;", Osc::Progress),
    (b"133;", Osc::Shell),
    (b"52;", Osc::Clipboard),
];

/// Which of [`READ`] `sequence` starts, and the length of its prefix.
fn read_osc(sequence: &[u8]) -> Option<(Osc, usize)> {
    let body = sequence.strip_prefix(b"\x1b]")?;
    READ.iter()
        .find(|(prefix, _)| body.starts_with(prefix))
        .map(|(prefix, osc)| (*osc, prefix.len()))
}

/// What ends a control string, or cancels it: BEL, CAN, SUB or ESC.
fn ends_string(byte: &u8) -> bool {
    matches!(byte, 0x07 | 0x18 | 0x1a | 0x1b)
}

/// Primary device attributes of a VT220 with ANSI colour, as common
/// terminals report them. It claims nothing a viewer's terminal lacks.
const DEVICE_ATTRIBUTES: &[u8] = b"\x1b[?62;22c";

/// What to write back to the TUI for one chunk of its output.
#[derive(Default)]
struct Answers {
    colors: Vec<u8>,
    attributes: bool,
}

impl Answers {
    /// The device attributes go last whatever order they were asked in:
    /// they tell the TUI that no more answers are coming.
    fn finish(mut self) -> Vec<u8> {
        if self.attributes {
            self.colors.extend_from_slice(DEVICE_ATTRIBUTES);
        }
        self.colors
    }
}

pub use crate::scheme::Scheme;

/// What the person's terminal last said about its colours: the answers to
/// `OSC 10 ; ?`, `OSC 11 ; ?` and `CSI ? 996 n`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Colors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<Scheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard_flags: Option<u16>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub device_attributes: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub scheme_reporting: bool,
    /// Where the viewer's terminal is (`/dev/ttys012`), which the host
    /// records so a refused attach can say which terminal has it. A host
    /// from before ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Colors {
    fn system_palette(scheme: Scheme) -> Self {
        let (foreground, background) = scheme.palette();
        Self {
            foreground: Some(foreground.into()),
            background: Some(background.into()),
            scheme: Some(scheme),
            ..Self::default()
        }
    }

    /// Drop anything that is not a plain colour specification. These strings
    /// are written into a TUI's input, so only `rgb:` hex forms pass.
    pub fn checked(mut self) -> Self {
        self.foreground = self.foreground.filter(|spec| rgb(spec).is_some());
        self.background = self.background.filter(|spec| rgb(spec).is_some());
        if self.scheme.is_none()
            && let Some([red, green, blue]) = self.background.as_deref().and_then(rgb)
        {
            // Perceived brightness of the background when 996 is unsupported.
            let brightness = 0.299 * red + 0.587 * green + 0.114 * blue;
            self.scheme = Some(if brightness < 0.5 {
                Scheme::Dark
            } else {
                Scheme::Light
            });
        }
        self
    }
}

fn rgb(spec: &str) -> Option<[f64; 3]> {
    let (channels, alpha) = match spec.split_once(':')? {
        ("rgb", channels) => (channels, false),
        ("rgba", channels) => (channels, true),
        _ => return None,
    };
    let mut channels = channels.split('/');
    let mut read = || {
        let component = channels.next()?;
        if !(1..=4).contains(&component.len()) || !component.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let value = u16::from_str_radix(component, 16).ok()?;
        Some(f64::from(value) / f64::from(u16::MAX >> (4 * (4 - component.len()))))
    };
    let rgb = [read()?, read()?, read()?];
    if alpha {
        read()?;
    }
    channels.next().is_none().then_some(rgb)
}

pub async fn system_scheme() -> Scheme {
    // Off the host's one thread and bounded, as the `defaults` process this
    // replaces was: the preferences daemon answers over XPC.
    #[cfg(target_os = "macos")]
    if let Ok(Ok(true)) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        tokio::task::spawn_blocking(appearance::dark),
    )
    .await
    {
        return Scheme::Dark;
    }
    Scheme::Light
}

/// The system appearance, as `defaults read -g AppleInterfaceStyle` reads
/// it, asked of the preferences daemon from this process. Every host asks
/// every five seconds for as long as it runs: a `defaults` process each
/// time cost 8 ms of CPU, four processes a second with twenty sessions.
#[cfg(target_os = "macos")]
mod appearance {
    #![allow(unsafe_code)]

    use std::ffi::{c_char, c_void};

    type CFTypeRef = *const c_void;
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFPreferencesAnyApplication: CFTypeRef;
        static kCFPreferencesCurrentUser: CFTypeRef;
        static kCFPreferencesAnyHost: CFTypeRef;
        fn CFStringCreateWithCString(
            allocator: CFTypeRef,
            string: *const c_char,
            encoding: u32,
        ) -> CFTypeRef;
        fn CFPreferencesSynchronize(application: CFTypeRef, user: CFTypeRef, host: CFTypeRef)
        -> u8;
        fn CFPreferencesCopyValue(
            key: CFTypeRef,
            application: CFTypeRef,
            user: CFTypeRef,
            host: CFTypeRef,
        ) -> CFTypeRef;
        fn CFGetTypeID(value: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
        fn CFRelease(value: CFTypeRef);
    }

    /// Whether the global domain's `AppleInterfaceStyle` is `Dark`: the
    /// key is absent in light mode.
    pub fn dark() -> bool {
        // SAFETY: Both C strings are NUL-terminated literals. Every object
        // created or copied here is checked for null before use and
        // released once; the three domain constants are CoreFoundation's
        // own immortal strings. The value is compared only after its type
        // is known to be a string.
        unsafe {
            let key =
                CFStringCreateWithCString(std::ptr::null(), c"AppleInterfaceStyle".as_ptr(), UTF8);
            let dark = CFStringCreateWithCString(std::ptr::null(), c"Dark".as_ptr(), UTF8);
            let mut is_dark = false;
            if !key.is_null() && !dark.is_null() {
                // Drop what this process cached: the person may have
                // switched the appearance since the last look.
                CFPreferencesSynchronize(
                    kCFPreferencesAnyApplication,
                    kCFPreferencesCurrentUser,
                    kCFPreferencesAnyHost,
                );
                let value = CFPreferencesCopyValue(
                    key,
                    kCFPreferencesAnyApplication,
                    kCFPreferencesCurrentUser,
                    kCFPreferencesAnyHost,
                );
                if !value.is_null() {
                    is_dark =
                        CFGetTypeID(value) == CFStringGetTypeID() && CFEqual(value, dark) != 0;
                    CFRelease(value);
                }
            }
            for object in [key, dark] {
                if !object.is_null() {
                    CFRelease(object);
                }
            }
            is_dark
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_appearance_read_here_is_what_defaults_reads() {
            let output = std::process::Command::new("/usr/bin/defaults")
                .args(["read", "-g", "AppleInterfaceStyle"])
                .output()
                .unwrap();
            let by_defaults = output.status.success() && output.stdout.trim_ascii() == b"Dark";
            assert_eq!(super::dark(), by_defaults);
        }
    }
}

pub struct Emulation {
    modes: BTreeSet<u16>,
    keyboard: super::keyboard::Keyboard,
    system: Colors,
    viewer: Colors,
    viewer_ready: bool,
    synchronized: bool,
    osc10_terminator: Option<&'static [u8]>,
    osc11_terminator: Option<&'static [u8]>,
    carry: Vec<u8>,
    /// A program status change not yet taken ([`Self::take_program`]):
    /// `Some(None)` withdraws the last one.
    program: Option<Option<ProgramStatus>>,
    status: status::Status,
    /// Inside an `OSC 7501` past its limit, until it ends.
    discarding: bool,
}

/// What a program said of its state ([module docs](self)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatus {
    pub state: Program,
    /// What a `blocked` program waits on: `permission`, `question` or `auth`.
    pub kind: Option<String>,
}

impl ProgramStatus {
    /// The payload of `OSC 133`, after `133;`: only a command's start and
    /// end say anything of the state.
    fn shell(payload: &[u8]) -> Option<Self> {
        let mut fields = payload.split(|b| *b == b';');
        let state = match fields.next()? {
            b"C" => Program::Working,
            b"D" => match fields.next() {
                None | Some(b"" | b"0") => Program::Done,
                Some(_) => Program::Error,
            },
            _ => return None,
        };
        Some(Self { state, kind: None })
    }

    /// The payload of `OSC 9;4`, after `9;4;`: `Some(None)` withdraws.
    fn progress(payload: &[u8]) -> Option<Option<Self>> {
        let state = payload.split(|b| *b == b';').next()?;
        let state = match state {
            b"0" => return Some(None),
            b"1" | b"3" => Program::Working,
            b"2" => Program::Error,
            _ => return None,
        };
        Some(Some(Self { state, kind: None }))
    }
}

/// How long an unfinished sequence at the end of a chunk may be and still
/// be kept for the next.
fn carry_limit(sequence: &[u8]) -> usize {
    match read_osc(sequence) {
        Some((Osc::Status, _)) => status::SEQUENCE_MAX,
        Some(_) => OSC_MAX + 2,
        None => CARRY,
    }
}

impl Emulation {
    pub fn new(scheme: Scheme) -> Self {
        Self {
            modes: BTreeSet::new(),
            keyboard: super::keyboard::Keyboard::default(),
            system: Colors::system_palette(scheme),
            viewer: Colors::default(),
            viewer_ready: false,
            synchronized: false,
            osc10_terminator: None,
            osc11_terminator: None,
            carry: Vec::new(),
            program: None,
            status: status::Status::default(),
            discarding: false,
        }
    }

    /// The program's status as it last changed since the last call:
    /// `Some(None)` when it withdrew its report.
    pub fn take_program(&mut self) -> Option<Option<ProgramStatus>> {
        self.program.take()
    }

    /// The process attached to the terminal exited: only the results it
    /// left remain. [`super::Tty::drain`] calls this at the end of output.
    pub fn program_exited(&mut self) {
        self.update(status::Status::exited);
    }

    /// Apply `change`, and note the status only if it is another one.
    fn update(&mut self, change: impl FnOnce(&mut status::Status)) {
        let before = self.status.current();
        change(&mut self.status);
        let after = self.status.current();
        if before != after {
            self.program = Some(after);
        }
    }

    /// `OSC 7501` at the start of `data`, always consumed. `None` when it
    /// is unfinished.
    fn status(&mut self, data: &[u8], prefix: usize, answers: &mut Answers) -> Option<usize> {
        let limit = data.len().min(status::SEQUENCE_MAX);
        let Some(end) = data[2..limit].iter().position(ends_string).map(|i| 2 + i) else {
            if data.len() < status::SEQUENCE_MAX {
                return None;
            }
            self.discarding = true;
            return Some(2);
        };
        let terminator: &[u8] = match (data[end], data.get(end + 1)) {
            (0x07, _) => b"\x07",
            (0x1b, Some(b'\\')) => b"\x1b\\",
            (0x1b, None) => return None,
            // Cancelled. An ESC starts the next sequence.
            (0x1b, Some(_)) => return Some(end),
            _ => return Some(end + 1),
        };
        let length = end + terminator.len();
        let body = data[2 + prefix..end].trim_ascii();
        if length > status::SEQUENCE_MAX {
            // Its terminator is just past the limit.
        } else if body == b"?" {
            answers.colors.extend_from_slice(status::SUPPORT);
            answers.colors.extend_from_slice(terminator);
        } else if self.status.report(body) {
            self.program = Some(self.status.current());
        }
        Some(length)
    }

    /// Length of what is left of an overlong `OSC 7501`, if it ends here.
    fn discard(&mut self, data: &[u8]) -> Option<usize> {
        let end = data.iter().position(ends_string)?;
        let length = match (data[end], data.get(end + 1)) {
            (0x1b, Some(b'\\')) => end + 2,
            (0x1b, None) => {
                self.carry.push(0x1b);
                return None;
            }
            (0x1b, Some(_)) => end,
            _ => end + 1,
        };
        self.discarding = false;
        Some(length)
    }

    /// One of [`READ`] at the start of `data`: `None` when it is none of
    /// them, `Some(None)` when it is unfinished.
    fn read(&mut self, data: &[u8], answers: &mut Answers) -> Option<Option<(usize, bool)>> {
        let (osc, prefix) = read_osc(data)?;
        if osc == Osc::Status {
            return Some(self.status(data, prefix, answers).map(|len| (len, true)));
        }
        let body = &data[2..data.len().min(2 + OSC_MAX)];
        let unfinished = || (body.len() < OSC_MAX).then_some(None);
        let Some(len) = body.iter().position(|b| matches!(b, 0x07 | 0x1b)) else {
            return Some(unfinished().unwrap_or(Some((2, false))));
        };
        let terminator = match (body[len], body.get(len + 1)) {
            (0x07, _) => 1,
            (_, Some(b'\\')) => 2,
            (_, None) => return Some(unfinished().unwrap_or(Some((2, false)))),
            // An ESC that is not ST cancels the string.
            (_, Some(_)) => return Some(Some((2, false))),
        };
        let payload = &body[prefix..len];
        let length = 2 + len + terminator;
        match osc {
            Osc::Status => {}
            Osc::Clipboard => {
                let read = payload.split(|b| *b == b';').nth(1) == Some(b"?");
                return Some(Some((length, read)));
            }
            Osc::Progress => {
                if let Some(hint) = ProgramStatus::progress(payload)
                    && self.status.progress(hint)
                {
                    self.program = Some(self.status.current());
                }
            }
            Osc::Shell if payload.split(|b| *b == b';').next() == Some(b"A") => {
                self.update(status::Status::prompt);
            }
            Osc::Shell => {
                if let Some(hint) = ProgramStatus::shell(payload)
                    && self.status.command(hint)
                {
                    self.program = Some(self.status.current());
                }
            }
        }
        Some(Some((length, false)))
    }

    /// Return the response for the TUI and the bytes for the attached
    /// terminal. Suppress the queries the host has answered so the viewer
    /// cannot send a duplicate reply.
    pub fn route(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut data = std::mem::take(&mut self.carry);
        data.extend_from_slice(bytes);
        let mut answers = Answers::default();
        let mut display = Vec::with_capacity(data.len());
        let mut after = Vec::new();
        let mut at = 0;
        loop {
            if self.discarding {
                let Some(len) = self.discard(&data[at..]) else {
                    return (answers.finish(), display);
                };
                at += len;
            }
            let Some(start) = data[at..].iter().position(|b| *b == 0x1b).map(|i| at + i) else {
                break;
            };
            display.extend_from_slice(&data[at..start]);
            let was_alternate = self.keyboard.in_alternate();
            match self.sequence(&data[start..], &mut answers, &mut after) {
                Some((len, handled)) => {
                    at = start + len;
                    if !handled {
                        // Terminals can keep keyboard flags in their inactive
                        // alternate screen. Clear the viewer's copy before
                        // leaving it. The virtual screen keeps its own flags.
                        if was_alternate && !self.keyboard.in_alternate() {
                            super::keyboard::set_flags(&mut display, 0);
                        }
                        display.extend_from_slice(&data[start..at]);
                    }
                    display.append(&mut after);
                }
                None => {
                    if data.len() - start <= carry_limit(&data[start..]) {
                        self.carry.extend_from_slice(&data[start..]);
                    } else {
                        display.extend_from_slice(&data[start..]);
                    }
                    at = data.len();
                    break;
                }
            }
        }
        display.extend_from_slice(&data[at..]);
        (answers.finish(), display)
    }

    /// Length of the sequence and whether the host consumed the query.
    fn sequence(
        &mut self,
        data: &[u8],
        answers: &mut Answers,
        after: &mut Vec<u8>,
    ) -> Option<(usize, bool)> {
        match *data.get(1)? {
            b'[' => {
                let prefix = *data.get(2)?;
                if matches!(prefix, b'>' | b'<' | b'=') {
                    let end = 3 + data[3..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_digit() || **byte == b';')
                        .count();
                    match *data.get(end)? {
                        b'u' if self.keyboard.change(prefix, &data[3..end], after) => {
                            return Some((end + 1, true));
                        }
                        b'm' if prefix == b'>' => {
                            self.keyboard.modify_other_keys(&data[3..end]);
                            return Some((end + 1, false));
                        }
                        _ => return Some((2, false)),
                    }
                }
                // `CSI c` or `CSI 0 c`: the request for device attributes.
                let request = match (*data.get(2)?, data.get(3)) {
                    (b'?', _) => None,
                    (b'c', _) => Some(3),
                    (b'0', None) => return None,
                    (b'0', Some(b'c')) => Some(4),
                    _ => return Some((2, false)),
                };
                if let Some(len) = request {
                    // The real terminal closes an attached probe in the
                    // same stream after answering its colour questions.
                    let forward = self.forward_viewer_queries();
                    if !forward {
                        answers.attributes = true;
                    }
                    return Some((len, !forward));
                }
                let params = data[3..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit() || **b == b';')
                    .count();
                let end = 3 + params;
                let last = *data.get(end)?;
                if last == 0x1b {
                    // Not a sequence after all; the ESC starts the next one.
                    return Some((end, false));
                }
                let numbers = || {
                    std::str::from_utf8(&data[3..end])
                        .unwrap_or_default()
                        .split(';')
                        .filter_map(|n| n.parse::<u16>().ok())
                };
                match last {
                    b'u' if params == 0 => {
                        self.keyboard.answer(&mut answers.colors);
                        return Some((end + 1, true));
                    }
                    b'h' => numbers().for_each(|mode| {
                        if matches!(mode, 47 | 1047 | 1049) {
                            self.keyboard.select_screen(true, after);
                        }
                        if mode == SYNCHRONIZED_OUTPUT {
                            self.synchronized = true;
                        }
                        if let Some(group) = [&REPORTING[..], &ENCODING[..]]
                            .into_iter()
                            .find(|group| group.contains(&mode))
                        {
                            self.modes.retain(|previous| !group.contains(previous));
                            self.modes.insert(mode);
                        } else if OTHER_MODES.contains(&mode) {
                            self.modes.insert(mode);
                        }
                    }),
                    b'l' => numbers().for_each(|mode| {
                        if matches!(mode, 47 | 1047 | 1049) {
                            self.keyboard.select_screen(false, after);
                        }
                        if mode == SYNCHRONIZED_OUTPUT {
                            self.synchronized = false;
                        }
                        self.modes.remove(&mode);
                    }),
                    b'$' if numbers().eq([SYNCHRONIZED_OUTPUT]) && *data.get(end + 1)? == b'p' => {
                        // An attached terminal answers for itself. Before the
                        // subscriber exists, answer for the virtual terminal.
                        if !self.viewer_ready {
                            let reply = if self.synchronized {
                                b"\x1b[?2026;1$y"
                            } else {
                                b"\x1b[?2026;2$y"
                            };
                            answers.colors.extend_from_slice(reply);
                        }
                        return Some((end + 2, !self.viewer_ready));
                    }
                    b'n' if numbers().eq([996]) => {
                        if self.forward_viewer_queries() && self.viewer.scheme_reporting {
                            return Some((end + 1, false));
                        }
                        if let Some(scheme) = self.scheme() {
                            answers.colors.extend_from_slice(scheme.report());
                        }
                        return Some((end + 1, true));
                    }
                    _ => {}
                }
                Some((end + 1, false))
            }
            b']' => {
                if let Some(found) = self.read(data, answers) {
                    return found;
                }
                // Of the rest, only `OSC 10 ; ?` and `OSC 11 ; ?` matter, so look
                // no further than their length for the terminator.
                let body = &data[2..data.len().min(2 + 8)];
                let bel = body.iter().position(|b| *b == 0x07);
                let st = body.windows(2).position(|w| w == b"\x1b\\");
                let (len, terminator): (usize, &[u8]) = match (bel, st) {
                    (Some(bel), Some(st)) if st < bel => (st, b"\x1b\\"),
                    (Some(bel), _) => (bel, b"\x07"),
                    (None, Some(st)) => (st, b"\x1b\\"),
                    (None, None) if body.len() < 8 => return None,
                    (None, None) => return Some((2, false)),
                };
                let length = 2 + len + terminator.len();
                let (code, foreground, observed) = match &body[..len] {
                    b"10;?" => {
                        self.osc10_terminator = Some(terminator);
                        ("10", true, self.viewer.foreground.as_deref())
                    }
                    b"11;?" => {
                        self.osc11_terminator = Some(terminator);
                        ("11", false, self.viewer.background.as_deref())
                    }
                    _ => return Some((length, false)),
                };
                // The probe established which replies this viewer can send.
                // It is the only source of its current palette once attached.
                if self.forward_viewer_queries() && observed.is_some() {
                    return Some((length, false));
                }
                if let Some(spec) = observed.or_else(|| {
                    self.scheme().map(|scheme| {
                        let (fg, bg) = scheme.palette();
                        if foreground { fg } else { bg }
                    })
                }) {
                    answers
                        .colors
                        .extend_from_slice(format!("\x1b]{code};{spec}").as_bytes());
                    answers.colors.extend_from_slice(terminator);
                }
                Some((length, true))
            }
            b'c' => {
                self.modes.clear();
                self.keyboard = super::keyboard::Keyboard::default();
                self.osc10_terminator = None;
                self.osc11_terminator = None;
                self.update(|status| *status = status::Status::default());
                Some((2, false))
            }
            _ => Some((1, false)),
        }
    }

    /// What a newly attached viewer's terminal has to be told so that it is
    /// in the state the TUI believes its terminal is in.
    pub fn attach_preamble(&self) -> Vec<u8> {
        let mut modes = self.modes.clone();
        // Ask the viewer's terminal for live light/dark notifications when the
        // TUI tracks theme via OSC 10/11 rather than CSI ? 2031 h, so theme
        // switches while attached can be translated into OSC colour reports.
        if self.wants_osc_theme() {
            modes.insert(THEME_NOTIFY);
        }
        Self::mode_preamble(modes.into_iter())
    }

    /// Called with the same lock used to subscribe to TUI output, so a
    /// forwarded terminal query always has a receiver.
    pub fn attach(&mut self) -> Vec<u8> {
        self.viewer_ready = true;
        let mut preamble = self.attach_preamble();
        if self.synchronized {
            preamble.extend_from_slice(BEGIN_SYNC);
        }
        preamble
    }

    /// Reset terminal modes after a skipped output gap, then replay the
    /// currently active reporting and synchronized-output modes.
    pub fn resync(&mut self) -> Vec<u8> {
        // CAN (0x18) aborts any half-transmitted escape sequence, END_SYNC
        // closes any cut-off synchronized update, CSI =0u clears keyboard
        // flags before resync_snapshot switches screens, and the mode reset
        // clears any reporting modes turned off during the gap.
        let mut preamble =
            b"\x18\x1b[?2026l\x1b[=0u\x1b[?9;1000;1001;1002;1003;1005;1006;1015;1016;1004;2004;2031l"
                .to_vec();
        preamble.extend_from_slice(&self.attach());
        preamble
    }

    /// Keyboard flags apply after the snapshot selects its screen.
    pub fn keyboard_preamble(&self) -> Vec<u8> {
        self.keyboard.preamble()
    }

    fn mode_preamble(modes: impl Iterator<Item = u16>) -> Vec<u8> {
        let modes: Vec<String> = modes.map(|mode| mode.to_string()).collect();
        if modes.is_empty() {
            Vec::new()
        } else {
            format!("\x1b[?{}h", modes.join(";")).into_bytes()
        }
    }

    fn forward_viewer_queries(&self) -> bool {
        self.viewer_ready && self.viewer.device_attributes
    }

    fn scheme(&self) -> Option<Scheme> {
        self.viewer.scheme.or(self.system.scheme)
    }

    fn wants_osc_theme(&self) -> bool {
        !self.modes.contains(&THEME_NOTIFY)
            && (self.osc10_terminator.is_some() || self.osc11_terminator.is_some())
    }

    /// Whether live `CSI ? 997 ; 1|2 n` reports from the viewer should be
    /// translated into OSC 10/11 replies rather than forwarded verbatim.
    pub fn translates_viewer_scheme(&self) -> bool {
        self.wants_osc_theme()
    }

    fn effective_color(&self, foreground: bool) -> Option<&str> {
        let observed = if foreground {
            self.viewer.foreground.as_deref()
        } else {
            self.viewer.background.as_deref()
        };
        observed.or_else(|| {
            self.scheme().map(|scheme| {
                let (fg, bg) = scheme.palette();
                if foreground { fg } else { bg }
            })
        })
    }

    fn osc_report(&self, fg: Option<&str>, bg: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        if let (Some(terminator), Some(spec)) = (self.osc10_terminator, fg) {
            out.extend_from_slice(format!("\x1b]10;{spec}").as_bytes());
            out.extend_from_slice(terminator);
        }
        if let (Some(terminator), Some(spec)) = (self.osc11_terminator, bg) {
            out.extend_from_slice(format!("\x1b]11;{spec}").as_bytes());
            out.extend_from_slice(terminator);
        }
        out
    }

    fn theme_report(&self) -> Vec<u8> {
        if self.modes.contains(&THEME_NOTIFY) {
            return self
                .scheme()
                .map_or_else(Vec::new, |scheme| scheme.report().to_vec());
        }
        if self.wants_osc_theme() {
            return self.osc_report(self.effective_color(true), self.effective_color(false));
        }
        Vec::new()
    }

    pub fn viewer(&mut self, colors: Colors) -> Vec<u8> {
        self.viewer = colors.checked();
        self.theme_report()
    }

    /// Record a viewer's live light/dark report. When the TUI uses `CSI ? 2031 h`,
    /// the report itself is forwarded directly and this returns nothing. When the
    /// TUI tracks theme via OSC 10/11 instead, this returns the translated OSC
    /// colour report for the new scheme.
    pub fn viewer_scheme(&mut self, scheme: Scheme) -> Vec<u8> {
        if self.viewer.scheme != Some(scheme) && !self.forward_viewer_queries() {
            self.viewer.foreground = None;
            self.viewer.background = None;
        }
        self.viewer.scheme = Some(scheme);
        self.viewer.scheme_reporting = true;
        if self.wants_osc_theme() {
            let (fg, bg) = scheme.palette();
            self.osc_report(Some(fg), Some(bg))
        } else {
            Vec::new()
        }
    }

    pub fn detach(&mut self) -> Vec<u8> {
        self.viewer_ready = false;
        let had_viewer_colors = self.viewer.scheme.is_some()
            || self.viewer.foreground.is_some()
            || self.viewer.background.is_some();
        self.viewer = Colors::default();
        // A terminal may have sent its own theme reports directly during
        // the attachment, so announce the fallback even when it matches.
        if had_viewer_colors {
            self.theme_report()
        } else {
            Vec::new()
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn system(&mut self, scheme: Scheme) -> Vec<u8> {
        let previous = self.scheme();
        if self.system.scheme != Some(scheme) {
            self.system = Colors::system_palette(scheme);
        }
        if self.scheme() != previous {
            self.theme_report()
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Emulation {
        fn output(&mut self, bytes: &[u8]) -> Vec<u8> {
            self.route(bytes).0
        }
    }

    #[test]
    fn keyboard_negotiation_and_replay_keep_independent_screen_stacks() {
        let mut tui = Emulation::new(Scheme::Light);
        assert_eq!(tui.route(b"\x1b[?u\x1b[c").0, b"\x1b[?0u\x1b[?62;22c");
        assert!(tui.route(b"\x1b[>").1.is_empty());
        assert_eq!(tui.route(b"5u\x1b[>4;2m").1, b"\x1b[=5u\x1b[>4;2m");
        assert_eq!(tui.keyboard_preamble(), b"\x1b[=5u\x1b[>4;2m");
        assert_eq!(tui.route(b"\x1b[?1049h").1, b"\x1b[?1049h\x1b[=0u");
        assert_eq!(tui.route(b"\x1b[>7u").1, b"\x1b[=7u");
        assert_eq!(tui.route(b"\x1b[?u").0, b"\x1b[?7u");
        assert_eq!(tui.keyboard_preamble(), b"\x1b[=7u\x1b[>4;2m");
        assert_eq!(tui.route(b"\x1b[?1049l").1, b"\x1b[=0u\x1b[?1049l\x1b[=5u");
        assert_eq!(tui.route(b"\x1b[?1049h").1, b"\x1b[?1049h\x1b[=7u");
        assert_eq!(tui.route(b"\x1b[?1049l").1, b"\x1b[=0u\x1b[?1049l\x1b[=5u");
        assert_eq!(tui.route(b"\x1b[<u").1, b"\x1b[=0u");
        assert_eq!(tui.route(b"\x1b[?u").0, b"\x1b[?0u");
    }

    #[test]
    fn a_default_keyboard_overrides_modes_left_by_the_viewer() {
        let mut tui = Emulation::new(Scheme::Light);
        for _ in 0..2 {
            tui.attach();
            assert_eq!(tui.keyboard_preamble(), b"\x1b[=0u\x1b[>4;0m");
            assert_eq!(tui.route(b"\x1b[?1049h").1, b"\x1b[?1049h\x1b[=0u");
            assert_eq!(tui.route(b"\x1b[?1049l").1, b"\x1b[=0u\x1b[?1049l\x1b[=0u");
            tui.detach();
        }
    }

    #[test]
    fn kitty_set_operations_and_counted_pop_do_not_reach_the_viewer_stack() {
        let mut tui = Emulation::new(Scheme::Light);
        assert_eq!(tui.route(b"\x1b[<u").1, b"");
        assert_eq!(
            tui.route(b"\x1b[>1u\x1b[=4;2u\x1b[=1;3u").1,
            b"\x1b[=1u\x1b[=5u\x1b[=4u"
        );
        assert_eq!(tui.route(b"\x1b[>7u\x1b[<2u").1, b"\x1b[=7u\x1b[=0u");
    }

    #[test]
    fn a_headless_tui_can_discover_synchronized_output() {
        let mut tui = Emulation::new(Scheme::Light);
        assert_eq!(tui.route(b"\x1b[?2026$"), (vec![], vec![]));
        let (answer, display) = tui.route(b"p");
        assert_eq!(answer, b"\x1b[?2026;2$y");
        assert!(display.is_empty());
        assert_eq!(tui.route(BEGIN_SYNC).1, BEGIN_SYNC);
        assert_eq!(tui.route(b"\x1b[?2026$p").0, b"\x1b[?2026;1$y");
        assert_eq!(tui.attach(), BEGIN_SYNC);
        let (answer, display) = tui.route(b"\x1b[?2026$p\x1b[?2026l");
        assert!(answer.is_empty());
        assert_eq!(display, b"\x1b[?2026$p\x1b[?2026l");
        tui.detach();
        assert_eq!(tui.route(b"\x1b[?2026$p").0, b"\x1b[?2026;2$y");
    }

    #[test]
    fn modes_turned_on_while_unattended_are_replayed_to_a_viewer() {
        let mut tui = Emulation::new(Scheme::Light);
        // Split inside a sequence, as a PTY read can.
        assert!(tui.output(b"\x1b[?2004h\x1b[?10").is_empty());
        assert!(tui.output(b"04h\x1b[?25h\x1b[?2031;1000h").is_empty());
        assert_eq!(tui.attach_preamble(), b"\x1b[?1000;1004;2004;2031h");
        // A mode turned off again is not replayed; the cursor never is.
        tui.output(b"\x1b[?1000l");
        assert_eq!(tui.attach_preamble(), b"\x1b[?1004;2004;2031h");
        assert!(Emulation::new(Scheme::Light).attach_preamble().is_empty());
    }

    #[test]
    fn changing_mouse_protocols_does_not_resurrect_old_modes_on_attach() {
        let mut tui = Emulation::new(Scheme::Light);
        tui.output(b"\x1b[?1000;1005h\x1b[?1002;1006h");
        assert_eq!(tui.attach_preamble(), b"\x1b[?1002;1006h");
        tui.output(b"\x1b[?1002l");
        assert_eq!(tui.attach_preamble(), b"\x1b[?1006h");
        tui.output(b"\x1bc");
        assert!(tui.attach_preamble().is_empty());
    }

    #[test]
    fn attached_colour_probes_use_fresh_viewer_replies_in_terminal_order() {
        let mut tui = Emulation::new(Scheme::Dark);
        tui.route(b"\x1b[?2031h");
        tui.attach();
        assert_eq!(
            tui.viewer(Colors {
                background: Some("rgb:f/f/f".into()),
                scheme: Some(Scheme::Light),
                scheme_reporting: true,
                device_attributes: true,
                ..Colors::default()
            }),
            b"\x1b[?997;2n"
        );
        let probe = b"\x1b]11;?\x07\x1b[?996n\x1b[c";
        assert_eq!(tui.route(probe), (vec![], probe.to_vec()));
        tui.viewer_scheme(Scheme::Dark);
        assert_eq!(tui.route(probe), (vec![], probe.to_vec()));

        // If only the background was supported, the virtual foreground
        // is sent before the forwarded background and final DA.
        let (answer, display) = tui.route(b"\x1b]10;?\x07\x1b]11;?\x07\x1b[c");
        assert_eq!(answer, b"\x1b]10;rgb:eeee/eeee/eeee\x07");
        assert_eq!(display, b"\x1b]11;?\x07\x1b[c");
        assert_eq!(tui.detach(), b"\x1b[?997;1n");
        assert_eq!(
            tui.route(probe),
            (
                b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07\x1b[?997;1n\x1b[?62;22c".to_vec(),
                vec![],
            )
        );
        assert_eq!(tui.system(Scheme::Light), b"\x1b[?997;2n");
    }

    #[test]
    fn legacy_viewer_without_colour_query_support_uses_its_effective_scheme() {
        let mut tui = Emulation::new(Scheme::Dark);
        tui.attach();
        tui.viewer(Colors {
            scheme: Some(Scheme::Light),
            ..Colors::default()
        });
        assert_eq!(
            tui.output(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:efef/f1f1/f5f5\x07"
        );
        tui.viewer_scheme(Scheme::Dark);
        assert_eq!(
            tui.output(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"
        );
    }

    #[test]
    fn colour_questions_use_the_viewer_and_fall_back_to_the_system() {
        let mut tui = Emulation::new(Scheme::Light);
        let asked = b"before\x1b]10;?\x1b\\\x1b]11;?\x07\x1b[?996nafter";
        let light = b"\x1b]10;rgb:4c4c/4f4f/6969\x1b\\\x1b]11;rgb:efef/f1f1/f5f5\x07\x1b[?997;2n";
        let dark = b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:0/0/0\x07\x1b[?997;1n";
        let (reply, display) = tui.route(asked);
        assert_eq!(reply, light);
        assert_eq!(display, b"beforeafter");
        tui.viewer(Colors {
            foreground: Some("rgb:ffff/ffff/ffff".into()),
            background: Some("rgb:0/0/0".into()),
            scheme: None,
            ..Colors::default()
        });
        assert_eq!(tui.output(asked), dark);

        tui.viewer(Colors {
            foreground: Some("rgb:f/f/f".into()),
            background: Some("rgb:e/e/e".into()),
            scheme: Some(Scheme::Light),
            ..Colors::default()
        });
        assert_eq!(
            tui.output(asked),
            b"\x1b]10;rgb:f/f/f\x1b\\\x1b]11;rgb:e/e/e\x07\x1b[?997;2n"
        );
        tui.viewer(Colors::default());
        assert_eq!(tui.output(asked), light);
        // The nearer terminator ends the question.
        assert_eq!(
            tui.output(b"\x1b]11;?\x1b\\\x07"),
            b"\x1b]11;rgb:efef/f1f1/f5f5\x1b\\"
        );
        // An ESC where a final byte should be starts the next sequence.
        // Because the TUI queried OSC 10/11 without enabling 2031, the host
        // asks attached viewers for 2031 so live theme switches can be
        // translated into OSC colour reports.
        tui.output(b"\x1b[?12\x1b[?2004h");
        assert_eq!(tui.attach_preamble(), b"\x1b[?2004;2031h");
        // Other OSC traffic, long or short, is left alone.
        assert!(tui.output(b"\x1b]0;a long window title\x07").is_empty());
        assert!(tui.output(b"\x1b]11;rgb:0000/0000/0000\x07").is_empty());
    }

    #[test]
    fn the_device_attributes_answer_closes_what_was_asked() {
        // Claude Code asks for the background, then for device attributes,
        // and keeps the colour only if the second answer arrives.
        let mut tui = Emulation::new(Scheme::Light);
        assert_eq!(
            tui.output(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:efef/f1f1/f5f5\x07"
        );
        assert_eq!(tui.output(b"\x1b[c"), DEVICE_ATTRIBUTES);
        // Codex asks for everything at once, attributes first or last.
        assert_eq!(
            tui.output(b"\x1b[c\x1b[?u\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[6n"),
            b"\x1b[?0u\x1b]10;rgb:4c4c/4f4f/6969\x1b\\\x1b]11;rgb:efef/f1f1/f5f5\x1b\\\x1b[?62;22c"
        );
        // `CSI 0 c` is the same request, also when a read ends inside it.
        assert!(tui.output(b"\x1b[0").is_empty());
        assert_eq!(tui.output(b"c"), DEVICE_ATTRIBUTES);
        // A terminal with nothing on record is still a terminal.
        assert_eq!(
            Emulation::new(Scheme::Light).output(b"\x1b[c"),
            DEVICE_ATTRIBUTES
        );
        // The host closes the query even if the viewer cannot answer.
        assert_eq!(tui.output(b"\x1b[c\x1b[0c"), DEVICE_ATTRIBUTES);
        // Neither the secondary request nor ordinary output is one.
        assert!(tui.output(b"\x1b[>c\x1b[>0q\x1b[0m\x1b[0;1mc").is_empty());
    }

    #[test]
    fn a_question_split_across_reads_is_still_answered() {
        let mut tui = Emulation::new(Scheme::Light);
        assert!(tui.output(b"text\x1b]11").is_empty());
        assert_eq!(
            tui.output(b";?\x1b\\more"),
            b"\x1b]11;rgb:efef/f1f1/f5f5\x1b\\"
        );
    }

    #[test]
    fn subscribed_tui_is_notified_when_the_effective_scheme_changes() {
        let mut tui = Emulation::new(Scheme::Light);
        assert!(tui.system(Scheme::Dark).is_empty());
        tui.output(b"\x1b[?2031h");
        assert_eq!(tui.system(Scheme::Light), b"\x1b[?997;2n");
        assert_eq!(tui.system(Scheme::Dark), b"\x1b[?997;1n");
        assert!(tui.system(Scheme::Dark).is_empty());
        let light = Colors {
            scheme: Some(Scheme::Light),
            ..Colors::default()
        };
        assert_eq!(tui.viewer(light), b"\x1b[?997;2n");
        assert!(tui.system(Scheme::Light).is_empty());
        assert!(tui.system(Scheme::Dark).is_empty());
        assert_eq!(tui.detach(), b"\x1b[?997;1n");
        assert_eq!(
            tui.output(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"
        );
    }

    #[test]
    fn osc_only_tui_tracks_viewer_and_system_theme_changes() {
        // agy (Bubble Tea v2 / Ultraviolet) asks `OSC 11 ; ?` at startup and
        // never enables `CSI ? 2031 h`, relying on `OSC 11` reports to follow
        // the terminal's background colour.
        let mut tui = Emulation::new(Scheme::Dark);
        assert_eq!(
            tui.output(b"\x1b]11;?\x07"),
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"
        );
        assert!(tui.translates_viewer_scheme());
        assert_eq!(tui.attach_preamble(), b"\x1b[?2031h");

        // Attaching from a light terminal pushes its actual background colour.
        tui.attach();
        assert_eq!(
            tui.viewer(Colors {
                background: Some("rgb:f5f5/f5f5/f7f7".into()),
                scheme: Some(Scheme::Light),
                scheme_reporting: true,
                device_attributes: true,
                ..Colors::default()
            }),
            b"\x1b]11;rgb:f5f5/f5f5/f7f7\x07"
        );

        // Live theme switch on the attached viewer (`CSI ? 997 ; 1|2 n`) is
        // translated into an OSC 11 report with the matching terminator.
        assert_eq!(
            tui.viewer_scheme(Scheme::Dark),
            b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"
        );
        assert_eq!(
            tui.viewer_scheme(Scheme::Light),
            b"\x1b]11;rgb:efef/f1f1/f5f5\x07"
        );

        // Detaching restores the host's system scheme colour.
        assert_eq!(tui.detach(), b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07");

        // System appearance changes while detached update the TUI via OSC 11.
        assert_eq!(tui.system(Scheme::Light), b"\x1b]11;rgb:efef/f1f1/f5f5\x07");
        assert!(tui.system(Scheme::Light).is_empty());

        // If the TUI later enables mode 2031, native CSI ? 997 reports take over.
        tui.output(b"\x1b[?2031h");
        assert!(!tui.translates_viewer_scheme());
        assert_eq!(tui.system(Scheme::Dark), b"\x1b[?997;1n");
        assert!(tui.viewer_scheme(Scheme::Light).is_empty());
    }

    #[test]
    fn only_plain_colour_specifications_reach_a_tui() {
        let colors = Colors {
            foreground: Some("rgb:ffff/ffff/ffff".into()),
            background: Some("rgb:00/00/00\x1b[2J".into()),
            scheme: None,
            ..Colors::default()
        }
        .checked();
        assert_eq!(colors.foreground.as_deref(), Some("rgb:ffff/ffff/ffff"));
        assert_eq!(colors.background, None);
    }

    fn status(state: Program, kind: Option<&str>) -> Option<Option<ProgramStatus>> {
        Some(Some(ProgramStatus {
            state,
            kind: kind.map(str::to_owned),
        }))
    }

    fn report(body: &str) -> Vec<u8> {
        format!("\x1b]7501;{body}\x1b\\").into_bytes()
    }

    /// The status after `bodies`, each its own report.
    fn after(bodies: &[&str]) -> Option<(Program, Option<String>)> {
        let mut tui = Emulation::new(Scheme::Light);
        let mut last = None;
        for body in bodies {
            assert_eq!(tui.route(&report(body)), (vec![], vec![]), "{body}");
            if let Some(status) = tui.take_program() {
                last = status;
            }
        }
        last.map(|s| (s.state, s.kind))
    }

    #[test]
    fn a_program_status_report_is_read_and_kept_from_the_viewer() {
        let mut tui = Emulation::new(Scheme::Light);
        let (answer, display) = tui.route(b"a\x1b]7501;state=working\x07b");
        assert_eq!((answer, display), (vec![], b"ab".to_vec()));
        assert_eq!(tui.take_program(), status(Program::Working, None));
        assert_eq!(tui.take_program(), None, "taken once");
        let (_, display) = tui.route(b"\x1b]7501;state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQsIDEgdG8gY2hhbmdlLCAwIHRvIGRlc3Ryb3k/\x1b\\c");
        assert_eq!(display, b"c");
        assert_eq!(
            tui.take_program(),
            status(Program::Blocked, Some("permission"))
        );
    }

    #[test]
    fn reports_follow_the_grammar() {
        for (body, state, kind) in [
            ("state=idle", Program::Idle, None),
            ("state=done:msg=", Program::Done, None),
            ("state=error:kind=auth", Program::Error, None),
            ("kind=auth:state=blocked", Program::Blocked, Some("auth")),
            ("state=blocked:kind=Question", Program::Blocked, None),
            ("state=blocked:kind=later", Program::Blocked, None),
            (
                " state = blocked : kind = question ",
                Program::Blocked,
                Some("question"),
            ),
            // Unknown keys and malformed pairs are skipped.
            ("future=x:state=working", Program::Working, None),
            (
                "junk:=x:State=idle:a;b=c:state=working::",
                Program::Working,
                None,
            ),
            ("state=working:progress=900", Program::Working, None),
            ("state=working:app=a/b", Program::Working, None),
            // The last value wins, but a malformed pair is no value.
            ("state=idle:state=working", Program::Working, None),
            ("state=working:state=id le", Program::Working, None),
            // Unpadded text, and text outside ASCII.
            ("state=working:msg=aGk", Program::Working, None),
            ("state=working:title=w6k=", Program::Working, None),
        ] {
            assert_eq!(
                after(&[body]),
                Some((state, kind.map(str::to_owned))),
                "{body}"
            );
        }
    }

    #[test]
    fn an_invalid_report_changes_nothing_and_is_consumed() {
        let long = |key: &str, n| format!("state=idle:{key}={}", "A".repeat(n));
        for body in [
            String::new(),
            "working".into(),
            "blocked;kind=permission;message=old format".into(),
            "kind=permission".into(),
            "state=".into(),
            "state=sleeping".into(),
            "state=Idle".into(),
            // Bad base64: length, padding, alphabet.
            "state=idle:msg=aGkab".into(),
            "state=idle:msg=aGk==".into(),
            "state=idle:msg=a_k=".into(),
            "state=idle:msg=a=Gk".into(),
            // Not UTF-8, a newline, DEL and a C1 control.
            "state=idle:msg=/w==".into(),
            "state=idle:msg=YQpi".into(),
            "state=idle:title=fw==".into(),
            "state=idle:title=woU=".into(),
            // Every occurrence is checked, whichever wins.
            "msg=/w==:state=idle:msg=aGk=".into(),
            "state=idle:id=".into(),
            "state=idle:id=a//b".into(),
            "state=idle:id=a=b".into(),
            "state=idle:id=a/b/c/d/e/f/g/h/i".into(),
            long("id", 33),
            long("app", 33),
            long("title", 260),
            long("msg", 2736),
            // 2732 digits fit, but decode to 2049 bytes.
            long("msg", 2732),
            format!("state=idle:{}=x", "k".repeat(17)),
        ] {
            assert_eq!(
                after(&["state=blocked:kind=auth", &body]),
                Some((Program::Blocked, Some("auth".into()))),
                "{body}"
            );
            // Hints still count.
            let mut tui = Emulation::new(Scheme::Light);
            tui.route(&report(&body));
            assert_eq!(tui.take_program(), None, "{body}");
            tui.route(b"\x1b]9;4;3\x07");
            assert_eq!(tui.take_program(), status(Program::Working, None), "{body}");
            tui.route(b"\x1b]133;D;1\x07");
            assert_eq!(tui.take_program(), status(Program::Error, None), "{body}");
        }
        let limit = format!("state=idle:id={}", vec!["a".repeat(15); 8].join("/"));
        assert_eq!(after(&[&limit]), Some((Program::Idle, None)));
        // "MDAw" repeated: 2048 bytes in 2731 digits, and 192 in 256.
        let full = |n: usize| "MDAw".repeat(n / 4 + 1)[..n].to_owned();
        let largest = format!("state=idle:msg={}:title={}", full(2731), full(256));
        assert_eq!(after(&[&largest]), Some((Program::Idle, None)));
    }

    #[test]
    fn the_support_query_is_answered_with_and_without_a_viewer() {
        let support =
            "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";
        let mut tui = Emulation::new(Scheme::Light);
        for attached in [false, true] {
            if attached {
                tui.viewer(Colors {
                    device_attributes: true,
                    ..Colors::default()
                });
                tui.attach();
            }
            for end in ["\x07", "\x1b\\"] {
                let query = format!("\x1b]7501;?{end}");
                for split in 1..=query.len() {
                    let (mut answer, mut display) = tui.route(&query.as_bytes()[..split]);
                    let rest = tui.route(&query.as_bytes()[split..]);
                    answer.extend(rest.0);
                    display.extend(rest.1);
                    assert_eq!(answer, format!("{support}{end}").into_bytes());
                    assert!(display.is_empty());
                }
            }
            assert_eq!(tui.take_program(), None);
        }
        // The answer precedes the device attributes that close the probe.
        let mut tui = Emulation::new(Scheme::Light);
        assert_eq!(
            tui.output(b"\x1b]7501;?\x07\x1b[c"),
            [support.as_bytes(), b"\x07", DEVICE_ATTRIBUTES].concat()
        );
        tui.route(b"\x1b]9;4;3\x07");
        assert_eq!(tui.take_program(), status(Program::Working, None));
        // A reply that comes back is neither a report nor a query.
        assert_eq!(
            tui.route(format!("{support}\x07").as_bytes()),
            (vec![], vec![])
        );
        assert_eq!(tui.take_program(), None);
    }

    #[test]
    fn a_program_status_report_split_across_reads_is_still_read() {
        let body = b"x\x1b]7501;state=blocked:kind=question:msg=V2hpY2ggYnJhbmNoPw==\x1b\\after";
        for split in 1..body.len() {
            let mut tui = Emulation::new(Scheme::Light);
            let (_, first) = tui.route(&body[..split]);
            let (_, second) = tui.route(&body[split..]);
            assert_eq!([first, second].concat(), b"xafter", "split at {split}");
            assert_eq!(
                tui.take_program(),
                status(Program::Blocked, Some("question")),
                "split at {split}"
            );
        }
        let mut tui = Emulation::new(Scheme::Light);
        let display: Vec<u8> = body.iter().flat_map(|b| tui.route(&[*b]).1).collect();
        assert_eq!(display, b"xafter");
        assert_eq!(
            tui.take_program(),
            status(Program::Blocked, Some("question"))
        );
    }

    #[test]
    fn an_overlong_or_cancelled_report_is_dropped_without_a_trace() {
        // The whole sequence may take 4096 bytes, terminator included.
        for (end, extra) in [
            ("\x07", 0),
            ("\x1b\\", 0),
            ("\x07", 1),
            ("\x1b\\", 1),
            ("\x07", 9000),
        ] {
            let head = "\x1b]7501;state=working:";
            let pad = 4096 - head.len() - end.len() + extra;
            let long = format!("{head}{}{end}after", "x".repeat(pad));
            for chunk in [1, 7, 4095, 4096, 4097, long.len()] {
                let mut tui = Emulation::new(Scheme::Light);
                let display: Vec<u8> = long
                    .as_bytes()
                    .chunks(chunk)
                    .flat_map(|c| tui.route(c).1)
                    .collect();
                assert_eq!(display, b"after", "{extra} over, by {chunk}");
                let expected = (extra == 0)
                    .then(|| status(Program::Working, None))
                    .flatten();
                assert_eq!(tui.take_program(), expected, "{extra} over, by {chunk}");
                tui.route(b"\x1b]7501;state=idle\x07");
                assert_eq!(tui.take_program(), status(Program::Idle, None));
            }
        }
        // An ESC that is not ST starts the next sequence. CAN and SUB end it.
        for (cancelled, display) in [
            (&b"\x1b]7501;state=working\x1b[0mz"[..], &b"\x1b[0mz"[..]),
            (b"\x1b]7501;state=working\x18z", b"z"),
            (b"\x1b]7501;state=working\x1az", b"z"),
        ] {
            let mut tui = Emulation::new(Scheme::Light);
            assert_eq!(tui.route(cancelled).1, display);
            assert_eq!(tui.take_program(), None);
        }
    }

    #[test]
    fn a_child_never_hides_behind_an_idle_root() {
        use Program::*;
        let is = |bodies: &[&str], state, kind: Option<&str>| {
            assert_eq!(
                after(bodies),
                Some((state, kind.map(str::to_owned))),
                "{bodies:?}"
            );
        };
        let child = "state=blocked:kind=permission:id=a";
        is(&["state=idle", child], Blocked, Some("permission"));
        is(&[child, "state=idle"], Blocked, Some("permission"));
        is(&["state=working", child], Blocked, Some("permission"));
        is(&["state=idle", "state=working:id=a"], Working, None);
        // The root's kind first, then the latest child's.
        is(&["state=blocked:kind=auth", child], Blocked, Some("auth"));
        is(
            &[child, "state=blocked:kind=question:id=b"],
            Blocked,
            Some("question"),
        );
        // Once no child is busy, the root speaks for the program.
        is(&["state=idle", child, "state=error:id=a"], Idle, None);
        is(&["state=idle", child, "state=clear:id=a"], Idle, None);
        // Without a root: error, done, idle.
        is(
            &["state=error:id=a", "state=done:id=b", "state=idle:id=c"],
            Error,
            None,
        );
        is(&["state=done:id=b", "state=idle:id=c"], Done, None);
        is(&["state=idle:id=c"], Idle, None);
        // A report replaces its record, kind included.
        is(&["state=blocked:kind=auth", "state=blocked"], Blocked, None);
        // A malformed id must not reach the root record.
        is(&["state=working", "state=idle:id=a//b"], Working, None);
    }

    #[test]
    fn clearing_removes_a_record_and_all_beneath_it() {
        let build = [
            "state=idle",
            "state=working:id=build/test/one",
            "state=clear:id=build",
        ];
        assert_eq!(after(&build), Some((Program::Idle, None)));
        let other = ["state=working:id=builder", "state=clear:id=build"];
        assert_eq!(after(&other), Some((Program::Working, None)));
        assert_eq!(
            after(&["state=working:id=a", "state=blocked", "state=clear"]),
            None
        );
    }

    #[test]
    fn a_new_record_past_the_cap_replaces_the_least_recently_updated() {
        let mut tui = Emulation::new(Scheme::Light);
        tui.route(&report("state=blocked:id=old"));
        for n in 0..255 {
            tui.route(&report(&format!("state=idle:id=n{n}")));
        }
        assert_eq!(tui.take_program(), status(Program::Blocked, None));
        // Updated in place: nothing is removed.
        tui.route(&report("state=working:id=old"));
        assert_eq!(tui.take_program(), status(Program::Working, None));
        for n in 255..510 {
            tui.route(&report(&format!("state=idle:id=n{n}")));
        }
        assert_eq!(tui.take_program(), status(Program::Working, None));
        tui.route(&report("state=idle:id=last"));
        assert_eq!(tui.take_program(), status(Program::Idle, None));
    }

    #[test]
    fn only_results_outlive_the_program() {
        type End = fn(&mut Emulation);
        let prompt: End = |tui| assert_eq!(tui.route(b"\x1b]133;A\x07").1, b"\x1b]133;A\x07");
        for end in [prompt, Emulation::program_exited] {
            for (bodies, left) in [
                (&["state=working"][..], Some(None)),
                (&["state=blocked:kind=auth"], Some(None)),
                (&["state=idle"], Some(None)),
                (&["state=done"], None),
                (&["state=error"], None),
                (
                    &["state=done:id=a", "state=working"],
                    status(Program::Done, None),
                ),
            ] {
                let mut tui = Emulation::new(Scheme::Light);
                bodies.iter().for_each(|body| {
                    tui.route(&report(body));
                });
                tui.take_program();
                end(&mut tui);
                assert_eq!(tui.take_program(), left, "{bodies:?}");
            }
            // Hints too.
            let mut tui = Emulation::new(Scheme::Light);
            tui.route(b"\x1b]9;4;3\x07");
            tui.take_program();
            end(&mut tui);
            assert_eq!(tui.take_program(), Some(None));
        }
    }

    #[test]
    fn a_full_reset_forgets_reports_but_other_resets_and_screens_do_not() {
        let mut tui = Emulation::new(Scheme::Light);
        tui.route(&report("state=error"));
        tui.take_program();
        tui.route(b"\x1b[!p\x1b[?1049h\x1b[?1049l");
        assert_eq!(tui.take_program(), None);
        assert_eq!(tui.route(b"\x1bc").1, b"\x1bc");
        assert_eq!(tui.take_program(), Some(None));
        tui.route(b"\x1b]9;4;3\x07");
        assert_eq!(tui.take_program(), status(Program::Working, None));
    }

    #[test]
    fn the_next_command_is_not_hidden_by_the_last_result() {
        let mut tui = Emulation::new(Scheme::Light);
        tui.route(b"\x1b]133;C\x07");
        tui.route(&report("state=done"));
        tui.route(b"\x1b]133;D;0\x07\x1b]133;A\x07");
        assert_eq!(tui.take_program(), status(Program::Done, None));
        tui.route(b"\x1b]133;C\x07");
        assert_eq!(tui.take_program(), status(Program::Working, None));
        // Progress stays off until a full reset, as the protocol asks.
        tui.route(b"\x1b]9;4;2\x07");
        assert_eq!(tui.take_program(), None);
        tui.route(&report("state=blocked"));
        assert_eq!(tui.take_program(), status(Program::Blocked, None));
        tui.route(b"\x1b]133;D;0\x07");
        assert_eq!(
            tui.take_program(),
            None,
            "the report wins within its command"
        );
    }

    #[test]
    fn progress_is_a_hint_until_the_program_reports_its_status() {
        let mut tui = Emulation::new(Scheme::Light);
        // The viewer's terminal still gets it, to draw.
        let (_, display) = tui.route(b"\x1b]9;4;1;40\x07");
        assert_eq!(display, b"\x1b]9;4;1;40\x07");
        assert_eq!(tui.take_program(), status(Program::Working, None));
        tui.route(b"\x1b]9;4;3\x1b\\");
        assert_eq!(tui.take_program(), status(Program::Working, None));
        tui.route(b"\x1b]9;4;2;100\x07");
        assert_eq!(tui.take_program(), status(Program::Error, None));
        tui.route(b"\x1b]9;4;0\x07");
        assert_eq!(tui.take_program(), Some(None), "withdrawn");
        // Paused is no state, nor is a plain notification.
        tui.route(b"\x1b]9;4;4;50\x07\x1b]9;hello\x07");
        assert_eq!(tui.take_program(), None);
        // Split, too.
        tui.route(b"\x1b]9;4");
        tui.route(b";1;5\x07");
        assert_eq!(tui.take_program(), status(Program::Working, None));

        tui.route(b"\x1b]7501;state=idle\x07");
        assert_eq!(tui.take_program(), status(Program::Idle, None));
        let (_, display) = tui.route(b"\x1b]9;4;1;40\x07");
        assert_eq!(display, b"\x1b]9;4;1;40\x07");
        assert_eq!(tui.take_program(), None, "the structured report wins");
    }

    #[test]
    fn shell_integration_marks_are_hints_too() {
        let mut tui = Emulation::new(Scheme::Light);
        // Prompt and input marks say nothing; they still reach the viewer.
        let (_, display) = tui.route(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(display, b"\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(tui.take_program(), None);
        tui.route(b"\x1b]133;C\x1b\\");
        assert_eq!(tui.take_program(), status(Program::Working, None));
        tui.route(b"\x1b]133;D;0\x07");
        assert_eq!(tui.take_program(), status(Program::Done, None));
        tui.route(b"\x1b]133;D\x07");
        assert_eq!(tui.take_program(), status(Program::Done, None));
        tui.route(b"\x1b]133;D;127;aid=1\x07");
        assert_eq!(tui.take_program(), status(Program::Error, None));
        tui.route(b"\x1b]7501;state=working\x07");
        tui.take_program();
        tui.route(b"\x1b]133;D;1\x07");
        assert_eq!(tui.take_program(), None, "the structured report wins");
    }

    #[test]
    fn a_tui_may_set_the_clipboard_but_never_read_it() {
        let mut tui = Emulation::new(Scheme::Light);
        for read in [
            &b"\x1b]52;c;?\x07"[..],
            b"\x1b]52;;?\x1b\\",
            b"\x1b]52;p;?\x07",
        ] {
            let (answer, display) = tui.route(read);
            assert!(answer.is_empty() && display.is_empty(), "{read:?}");
        }
        // Split across reads, too.
        assert!(tui.route(b"x\x1b]52;c").1 == b"x");
        assert!(tui.route(b";?\x07y").1 == b"y");
        let write = b"\x1b]52;c;aGVsbG8=\x07";
        assert_eq!(tui.route(write).1, write);
    }
}
