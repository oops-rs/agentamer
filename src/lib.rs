#![cfg_attr(all(doctest, feature = "runtime"), doc = include_str!("../README.md"))]
//! Agent processes and their terminals. Callers own policy, credentials,
//! persistence and the choice of executable.
//!
//! Enable `test-support` only for non-production adapter tests. Cargo
//! feature unification exposes inspection helpers to the whole build.
#[cfg(windows)]
pub mod win;

#[cfg(feature = "process")]
pub mod process;
#[cfg(feature = "pty")]
pub mod pty;

#[cfg(feature = "terminal")]
pub mod terminal;

#[cfg(any(
    feature = "terminal",
    feature = "codex",
    feature = "claude",
    feature = "agy"
))]
mod scheme;

#[cfg(any(feature = "codex", feature = "claude", feature = "agy"))]
pub mod harness;

#[cfg(feature = "acp")]
pub mod acp;

#[cfg(any(
    feature = "transcript-codex",
    feature = "transcript-claude",
    feature = "transcript-agy"
))]
pub mod transcript;

#[cfg(any(
    feature = "acp",
    feature = "transcript-codex",
    feature = "transcript-claude"
))]
mod checked_json;

#[cfg(feature = "portable-transcript")]
pub mod portable;
