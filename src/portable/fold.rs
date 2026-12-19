use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Host evidence about the exact source position. Never derive this from prefixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapping {
    Original,
    /// Confirmed equivalent representation with the same logical key.
    Mirror,
    /// Host delivery manifest matched this copy. Keep the real prompt separately.
    Imported,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Inserted,
    Revised,
    Folded,
    Ignored,
    Quarantined,
}

/// Rebuildable index for one authorized branch. An ambiguous mapping blocks
/// the entire view until the host reauthorizes and rebuilds in a newer epoch.
pub struct HandoffIndex {
    scope: Scope,
    blocked: bool,
    interruptions: BTreeSet<u64>,
    by_order: BTreeMap<u64, Item>,
    ids: BTreeMap<Id, u64>,
    origins: BTreeMap<Origin, Option<Id>>,
    generations: BTreeMap<Id, u64>,
}

impl HandoffIndex {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            blocked: false,
            interruptions: BTreeSet::new(),
            by_order: BTreeMap::new(),
            ids: BTreeMap::new(),
            origins: BTreeMap::new(),
            generations: BTreeMap::new(),
        }
    }
    pub fn scope(&self) -> Scope {
        self.scope
    }
    /// Number of mapped slots. No reads are allowed while quarantined.
    pub fn slot_count(&self) -> Option<usize> {
        self.items().map(|i| i.len())
    }
    pub(crate) fn items(
        &self,
    ) -> Option<impl DoubleEndedIterator<Item = &Item> + ExactSizeIterator> {
        (!self.blocked).then(|| self.by_order.values())
    }
    pub(super) fn get(&self, key: Key) -> Option<&Item> {
        if self.blocked {
            return None;
        }
        self.by_order
            .get(self.ids.get(&key.id)?)
            .filter(|item| item.slot().key == key)
    }
    pub(super) fn interrupted(&self) -> impl Iterator<Item = &Item> {
        self.interruptions
            .iter()
            .rev()
            .filter_map(|order| self.by_order.get(order))
    }
    /// Call immediately on reader Reset, before rescanning. Discard old
    /// derived state even if the new epoch cannot be allocated.
    pub fn reset(&mut self) -> Option<Scope> {
        self.blocked = true;
        let epoch = self.scope.epoch.checked_add(1)?;
        *self = Self::new(Scope {
            epoch,
            ..self.scope
        });
        Some(self.scope)
    }
    fn valid_source(&mut self, origin: Origin) -> bool {
        *self
            .generations
            .entry(origin.source)
            .or_insert(origin.generation)
            == origin.generation
    }
    fn quarantine(&mut self) -> Change {
        self.blocked = true;
        Change::Quarantined
    }

    /// Apply in logical revision order. Mirrors follow their original.
    /// A correction to a previously visible record that is now excluded
    /// must be submitted as a newer Local tombstone or trigger a rebuild.
    pub fn apply(&mut self, item: Item, mapping: Mapping) -> Change {
        if self.blocked {
            return Change::Quarantined;
        }
        let slot = item.slot();
        if slot.scope != self.scope {
            return Change::Ignored;
        }
        if mapping == Mapping::Unknown {
            return self.quarantine();
        }
        let id = slot.key.id;
        let origin = item.origin();
        if !self.valid_source(origin) {
            return self.quarantine();
        }
        if mapping == Mapping::Imported {
            return if self.origins.entry(origin).or_insert(None).is_some() {
                self.quarantine()
            } else {
                Change::Ignored
            };
        }
        if self
            .origins
            .get(&origin)
            .is_some_and(|old| *old != Some(id))
            || self.ids.get(&id).is_some_and(|order| *order != slot.order)
        {
            return self.quarantine();
        }
        let change = if let Some(old) = self.by_order.get(&slot.order) {
            let prev = old.slot();
            if prev.key.id != id || prev.turn != slot.turn {
                return self.quarantine();
            }
            if prev.key.revision > slot.key.revision {
                return Change::Ignored;
            }
            if prev.key == slot.key {
                if old == &item {
                    return Change::Folded;
                }
                if mapping == Mapping::Mirror && prev == slot && old.body() == item.body() {
                    self.origins.insert(origin, Some(id));
                    return Change::Folded;
                }
                return self.quarantine();
            }
            if mapping == Mapping::Mirror {
                return self.quarantine();
            }
            Change::Revised
        } else {
            if mapping == Mapping::Mirror {
                return self.quarantine();
            }
            Change::Inserted
        };
        if slot.completion == Completion::Interrupted {
            self.interruptions.insert(slot.order);
        } else if change == Change::Revised {
            self.interruptions.remove(&slot.order);
        }
        self.ids.insert(id, slot.order);
        self.origins.insert(origin, Some(id));
        self.by_order.insert(slot.order, item);
        change
    }

    /// Bind an already session-scoped native observation to the host's
    /// selected main branch. Sidechains need a separate authorized view.
    /// For Claude use `observe_row` with every record at the same position.
    /// An isolated part of a multi-record Claude row quarantines the view.
    #[cfg(any(
        feature = "transcript-codex",
        feature = "transcript-claude",
        feature = "transcript-agy"
    ))]
    pub fn observe(
        &mut self,
        slot: Slot,
        source: Id,
        generation: u64,
        record: &crate::transcript::ContentRecord,
        mapping: Mapping,
    ) -> Change {
        self.observe_row(
            slot,
            source,
            generation,
            std::slice::from_ref(record),
            mapping,
        )
    }

    /// Observe one complete Claude source row in projection order. Group
    /// records from one scoped page by position before calling this method.
    /// Pass exactly one record for other runtimes. Never join sources.
    /// Use one logical slot and mapping for the entire row. An imported
    /// envelope needs a separate host record for any genuine prompt.
    #[cfg(any(
        feature = "transcript-codex",
        feature = "transcript-claude",
        feature = "transcript-agy"
    ))]
    pub fn observe_row(
        &mut self,
        slot: Slot,
        source: Id,
        generation: u64,
        records: &[crate::transcript::ContentRecord],
        mapping: Mapping,
    ) -> Change {
        use crate::transcript::{Block, ContentOrigin, Kind, Role, UserText, plain_user_text};
        if self.blocked {
            return Change::Quarantined;
        }
        if slot.scope != self.scope {
            return Change::Ignored;
        }
        let Some(record) = records.first() else {
            return self.quarantine();
        };
        let e = &record.event;
        #[cfg(feature = "transcript-claude")]
        let claude = e.runtime == crate::transcript::Runtime::Claude;
        #[cfg(not(feature = "transcript-claude"))]
        let claude = false;
        if !claude && records.len() != 1 {
            return self.quarantine();
        }
        #[cfg(feature = "transcript-claude")]
        if claude
            && (records.len() != usize::from(record.claude_row.0)
                || records.iter().enumerate().any(|(i, r)| {
                    r.event.runtime != e.runtime
                        || r.event.position != e.position
                        || r.event.index as usize != i
                        || r.event.session_id != e.session_id
                        || r.event.native_id != e.native_id
                        || r.event.sidechain != e.sidechain
                        || r.origin != record.origin
                        || r.claude_row != record.claude_row
                }))
        {
            return self.quarantine();
        }
        let origin = Origin {
            source,
            generation,
            position: e.position,
            index: e.index,
        };
        if mapping == Mapping::Unknown {
            return self.quarantine();
        }
        if mapping == Mapping::Imported {
            return self.apply(
                Item::V1 {
                    slot,
                    origin,
                    body: Body::Local(serde_json::Value::Null),
                },
                mapping,
            );
        }
        // Excluded rows also carry physical continuity evidence.
        if !self.valid_source(origin) {
            return self.quarantine();
        }
        let excluded = |this: &mut Self| {
            if this.ids.contains_key(&slot.key.id) || this.origins.contains_key(&origin) {
                this.quarantine()
            } else {
                Change::Ignored
            }
        };
        // A notification can repeat a response at another position. Only
        // canonical records are eligible, even with a permissive policy.
        let boundary = claude
            && record.origin == ContentOrigin::ClaudeSystem
            && matches!(e.kind, Kind::Compaction(_));
        if e.sidechain || (record.origin != ContentOrigin::Native && !boundary) {
            return excluded(self);
        }
        #[cfg(feature = "transcript-agy")]
        if record.agy_step_pending == Some(true) && slot.completion != Completion::Pending {
            return self.quarantine();
        }
        let body = match e.kind {
            Kind::Compaction(_) => Body::Compaction,
            Kind::Message(role @ (Role::User | Role::Assistant)) => {
                #[cfg(feature = "transcript-claude")]
                if claude && !record.claude_row.1 {
                    return excluded(self);
                }
                if records.iter().any(|r| r.event.kind != e.kind) {
                    return excluded(self);
                }
                let mut text = String::new();
                for block in records.iter().flat_map(|r| &r.blocks) {
                    match block {
                        Block::Text(t) => text.push_str(t),
                        Block::Stop(_) => {}
                        Block::WorkingDirectory(_) if claude => {}
                        _ => return excluded(self),
                    }
                }
                if text.trim().is_empty() {
                    return excluded(self);
                }
                if role == Role::User {
                    // The presentation helper stops at the first close. Do
                    // not expose any part of a nested or unbalanced reminder.
                    let mut inside = false;
                    for tag in text.split('<').skip(1) {
                        if tag.starts_with("system-reminder>") {
                            if inside {
                                return excluded(self);
                            }
                            inside = true;
                        } else if tag.starts_with("/system-reminder>") {
                            if !inside {
                                return excluded(self);
                            }
                            inside = false;
                        }
                    }
                    if inside {
                        return excluded(self);
                    }
                    let UserText::Prompt(prompt) = plain_user_text(&text) else {
                        return excluded(self);
                    };
                    Body::Visible(Speaker::User, prompt.into_owned())
                } else {
                    Body::Visible(Speaker::Assistant, text)
                }
            }
            _ => return excluded(self),
        };
        self.apply(Item::V1 { slot, origin, body }, mapping)
    }
}
