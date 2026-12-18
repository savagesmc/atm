use std::collections::HashMap;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::config::{NotificationConfig, NotifyBackend};
use crate::model::PaneKey;
use crate::state::StateEvent;
use crate::supervisor::{DashboardSnapshot, SupervisorEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalAlert {
    Bell,
    Osc9(String),
    Osc52(String),
}

impl TerminalAlert {
    pub fn to_escape_sequence(&self) -> String {
        match self {
            Self::Bell => "\x07".to_string(),
            Self::Osc9(message) => {
                let clean = sanitize_osc_text(message);
                format!("\x1b]9;{clean}\x07")
            }
            Self::Osc52(raw_seq) => raw_seq.clone(),
        }
    }
}

#[derive(Debug)]
pub struct Notifier {
    config: NotificationConfig,
    last_sent: HashMap<PaneKey, Instant>,
}

impl Notifier {
    pub fn new(config: NotificationConfig) -> Self {
        Self {
            config,
            last_sent: HashMap::new(),
        }
    }

    pub fn notify_event(
        &mut self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<TerminalAlert> {
        self.dispatch(event, snapshot)
    }

    pub fn dispatch(
        &mut self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<TerminalAlert> {
        self.dispatch_at(event, snapshot, Instant::now())
    }

    fn dispatch_at(
        &mut self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<TerminalAlert> {
        if let SupervisorEvent::State(StateEvent::PaneRemoved { key }) = event {
            self.last_sent.remove(key);
            return None;
        }

        if !self.config.enabled || self.config.backend == NotifyBackend::None {
            return None;
        }

        let (key, title, body) = self.format_event(event, snapshot)?;

        if !self.check_and_record_cooldown(&key, now) {
            return None;
        }

        self.deliver_backend(title, body)
    }

    fn format_event(
        &self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<(PaneKey, String, String)> {
        let SupervisorEvent::State(state_event) = event else {
            return None;
        };

        match state_event {
            StateEvent::BecameDone { key, agent, detail } => {
                if !self.config.on_done {
                    return None;
                }
                let loc = pane_location(snapshot, key);
                let msg = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("finished task");
                Some((
                    key.clone(),
                    format!("atm: DONE ({})", key.host),
                    format!("{agent} in {loc} - {msg}"),
                ))
            }
            StateEvent::BecameWaiting {
                key,
                agent,
                kind,
                detail,
            } => {
                if !self.config.on_waiting {
                    return None;
                }
                let loc = pane_location(snapshot, key);
                let msg = match detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(d) => format!("waiting for {kind}: {d}"),
                    None => format!("waiting for {kind}"),
                };
                Some((
                    key.clone(),
                    format!("atm: WAIT ({})", key.host),
                    format!("{agent} in {loc} - {msg}"),
                ))
            }
            StateEvent::BecameError { key, agent, detail } => {
                if !self.config.on_error {
                    return None;
                }
                let loc = pane_location(snapshot, key);
                let msg = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("encountered an error");
                Some((
                    key.clone(),
                    format!("atm: ERR ({})", key.host),
                    format!("{agent} in {loc} - {msg}"),
                ))
            }
            StateEvent::PaneRemoved { .. } => None,
        }
    }

    fn check_and_record_cooldown(&mut self, key: &PaneKey, now: Instant) -> bool {
        let cooldown = Duration::from_secs(self.config.cooldown_secs);
        if cooldown > Duration::ZERO {
            if let Some(&prev) = self.last_sent.get(key) {
                if now.saturating_duration_since(prev) < cooldown {
                    return false;
                }
            }
        }
        self.last_sent.insert(key.clone(), now);
        true
    }

    fn deliver_backend(&self, title: String, body: String) -> Option<TerminalAlert> {
        match self.config.backend {
            NotifyBackend::None => None,
            NotifyBackend::Bell => Some(TerminalAlert::Bell),
            NotifyBackend::Osc9 => Some(TerminalAlert::Osc9(format!("{title}: {body}"))),
            NotifyBackend::Osascript => {
                spawn_osascript(title, body);
                None
            }
            NotifyBackend::Auto => deliver_auto(title, body),
        }
    }
}

fn deliver_auto(title: String, body: String) -> Option<TerminalAlert> {
    #[cfg(target_os = "macos")]
    {
        spawn_osascript(title, body);
        None
    }

    #[cfg(target_os = "linux")]
    {
        if command_exists_in_path("notify-send") {
            spawn_notify_send(title, body);
            None
        } else {
            Some(TerminalAlert::Bell)
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (title, body);
        Some(TerminalAlert::Bell)
    }
}

fn spawn_osascript(title: String, body: String) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }

    tokio::spawn(async move {
        // Pass title and body strictly via argv so untrusted terminal text can
        // never inject AppleScript syntax.
        let script =
            "on run argv\n  display notification (item 2 of argv) with title (item 1 of argv)\nend run";
        let _ = tokio::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg("--")
            .arg(&title)
            .arg(&body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

#[cfg(target_os = "linux")]
fn spawn_notify_send(title: String, body: String) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }

    tokio::spawn(async move {
        let _ = tokio::process::Command::new("notify-send")
            .arg("--")
            .arg(&title)
            .arg(&body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

#[cfg(target_os = "linux")]
fn command_exists_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

fn pane_location(snapshot: &DashboardSnapshot, key: &PaneKey) -> String {
    snapshot
        .panes
        .iter()
        .find(|p| p.key == *key)
        .map(|p| {
            format!(
                "{}:{}.{}",
                p.raw.session_name, p.raw.window_index, p.raw.pane_index
            )
        })
        .unwrap_or_else(|| key.pane_id.clone())
}

pub fn sanitize_osc_text(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            '\n' | '\r' | '\t' => ' ',
            _ => ch,
        })
        .filter(|&ch| !ch.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::model::{AgentKind, AgentState, DetectionSource, RawPane, TrackedPane, WaitKind};

    fn sample_snapshot() -> DashboardSnapshot {
        let key = PaneKey::new("devbox", "%12");
        let pane = TrackedPane {
            key: key.clone(),
            raw: RawPane {
                session_name: "api-server".to_string(),
                window_index: 1,
                pane_index: 0,
                pane_id: "%12".to_string(),
                ..RawPane::default()
            },
            agent: AgentKind::Claude,
            state: AgentState::Done { detail: None },
            source: DetectionSource::HookOption,
            reason: "hook".to_string(),
            tokens: None,
            state_since: Utc::now(),
            unacked_done: true,
            last_seen: Utc::now(),
        };
        DashboardSnapshot {
            hosts: Vec::new(),
            panes: vec![pane],
            unmanaged_agents: Vec::new(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn enforces_cooldown_and_event_toggles() {
        let cfg = NotificationConfig {
            enabled: true,
            backend: NotifyBackend::Osc9,
            on_done: true,
            on_waiting: false,
            on_error: true,
            cooldown_secs: 15,
        };
        let mut notifier = Notifier::new(cfg);
        let snap = sample_snapshot();
        let t0 = Instant::now();

        let done_ev = SupervisorEvent::State(StateEvent::BecameDone {
            key: PaneKey::new("devbox", "%12"),
            agent: AgentKind::Claude,
            detail: None,
        });
        let alert = notifier.dispatch_at(&done_ev, &snap, t0);
        assert_eq!(
            alert,
            Some(TerminalAlert::Osc9(
                "atm: DONE (devbox): claude in api-server:1.0 - finished task".to_string()
            ))
        );

        // Suppressed during cooldown.
        assert_eq!(
            notifier.dispatch_at(&done_ev, &snap, t0 + Duration::from_secs(10)),
            None
        );

        // Allowed again after cooldown expires.
        assert!(notifier
            .dispatch_at(&done_ev, &snap, t0 + Duration::from_secs(16))
            .is_some());

        // Waiting disabled by config toggle.
        let wait_ev = SupervisorEvent::State(StateEvent::BecameWaiting {
            key: PaneKey::new("devbox", "%12"),
            agent: AgentKind::Claude,
            kind: WaitKind::Permission,
            detail: None,
        });
        assert_eq!(
            notifier.dispatch_at(&wait_ev, &snap, t0 + Duration::from_secs(40)),
            None
        );
    }

    #[test]
    fn osc9_strips_control_bytes_including_c1() {
        let seq = TerminalAlert::Osc9("hello\x1b[31m\x07\u{009c}\u{009b}\nworld".to_string())
            .to_escape_sequence();
        assert_eq!(seq, "\x1b]9;hello[31m world\x07");
    }

    #[test]
    fn pane_removed_evicts_cooldown_entry() {
        let cfg = NotificationConfig {
            enabled: true,
            backend: NotifyBackend::Bell,
            on_done: true,
            on_waiting: true,
            on_error: true,
            cooldown_secs: 60,
        };
        let mut notifier = Notifier::new(cfg);
        let snap = sample_snapshot();
        let key = PaneKey::new("devbox", "%12");
        let t0 = Instant::now();

        let done_ev = SupervisorEvent::State(StateEvent::BecameDone {
            key: key.clone(),
            agent: AgentKind::Claude,
            detail: None,
        });
        assert_eq!(
            notifier.dispatch_at(&done_ev, &snap, t0),
            Some(TerminalAlert::Bell)
        );
        assert!(notifier.last_sent.contains_key(&key));

        let removed_ev = SupervisorEvent::State(StateEvent::PaneRemoved { key: key.clone() });
        assert_eq!(
            notifier.dispatch_at(&removed_ev, &snap, t0 + Duration::from_secs(1)),
            None
        );
        assert!(!notifier.last_sent.contains_key(&key));
    }
}
