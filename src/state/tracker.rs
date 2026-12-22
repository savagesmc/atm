use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::mem;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::detector::parsers::strip_ansi_lines;
use crate::detector::summary::extract_done_outcome_summary;
use crate::model::{
    AgentKind, AgentState, DetectionResult, DetectionSource, HostProbeResult, PaneKey, RawPane,
    TrackedPane, WaitKind,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StateEvent {
    BecameDone {
        key: PaneKey,
        agent: AgentKind,
        detail: Option<String>,
    },
    BecameWaiting {
        key: PaneKey,
        agent: AgentKind,
        kind: WaitKind,
        detail: Option<String>,
    },
    BecameError {
        key: PaneKey,
        agent: AgentKind,
        detail: Option<String>,
    },
    PaneRemoved {
        key: PaneKey,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DoneFingerprint {
    source: DetectionSource,
    hook_ts: Option<i64>,
    detail: Option<String>,
}

#[derive(Debug, Default, Clone)]
struct PaneMeta {
    last_content_hash: Option<u64>,
    quiet_since: Option<DateTime<Utc>>,
    acked_done: Option<DoneFingerprint>,
}

#[derive(Debug)]
pub struct StateTracker {
    panes: HashMap<PaneKey, TrackedPane>,
    meta: HashMap<PaneKey, PaneMeta>,
    working_hysteresis_ms: u64,
}

impl StateTracker {
    pub fn new(working_hysteresis_ms: u64) -> Self {
        Self {
            panes: HashMap::new(),
            meta: HashMap::new(),
            working_hysteresis_ms,
        }
    }

    pub fn update_host(
        &mut self,
        probe: &HostProbeResult,
        detections: Vec<(RawPane, DetectionResult)>,
    ) -> Vec<StateEvent> {
        let now = probe.probed_at;
        let mut events = Vec::new();
        let mut seen_keys = HashSet::with_capacity(detections.len());

        for (raw, detection) in detections {
            let key = PaneKey::new(probe.host.clone(), raw.pane_id.clone());
            seen_keys.insert(key.clone());

            let content_hash = raw.captured_ansi.as_deref().map(hash_str);
            let prev_tracked = self.panes.get(&key).cloned();
            let meta = self.meta.entry(key.clone()).or_default();

            let working_hysteresis_ms = self.working_hysteresis_ms;
            let (effective_state, effective_source, effective_reason, unacked_done) =
                resolve_transition(
                    working_hysteresis_ms,
                    prev_tracked.as_ref(),
                    meta,
                    &raw,
                    &detection,
                    content_hash,
                    now,
                );

            meta.last_content_hash = content_hash;

            let state_changed = prev_tracked.as_ref().is_none_or(|prev| {
                mem::discriminant(&prev.state) != mem::discriminant(&effective_state)
            });

            let state_since = if state_changed {
                now
            } else {
                prev_tracked.as_ref().map(|p| p.state_since).unwrap_or(now)
            };

            let prev_state = prev_tracked.as_ref().map(|p| &p.state);
            emit_transition_event(
                &mut events,
                &key,
                &detection.agent,
                prev_state,
                &effective_state,
            );

            self.panes.insert(
                key.clone(),
                TrackedPane {
                    key,
                    raw,
                    agent: detection.agent,
                    state: effective_state,
                    source: effective_source,
                    reason: effective_reason,
                    tokens: detection.tokens,
                    state_since,
                    unacked_done,
                    last_seen: now,
                },
            );
        }

        let removed_keys: Vec<PaneKey> = self
            .panes
            .keys()
            .filter(|k| k.host == probe.host && !seen_keys.contains(*k))
            .cloned()
            .collect();

        for key in removed_keys {
            self.panes.remove(&key);
            self.meta.remove(&key);
            events.push(StateEvent::PaneRemoved { key });
        }

        events
    }

    pub fn acknowledge(&mut self, key: &PaneKey) {
        let Some(tracked) = self.panes.get_mut(key) else {
            return;
        };
        if !tracked.unacked_done && !tracked.state.is_done() {
            return;
        }
        if let Some(fp) = done_fingerprint(tracked.source, &tracked.raw, &tracked.state) {
            self.meta.entry(key.clone()).or_default().acked_done = Some(fp);
        }
        tracked.unacked_done = false;
        if tracked.state.is_done() {
            tracked.state = AgentState::Idle;
            tracked.state_since = Utc::now();
        }
    }

    pub fn remove_host(&mut self, host: &str) -> Vec<StateEvent> {
        let removed_keys: Vec<PaneKey> = self
            .panes
            .keys()
            .filter(|k| k.host == host)
            .cloned()
            .collect();

        let mut events = Vec::with_capacity(removed_keys.len());
        for key in removed_keys {
            self.panes.remove(&key);
            self.meta.remove(&key);
            events.push(StateEvent::PaneRemoved { key });
        }
        events
    }

    pub fn get(&self, key: &PaneKey) -> Option<&TrackedPane> {
        self.panes.get(key)
    }

    pub fn panes(&self) -> Vec<&TrackedPane> {
        let mut items: Vec<&TrackedPane> = self.panes.values().collect();
        items.sort_by(|a, b| {
            a.state
                .urgency_rank()
                .cmp(&b.state.urgency_rank())
                .then_with(|| a.key.host.cmp(&b.key.host))
                .then_with(|| a.key.pane_id.cmp(&b.key.pane_id))
        });
        items
    }

    pub fn known_pane_ids_for_host(&self, host: &str) -> Vec<String> {
        self.panes
            .keys()
            .filter(|k| k.host == host)
            .map(|k| k.pane_id.clone())
            .collect()
    }
}

fn done_fingerprint(
    source: DetectionSource,
    raw: &RawPane,
    state: &AgentState,
) -> Option<DoneFingerprint> {
    if source == DetectionSource::Heuristic || !state.is_done() {
        return None;
    }
    Some(DoneFingerprint {
        source,
        hook_ts: raw.hook_ts,
        detail: state.detail().map(ToString::to_string),
    })
}

fn resolve_transition(
    working_hysteresis_ms: u64,
    prev: Option<&TrackedPane>,
    meta: &mut PaneMeta,
    raw: &RawPane,
    detection: &DetectionResult,
    content_hash: Option<u64>,
    now: DateTime<Utc>,
) -> (AgentState, DetectionSource, String, bool) {
    let is_heuristic = detection.source == DetectionSource::Heuristic;

    if !is_heuristic {
        meta.quiet_since = None;
        match &detection.state {
            AgentState::Done { .. } => {
                let current_fp = done_fingerprint(detection.source, raw, &detection.state);
                if current_fp.is_some() && meta.acked_done == current_fp {
                    return (
                        AgentState::Idle,
                        detection.source,
                        format!("{} (acknowledged)", detection.reason),
                        false,
                    );
                }

                meta.acked_done = None;
                let unacked = prev
                    .map(|p| {
                        if p.state.is_done() {
                            p.unacked_done
                        } else {
                            true
                        }
                    })
                    .unwrap_or(true);
                return (
                    detection.state.clone(),
                    detection.source,
                    detection.reason.clone(),
                    unacked,
                );
            }
            _ => {
                meta.acked_done = None;
                return (
                    detection.state.clone(),
                    detection.source,
                    detection.reason.clone(),
                    false,
                );
            }
        }
    }

    meta.acked_done = None;

    // Heuristic transitions with anti-flicker hysteresis on Working -> Idle.
    match &detection.state {
        AgentState::Working { .. } => {
            meta.quiet_since = None;
            (
                detection.state.clone(),
                detection.source,
                detection.reason.clone(),
                false,
            )
        }
        AgentState::Waiting { .. } | AgentState::Error { .. } => {
            meta.quiet_since = None;
            (
                detection.state.clone(),
                detection.source,
                detection.reason.clone(),
                false,
            )
        }
        AgentState::Done { .. } => {
            meta.quiet_since = None;
            let unacked = prev
                .map(|p| {
                    if p.state.is_done() {
                        p.unacked_done
                    } else {
                        true
                    }
                })
                .unwrap_or(true);
            (
                detection.state.clone(),
                detection.source,
                detection.reason.clone(),
                unacked,
            )
        }
        AgentState::Idle => {
            if let Some(prev_pane) = prev {
                if prev_pane.state.is_working() {
                    let content_changed = meta.last_content_hash.is_some()
                        && content_hash.is_some()
                        && meta.last_content_hash != content_hash;

                    let quiet_start = match meta.quiet_since {
                        None => {
                            meta.quiet_since = Some(now);
                            now
                        }
                        Some(_) if content_changed => {
                            meta.quiet_since = Some(now);
                            now
                        }
                        Some(ts) => ts,
                    };

                    let elapsed_ms = now
                        .signed_duration_since(quiet_start)
                        .num_milliseconds()
                        .max(0) as u64;

                    if elapsed_ms < working_hysteresis_ms {
                        return (
                                prev_pane.state.clone(),
                                prev_pane.source,
                                format!(
                                    "holding working state during hysteresis ({elapsed_ms}ms / {working_hysteresis_ms}ms)"
                                ),
                                false,
                            );
                    }

                    meta.quiet_since = None;
                    let summary = raw
                        .captured_ansi
                        .as_deref()
                        .map(strip_ansi_lines)
                        .and_then(|lines| extract_done_outcome_summary(&lines))
                        .unwrap_or_else(|| "task completed".to_string());
                    return (
                        AgentState::Done {
                            detail: Some(summary),
                        },
                        DetectionSource::Heuristic,
                        "working settled to done after hysteresis".to_string(),
                        true,
                    );
                }

                if prev_pane.state.is_done() && prev_pane.unacked_done {
                    return (
                        prev_pane.state.clone(),
                        prev_pane.source,
                        prev_pane.reason.clone(),
                        true,
                    );
                }
            }

            meta.quiet_since = None;
            (
                AgentState::Idle,
                detection.source,
                detection.reason.clone(),
                false,
            )
        }
    }
}

fn emit_transition_event(
    events: &mut Vec<StateEvent>,
    key: &PaneKey,
    agent: &AgentKind,
    prev: Option<&AgentState>,
    next: &AgentState,
) {
    match next {
        AgentState::Done { detail } if !prev.is_some_and(AgentState::is_done) => {
            events.push(StateEvent::BecameDone {
                key: key.clone(),
                agent: agent.clone(),
                detail: detail.clone(),
            });
        }
        AgentState::Waiting { kind, detail } if !prev.is_some_and(AgentState::is_waiting) => {
            events.push(StateEvent::BecameWaiting {
                key: key.clone(),
                agent: agent.clone(),
                kind: *kind,
                detail: detail.clone(),
            });
        }
        AgentState::Error { detail } if !prev.is_some_and(AgentState::is_error) => {
            events.push(StateEvent::BecameError {
                key: key.clone(),
                agent: agent.clone(),
                detail: detail.clone(),
            });
        }
        _ => {}
    }
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}
