//! Bounded, replayable aggregation of primary-session observations.
use super::*;
use std::collections::VecDeque;

#[derive(Default, Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Volume {
    pub user: u64,
    pub assistant: u64,
    pub injected: u64,
    pub system: u64,
    pub summaries: u64,
    pub arguments: u64,
    pub results: u64,
    pub unknown: u64,
    pub missing: u64,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Boundary {
    pub kind: CompactionKind,
    pub position: u64,
    pub before: Option<u64>,
    pub after: Option<u64>,
    pub previous_peak: Option<u64>,
}

#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContextSnapshot {
    pub pending: bool,
    pub last_snapshot: Option<TokenUsage>,
    pub order_uncertain: bool,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub last_activity: Option<String>,
    pub context_window: Option<u64>,
    pub model_changes: u64,
    pub window_changes: u64,
    /// Latest runtime-reported cumulative counters, if any.
    pub reported: Option<TokenUsage>,
    pub counter_resets: u64,
    pub turns: u64,
    pub tool_calls: u64,
    pub tool_results: u64,
    pub failed_results: u64,
    pub volume: Volume,
    pub diagnostics: u64,
    pub excluded: u64,
    pub usage: UsageSummary,
    checkpoint: UsageSummary,
    recent: VecDeque<Observation>,
}
impl std::ops::Deref for ContextSnapshot {
    type Target = UsageSummary;
    fn deref(&self) -> &UsageSummary {
        &self.usage
    }
}
#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct UsageSummary {
    pub last_request: Option<TokenUsage>,
    pub peak_input: Option<u64>,
    pub requests: u64,
    /// Totals of available fields only. Missing components make coverage partial.
    pub recorded: TokenUsage,
    pub incomplete_requests: u64,
    pub overflow: bool,
    pub compactions: u64,
    pub micro_compactions: u64,
    pub last_compaction: Option<Boundary>,
    pub segment_peak: Option<u64>,
    pub since_compaction: u64,
    pub last_growth: Option<i128>,
    first_input: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Observation {
    Request(Option<String>, TokenUsage),
    Boundary(CompactionKind, u64),
}
impl TokenUsage {
    fn combine(&mut self, next: Self, add: bool) -> bool {
        let mut overflow = false;
        for (field, value) in [
            (&mut self.input, next.input),
            (&mut self.output, next.output),
            (&mut self.reasoning, next.reasoning),
            (&mut self.cached, next.cached),
            (&mut self.creation, next.creation),
            (&mut self.visible, next.visible),
            (&mut self.uncached, next.uncached),
            (&mut self.total, next.total),
        ] {
            if let Some(value) = value {
                *field = if add {
                    field.unwrap_or(0).checked_add(value).or_else(|| {
                        overflow = true;
                        Some(u64::MAX)
                    })
                } else {
                    Some(value)
                };
            }
        }
        overflow
    }
}
impl UsageSummary {
    pub fn cache_ratio(&self) -> Option<f64> {
        let last = self.last_request?;
        let input = last.input?;
        let hits = last.cached?;
        (input > 0 && hits <= input).then(|| hits as f64 / input as f64)
    }
    pub fn segment_growth(&self) -> Option<i128> {
        Some(i128::from(self.last_request?.input?) - i128::from(self.first_input?))
    }
    fn fold(&mut self, observation: &Observation) {
        match *observation {
            Observation::Request(_, usage) => {
                self.requests += 1;
                if usage.input.is_none() || usage.output.is_none() {
                    self.incomplete_requests += 1;
                }
                self.overflow |= self.recorded.combine(usage, true);
                self.last_growth = self
                    .last_request
                    .and_then(|u| u.input)
                    .zip(usage.input)
                    .map(|(a, b)| i128::from(b) - i128::from(a));
                self.last_request = Some(usage);
                self.peak_input = self.peak_input.max(usage.input);
                self.segment_peak = self.segment_peak.max(usage.input);
                if self.since_compaction == 0 {
                    self.first_input = usage.input;
                    if let Some(c) = self.last_compaction.as_mut() {
                        c.after = usage.input;
                    }
                }
                self.since_compaction += 1;
            }
            Observation::Boundary(kind, position) => {
                if kind == CompactionKind::Micro {
                    self.micro_compactions += 1;
                } else if kind != CompactionKind::Unknown {
                    self.compactions += 1;
                }
                self.last_compaction = Some(Boundary {
                    kind,
                    position,
                    before: self.last_request.and_then(|u| u.input),
                    after: None,
                    previous_peak: self.segment_peak,
                });
                self.since_compaction = 0;
                self.first_input = None;
                self.segment_peak = None;
            }
        }
    }
}
impl ContextSnapshot {
    // Keep the prefix folded. Replay at most 256 observations on a streaming correction.
    fn push(&mut self, item: Observation, runtime: Runtime) -> bool {
        let fresh = self.update(item, runtime);
        if self.order_uncertain
            && let Some(b) = self.usage.last_compaction.as_mut()
        {
            b.before = None;
            b.after = None;
            b.previous_peak = None;
        }
        fresh
    }
    fn update(&mut self, item: Observation, runtime: Runtime) -> bool {
        if let Observation::Request(Some(id), new) = &item
            && let Some(Observation::Request(_, saved)) = self
                .recent
                .iter_mut()
                .rev()
                .find(|r| matches!(r,Observation::Request(Some(old),_) if old==id))
        {
            let before = *saved;
            saved.combine(*new, false);
            // A Claude streaming correction can amend one component without
            // repeating the others. Recompute from the merged evidence.
            if runtime == Runtime::Claude
                && let (Some(raw), Some(create), Some(read)) =
                    (saved.uncached, saved.creation, saved.cached)
            {
                saved.input = raw.checked_add(create).and_then(|n| n.checked_add(read));
                if saved.input.is_none() {
                    self.diagnostics += 1;
                }
            }
            if before != *saved {
                self.usage = self.checkpoint.clone();
                for record in &self.recent {
                    self.usage.fold(record);
                }
            }
            return false;
        }
        if self.recent.len() >= 256
            && let Some(old) = self.recent.pop_front()
        {
            self.checkpoint.fold(&old);
        }
        self.usage.fold(&item);
        self.recent.push_back(item);
        true
    }

