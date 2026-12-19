//! Host-authorized logical history. No transport, persistence or permission grants.
//! IDs are opaque host aliases. Never put paths, credentials or native IDs in them.
//! Treat serialized IR as sensitive. Only restore from authenticated host storage.
use serde::{Deserialize, Serialize};

/// Host-assigned identifiers, unique within the logical conversation.
pub type Id = u64;

/// Reset changes the epoch. Branches are explicit host-selected views.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Scope {
    pub conversation: Id,
    pub branch: Id,
    pub epoch: u64,
}

/// Physical evidence, independent of logical order and delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Origin {
    pub source: Id,
    pub generation: u64,
    pub position: u64,
    pub index: u32,
}

/// Revisions increase on any change, including interruption or redaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key {
    pub id: Id,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Completion {
    Pending,
    Completed,
    Interrupted,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speaker {
    User,
    Assistant,
}

/// Structured host data and compaction evidence never enter a payload.
/// Visible text is only a candidate for separate, target-specific authorization.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Body {
    Visible(Speaker, String),
    Local(serde_json::Value),
    Compaction,
}

/// Stable logical slot supplied by the host. One slot per logical item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub scope: Scope,
    pub key: Key,
    pub order: u64,
    pub turn: Id,
    pub completion: Completion,
}

/// Versioned storage boundary. Unknown versions fail to decode.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "version", deny_unknown_fields)]
pub enum Item {
    V1 {
        slot: Slot,
        origin: Origin,
        body: Body,
    },
}

impl Item {
    pub fn slot(&self) -> Slot {
        let Self::V1 { slot, .. } = self;
        *slot
    }
    pub fn origin(&self) -> Origin {
        let Self::V1 { origin, .. } = self;
        *origin
    }
    pub fn body(&self) -> &Body {
        let Self::V1 { body, .. } = self;
        body
    }
}
