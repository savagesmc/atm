use chrono::{DateTime, Utc};

use crate::agents::plugin_for;
use crate::config::Config;
use crate::detector::identify::identify_agent_at;
use crate::detector::parsers::{strip_ansi_lines, HeuristicAssessment};
use crate::detector::summary::{extract_done_outcome_summary, is_generic_done_detail};
use crate::detector::tokens::resolve_tokens;
use crate::model::{AgentKind, AgentState, DetectionResult, DetectionSource, RawPane, WaitKind};

pub fn detect_pane(pane: &RawPane, config: &Config, now: DateTime<Utc>) -> Option<DetectionResult> {
    let agent = identify_agent_at(pane, config, now)?;
    let plain_lines = pane.captured_ansi.as_deref().map(strip_ansi_lines);
    let tokens = resolve_tokens(pane, &agent, plain_lines.as_deref());

    if let Some((state, reason)) = eval_osc7501(pane) {
        return Some(DetectionResult {
            agent,
            state: enrich_done_state(state, plain_lines.as_deref()),
            source: DetectionSource::Osc7501,
            reason,
            tokens,
        });
    }

    let mut heuristic_cache: Option<HeuristicAssessment> = None;

    if let Some((state, reason)) = eval_hook_option(
        pane,
        config,
        now,
        &agent,
        plain_lines.as_deref(),
        &mut heuristic_cache,
    ) {
        // Agents whose hooks do not emit waiting/permission events (such as `agy`) keep
        // `@atm_state=working` while paused on an interactive permission or question dialog.
        // Promote confident heuristic Waiting states above the `working` hook directly.
        if state.is_working()
            && pane.captured_ansi.is_some()
            && !plugin_for(&agent, &config.custom_agents).hooks_emit_waiting()
        {
            let heuristic = heuristic_cache.get_or_insert_with(|| {
                compute_heuristic(pane, &agent, config, plain_lines.as_deref())
            });
            if heuristic.confident && heuristic.state.is_waiting() {
                return Some(DetectionResult {
                    agent,
                    state: heuristic.state.clone(),
                    source: DetectionSource::Heuristic,
                    reason: heuristic.reason.clone(),
                    tokens,
                });
            }
        }
        return Some(DetectionResult {
            agent,
            state: enrich_done_state(state, plain_lines.as_deref()),
            source: DetectionSource::HookOption,
            reason,
            tokens,
        });
    }

    if let Some((state, reason)) = eval_osc94(pane) {
        return Some(DetectionResult {
            agent,
            state: enrich_done_state(state, plain_lines.as_deref()),
            source: DetectionSource::Osc94,
            reason,
            tokens,
        });
    }

    let heuristic = heuristic_cache
        .unwrap_or_else(|| compute_heuristic(pane, &agent, config, plain_lines.as_deref()));

    Some(DetectionResult {
        agent,
        state: enrich_done_state(heuristic.state, plain_lines.as_deref()),
        source: DetectionSource::Heuristic,
        reason: heuristic.reason,
        tokens,
    })
}

fn enrich_done_state(state: AgentState, plain_lines: Option<&[String]>) -> AgentState {
    match state {
        AgentState::Done { detail } if is_generic_done_detail(detail.as_deref()) => {
            let enriched = plain_lines
                .and_then(extract_done_outcome_summary)
                .or(detail);
            AgentState::Done { detail: enriched }
        }
        other => other,
    }
}

fn compute_heuristic(
    pane: &RawPane,
    agent: &AgentKind,
    config: &Config,
    plain_lines: Option<&[String]>,
) -> HeuristicAssessment {
    let plugin = plugin_for(agent, &config.custom_agents);
    plugin.parse_state(pane, plain_lines.unwrap_or(&[]))
}