    /// Consume each committed event once in native order. Sidechains are excluded.
    pub fn observe(&mut self, event: &Event) {
        if event.sidechain {
            self.excluded += 1;
            return;
        }
        if let Some(id) = &event.session_id {
            self.session_id = Some(id.clone());
        }
        if event.kind == Kind::Usage
            && let Some(u) = event.usage
        {
            if event.runtime == Runtime::Agy && event.native_id.is_none() {
                self.order_uncertain = true;
            }
            if !self.push(
                Observation::Request(event.request_id.clone(), u),
                event.runtime,
            ) {
                return;
            }
        }
        if event.kind == Kind::Snapshot && event.usage.is_some() {
            self.last_snapshot = event.usage;
        }
        if let Some(at) = &event.timestamp {
            self.last_activity = Some(at.clone());
        }
        if let Some(m) = &event.model
            && self.model.as_ref() != Some(m)
        {
            if self.model.is_some() {
                self.model_changes += 1;
                self.context_window = None;
            }
            self.model = Some(m.clone());
        }
        if let Some(w) = event.context_window {
            if self.context_window.is_some_and(|old| old != w) {
                self.window_changes += 1;
            }
            self.context_window = Some(w);
        }
        if let Some(t) = event.cumulative {
            if let Some(old) = self.reported
                && [
                    (old.input, t.input),
                    (old.output, t.output),
                    (old.total, t.total),
                ]
                .iter()
                .any(|(a, b)| a.zip(*b).is_some_and(|(x, y)| x > y))
            {
                self.counter_resets += 1;
            }
            self.reported = Some(t);
        }
        let v = &mut self.volume;
        let size = match event.kind {
            Kind::Usage => return,
            Kind::Compaction(kind) => {
                self.push(Observation::Boundary(kind, event.position), event.runtime);
                return;
            }
            Kind::TurnStarted => {
                self.turns += 1;
                return;
            }
            Kind::ToolCall => {
                self.tool_calls += 1;
                &mut v.arguments
            }
            Kind::ToolResult => {
                self.tool_results += 1;
                if event.status == Some(Status::Failure) {
                    self.failed_results += 1;
                }
                &mut v.results
            }
            Kind::Message(role) => match role {
                Role::User => &mut v.user,
                Role::Assistant => &mut v.assistant,
                Role::System => &mut v.system,
                Role::Injected => &mut v.injected,
                Role::Summary => &mut v.summaries,
                Role::Unknown => &mut v.unknown,
            },
            Kind::Diagnostic(_) => {
                self.diagnostics += 1;
                &mut v.unknown
            }
            _ => return,
        };
        if let Some(n) = event.bytes {
            *size = size.saturating_add(n);
        } else {
            v.missing += 1;
        }
    }
}
