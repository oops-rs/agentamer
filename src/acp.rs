//! Terminal-free Agent Client Protocol v1 client.
//!
//! Adapted from senate-acp at 3f4867694738c580a0ffab9561d5f4d644155e98,
//! Copyright (c) 2026 Wendell Wang, MIT. See LICENSE.
//!
//! Use [Config::new] for a session without host filesystem or terminal services.
//! [spawn] starts a child process. [start] takes a caller-supplied transport.
//! [AcpEvent] is content-bearing. Use [AcpEvent::metadata] for observations.

pub mod client;
#[cfg(feature = "acp-test-support")]
pub mod fake;
mod fs;
pub mod permission;
pub mod protocol;
mod rpc;
mod terminal;

pub use client::{
    AcpHandle, Config, HostAction, HostDecision, HostRequest, SessionStart, Spawned, spawn, start,
};
pub use permission::{PermissionMode, Policy, Verdict};
pub use protocol::*;
