//! Pure transitions. The host must atomically compare and persist the fence
//! and operation ID before any send. A copied struct is not a distributed lock.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fence {
    pub target: Target,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    Idle,
    HistoryPending,
    HistoryUnknown,
    /// A later item arrived before a missing predecessor. Archive this
    /// receipt and reconcile placement before binding a new generation.
    HistoryGap,
    ReadyForTurn,
    TurnPending,
    TurnUnknown,
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Stale,
    Busy,
    Duplicate,
    Invalid,
    Exhausted,
}

/// Evidence must refer to the fenced attempt. Never infer it from a read
/// cursor, queue acceptance, a missing message or a compacted snapshot.
pub enum Evidence<'a> {
    /// Positive acknowledgement of every selected native history item.
    Injected,
    /// Newly acknowledged keys in delivery order. Only a prefix permits
    /// continued use of this append-only destination.
    Partial(&'a [Key]),
    /// Positive proof the remaining history was not consumed. Replan.
    HistoryRefused,
    /// Persist this transition before sending the separately bound prompt.
    BeginTurn,
    /// Positive proof of non-consumption. Allows an explicit new attempt.
    TurnRefused,
    /// Confirmed provider acceptance, including all inline context.
    Accepted,
    Finished(Outcome),
    /// Timeout, missing ACK, or recovery of an in-flight operation.
    Lost,
}

/// One authenticated host record per exact native target. Archive old
/// generations. The host also fences logical turn IDs across all targets.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    schema: ReceiptSchema,
    fence: Fence,
    coverage: Coverage,
    stage: Stage,
    operation: Option<Id>,
    // Prior drafts serialized a sorted set. Never infer wire order from
    // that array, even for a partially confirmed delivery.
    #[serde(rename = "pending_in_wire_order")]
    pending: Vec<Key>,
    finished: BTreeMap<Id, Outcome>,
}
#[derive(Serialize, Deserialize)]
enum ReceiptSchema {
    V1,
}
impl Receipt {
    pub fn new(target: Target) -> Self {
        Self {
            schema: ReceiptSchema::V1,
            fence: Fence {
                target,
                sequence: 0,
            },
            coverage: Coverage::empty(target),
            stage: Stage::Idle,
            operation: None,
            pending: Vec::new(),
            finished: BTreeMap::new(),
        }
    }
    pub fn fence(&self) -> Fence {
        self.fence
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn operation(&self) -> Option<Id> {
        self.operation
    }
    pub fn outcome(&self, id: Id) -> Option<Outcome> {
        self.finished.get(&id).copied()
    }
    pub fn coverage(&self) -> &Coverage {
        &self.coverage
    }
    fn next(&self, expected: Fence) -> Result<Fence, Conflict> {
        if self.fence != expected || self.coverage.target() != expected.target {
            return Err(Conflict::Stale);
        }
        Ok(Fence {
            sequence: expected
                .sequence
                .checked_add(1)
                .ok_or(Conflict::Exhausted)?,
            ..expected
        })
    }
    /// Record exact items independently confirmed as native on this target.
    /// No compaction or cursor event should invoke this method.
    pub fn confirm_native(&mut self, expected: Fence, keys: &[Key]) -> Result<Fence, Conflict> {
        let next = self.next(expected)?;
        if self.stage != Stage::Idle {
            return Err(Conflict::Busy);
        }
        self.coverage.keys.extend(keys);
        self.coverage.sequence = next.sequence;
        self.fence = next;
        Ok(next)
    }
    /// Reserve an attempt. Persist the frozen payload (or its private digest)
    /// alongside this state. Send only after the host wins its durable CAS.
    /// This checks receipt freshness only. Bind an immutable attempt ID and
    /// revalidate authorization and the source snapshot before every send,
    /// including a separate BeginTurn after injection.
    pub fn begin(
        &mut self,
        expected: Fence,
        operation: Id,
        plan: &Selection,
    ) -> Result<Fence, Conflict> {
        let next = self.next(expected)?;
        if self.stage != Stage::Idle {
            return Err(Conflict::Busy);
        }
        if self.finished.contains_key(&operation) {
            return Err(Conflict::Duplicate);
        }
        if plan.sequence != expected.sequence
            || plan.target != expected.target
            || plan.selected.iter().any(|k| self.coverage.contains(*k))
        {
            return Err(Conflict::Stale);
        }
        self.operation = Some(operation);
        self.pending.clone_from(&plan.selected);
        self.stage = if plan.channel == Channel::Native && !self.pending.is_empty() {
            Stage::HistoryPending
        } else {
            Stage::TurnPending
        };
        self.coverage.sequence = next.sequence;
        self.fence = next;
        Ok(next)
    }
    pub fn advance(&mut self, expected: Fence, evidence: Evidence<'_>) -> Result<Fence, Conflict> {
        use Evidence::*;
        use Stage::*;
        let next = self.next(expected)?;
        let op = self.operation.ok_or(Conflict::Invalid)?;
        self.stage = match (self.stage, evidence) {
            (HistoryPending | HistoryUnknown, Injected) => {
                self.coverage.keys.extend(std::mem::take(&mut self.pending));
                ReadyForTurn
            }
            (HistoryPending | HistoryUnknown, Partial(keys)) => {
                let acknowledged: BTreeSet<_> = keys.iter().copied().collect();
                if keys.is_empty()
                    || keys.len() != acknowledged.len()
                    || self
                        .pending
                        .iter()
                        .filter(|k| acknowledged.contains(k))
                        .count()
                        != keys.len()
                {
                    return Err(Conflict::Invalid);
                }
                let prefix = self.pending.starts_with(keys);
                self.pending.retain(|k| !acknowledged.contains(k));
                self.coverage.keys.extend(acknowledged);
                if !prefix {
                    HistoryGap
                } else if self.pending.is_empty() {
                    ReadyForTurn
                } else {
                    HistoryUnknown
                }
            }
            (HistoryPending | HistoryUnknown, HistoryRefused)
            | (TurnPending | TurnUnknown | ReadyForTurn, TurnRefused) => Idle,
            (ReadyForTurn, BeginTurn) => TurnPending,
            (TurnPending | TurnUnknown, Accepted) => {
                self.coverage.keys.extend(std::mem::take(&mut self.pending));
                Running
            }
            (Running, Finished(outcome)) => {
                self.finished.insert(op, outcome);
                Idle
            }
            (HistoryPending, Lost) => HistoryUnknown,
            (TurnPending, Lost) => TurnUnknown,
            _ => return Err(Conflict::Invalid),
        };
        if self.stage == Idle {
            self.pending.clear();
            self.operation = None
        }
        self.coverage.sequence = next.sequence;
        self.fence = next;
        Ok(next)
    }
}