fn eval_osc7501(pane: &RawPane) -> Option<(AgentState, String)> {
    let raw_state = pane.pane_program_state.as_deref()?.trim();
    if raw_state.is_empty() {
        return None;
    }

    let detail = pane.pane_program_message.clone();
    let state = parse_named_state(raw_state, detail)?;
    Some((state, format!("OSC 7501 pane_program_state={raw_state}")))
}

fn eval_hook_option(
    pane: &RawPane,
    config: &Config,
    now: DateTime<Utc>,
    agent: &AgentKind,
    plain_lines: Option<&[String]>,
    heuristic_cache: &mut Option<HeuristicAssessment>,
) -> Option<(AgentState, String)> {
    let raw_state = pane.hook_state.as_deref()?.trim();
    if raw_state.is_empty() {
        return None;
    }

    if let Some(hook_ts) = pane.hook_ts {
        let age_secs = now.timestamp().saturating_sub(hook_ts);
        if age_secs > config.hook_stale_secs as i64 {
            return None;
        }
    }

    let state = parse_named_state(raw_state, pane.hook_detail.clone())?;

    // Retire stale waiting hooks when captured pane content clearly shows active work or an idle prompt.
    if state.is_waiting() && pane.captured_ansi.is_some() {
        let heuristic = heuristic_cache
            .get_or_insert_with(|| compute_heuristic(pane, agent, config, plain_lines));
        if heuristic.confident
            && matches!(
                heuristic.state,
                AgentState::Working { .. } | AgentState::Idle
            )
        {
            return None;
        }
    }

    Some((state, format!("tmux hook @atm_state={raw_state}")))
}

fn eval_osc94(pane: &RawPane) -> Option<(AgentState, String)> {
    let pb = pane.pane_pb_state.as_deref()?.trim();
    match pb.to_ascii_lowercase().as_str() {
        "1" | "normal" => Some((
            AgentState::Working {
                detail: Some("progress active".to_string()),
            },
            format!("OSC 9;4 pane_pb_state={pb} (normal progress)"),
        )),
        "2" | "error" => Some((
            AgentState::Error {
                detail: Some("progress error".to_string()),
            },
            format!("OSC 9;4 pane_pb_state={pb} (error)"),
        )),
        "3" | "indeterminate" => Some((
            AgentState::Working {
                detail: Some("progress indeterminate".to_string()),
            },
            format!("OSC 9;4 pane_pb_state={pb} (indeterminate)"),
        )),
        "4" | "paused" => Some((
            AgentState::Waiting {
                kind: WaitKind::Input,
                detail: Some("progress paused".to_string()),
            },
            format!("OSC 9;4 pane_pb_state={pb} (paused)"),
        )),
        // "0" / "hidden" means cleared/inactive progress bar; fall through to heuristics.
        _ => None,
    }
}

fn parse_named_state(raw_state: &str, detail: Option<String>) -> Option<AgentState> {
    let lower = raw_state.trim().to_ascii_lowercase();
    match lower.as_str() {
        "working" | "running" | "busy" | "thinking" | "active" => {
            Some(AgentState::Working { detail })
        }
        "waiting" | "input" | "needs_input" | "waiting:input" => Some(AgentState::Waiting {
            kind: WaitKind::Input,
            detail,
        }),
        "permission" | "approval" | "waiting_permission" | "waiting:permission" => {
            Some(AgentState::Waiting {
                kind: WaitKind::Permission,
                detail,
            })
        }
        "question" | "waiting_question" | "waiting:question" => Some(AgentState::Waiting {
            kind: WaitKind::Question,
            detail,
        }),
        "auth" | "login" | "waiting_auth" | "waiting:auth" => Some(AgentState::Waiting {
            kind: WaitKind::Auth,
            detail,
        }),
        "done" | "complete" | "completed" | "finished" => Some(AgentState::Done { detail }),
        "error" | "failed" | "failure" => Some(AgentState::Error { detail }),
        "idle" | "ready" => Some(AgentState::Idle),
        _ => None,
    }
}
