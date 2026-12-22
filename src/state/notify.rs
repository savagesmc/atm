use std::collections::HashMap;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::config::{NotificationConfig, NotifyBackend, NotifyUrgency};
use crate::model::{AgentKind, PaneKey, TrackedPane};
use crate::state::StateEvent;
use crate::supervisor::{DashboardSnapshot, SupervisorEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub urgency: NotifyUrgency,
    pub sound: Option<String>,
    pub activate_bundle_id: Option<String>,
}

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

        let (key, payload, cooldown_secs) = self.format_event_with_cooldown(event, snapshot)?;

        if !self.check_and_record_cooldown(&key, cooldown_secs, now) {
            return None;
        }

        self.deliver_backend(payload)
    }

    pub fn format_event_payload(
        &self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<(PaneKey, NotificationPayload)> {
        let (key, payload, _) = self.format_event_with_cooldown(event, snapshot)?;
        Some((key, payload))
    }

    fn format_event_with_cooldown(
        &self,
        event: &SupervisorEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<(PaneKey, NotificationPayload, u64)> {
        let SupervisorEvent::State(state_event) = event else {
            return None;
        };

        let activate_bundle_id = if self.config.click_to_focus {
            let cf_bundle = std::env::var("__CFBundleIdentifier").ok();
            let term_prog = std::env::var("TERM_PROGRAM").ok();
            resolve_terminal_bundle_id(
                self.config.terminal_app.as_deref(),
                cf_bundle.as_deref(),
                term_prog.as_deref(),
            )
        } else {
            None
        };

        match state_event {
            StateEvent::BecameDone { key, agent, detail } => {
                if !self.config.on_done {
                    return None;
                }
                let pane = find_pane(snapshot, key);
                let loc = pane_location_from(pane, key);
                let task_title = pane.and_then(|p| extract_task_title(p, agent));
                let title = format_notification_title("DONE", &key.host, task_title.as_deref());
                let msg = detail
                    .as_deref()
                    .map(sanitize_osc_text)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "finished task".to_string());
                let payload = NotificationPayload {
                    title,
                    subtitle: Some(format!("{agent} · {} / {loc}", key.host)),
                    body: format!("{agent} in {loc} - {msg}"),
                    urgency: self.config.done_urgency,
                    sound: sanitize_optional_token(self.config.done_sound.as_deref()),
                    activate_bundle_id,
                };
                let cooldown = self
                    .config
                    .done_cooldown_secs
                    .unwrap_or(self.config.cooldown_secs);
                Some((key.clone(), payload, cooldown))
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
                let pane = find_pane(snapshot, key);
                let loc = pane_location_from(pane, key);
                let task_title = pane.and_then(|p| extract_task_title(p, agent));
                let title = format_notification_title("WAIT", &key.host, task_title.as_deref());
                let msg = match detail
                    .as_deref()
                    .map(sanitize_osc_text)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    Some(d) => format!("waiting for {kind}: {d}"),
                    None => format!("waiting for {kind}"),
                };
                let payload = NotificationPayload {
                    title,
                    subtitle: Some(format!("{agent} · {} / {loc}", key.host)),
                    body: format!("{agent} in {loc} - {msg}"),
                    urgency: self.config.waiting_urgency,
                    sound: sanitize_optional_token(self.config.waiting_sound.as_deref()),
                    activate_bundle_id,
                };
                let cooldown = self
                    .config
                    .waiting_cooldown_secs
                    .unwrap_or(self.config.cooldown_secs);
                Some((key.clone(), payload, cooldown))
            }
            StateEvent::BecameError { key, agent, detail } => {
                if !self.config.on_error {
                    return None;
                }
                let pane = find_pane(snapshot, key);
                let loc = pane_location_from(pane, key);
                let task_title = pane.and_then(|p| extract_task_title(p, agent));
                let title = format_notification_title("ERR", &key.host, task_title.as_deref());
                let msg = detail
                    .as_deref()
                    .map(sanitize_osc_text)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "encountered an error".to_string());
                let payload = NotificationPayload {
                    title,
                    subtitle: Some(format!("{agent} · {} / {loc}", key.host)),
                    body: format!("{agent} in {loc} - {msg}"),
                    urgency: self.config.error_urgency,
                    sound: sanitize_optional_token(self.config.error_sound.as_deref()),
                    activate_bundle_id,
                };
                let cooldown = self
                    .config
                    .error_cooldown_secs
                    .unwrap_or(self.config.cooldown_secs);
                Some((key.clone(), payload, cooldown))
            }
            StateEvent::PaneRemoved { .. } => None,
        }
    }

    fn check_and_record_cooldown(
        &mut self,
        key: &PaneKey,
        cooldown_secs: u64,
        now: Instant,
    ) -> bool {
        let cooldown = Duration::from_secs(cooldown_secs);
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

    fn deliver_backend(&self, payload: NotificationPayload) -> Option<TerminalAlert> {
        match self.config.backend {
            NotifyBackend::None => None,
            NotifyBackend::Bell => Some(TerminalAlert::Bell),
            NotifyBackend::Osc9 => Some(TerminalAlert::Osc9(format!(
                "{}: {}",
                payload.title, payload.body
            ))),
            NotifyBackend::Osascript => {
                spawn_macos_notification(payload, self.config.click_to_focus);
                None
            }
            NotifyBackend::Auto => deliver_auto(payload, self.config.click_to_focus),
        }
    }
}

fn deliver_auto(payload: NotificationPayload, click_to_focus: bool) -> Option<TerminalAlert> {
    #[cfg(target_os = "macos")]
    {
        spawn_macos_notification(payload, click_to_focus);
        None
    }

    #[cfg(target_os = "linux")]
    {
        if command_exists_in_path("notify-send") {
            let desktop_entry = click_to_focus
                .then(|| payload.activate_bundle_id.clone())
                .flatten();
            spawn_notify_send(payload, desktop_entry);
            None
        } else {
            Some(TerminalAlert::Bell)
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (payload, click_to_focus);
        Some(TerminalAlert::Bell)
    }
}

/// Resolves a macOS bundle ID or Linux desktop entry identifier for optional
/// click-to-focus terminal activation.
pub fn resolve_terminal_bundle_id(
    configured_app: Option<&str>,
    cf_bundle_id: Option<&str>,
    term_program: Option<&str>,
) -> Option<String> {
    if let Some(app) = configured_app.map(str::trim).filter(|s| !s.is_empty()) {
        return map_terminal_identifier(app);
    }
    if let Some(bundle) = cf_bundle_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(sanitize_osc_text(bundle));
    }
    if let Some(prog) = term_program.map(str::trim).filter(|s| !s.is_empty()) {
        return map_terminal_identifier(prog);
    }
    None
}

fn map_terminal_identifier(raw: &str) -> Option<String> {
    let clean = sanitize_osc_text(raw).trim().to_string();
    if clean.is_empty() {
        return None;
    }
    let lower = clean.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "iterm" | "iterm2" | "iterm.app" => "com.googlecode.iterm2",
        "terminal" | "apple_terminal" | "terminal.app" => "com.apple.Terminal",
        "ghostty" => "com.mitchellh.ghostty",
        "wezterm" => "com.github.wez.wezterm",
        "alacritty" => "org.alacritty",
        "kitty" => "net.kovidgoyal.kitty",
        "warp" | "warpterminal" => "dev.warp.Warp-Stable",
        "vscode" | "code" => "com.microsoft.VSCode",
        _ => return Some(clean),
    };
    Some(mapped.to_string())
}

pub fn build_terminal_notifier_args(payload: &NotificationPayload) -> Vec<String> {
    let mut args = vec![
        "-title".to_string(),
        payload.title.clone(),
        "-message".to_string(),
        payload.body.clone(),
    ];
    if let Some(sub) = payload.subtitle.as_deref().filter(|s| !s.is_empty()) {
        args.push("-subtitle".to_string());
        args.push(sub.to_string());
    }
    if let Some(sound) = payload.sound.as_deref().filter(|s| !s.is_empty()) {
        args.push("-sound".to_string());
        args.push(sound.to_string());
    }
    if let Some(bundle) = payload
        .activate_bundle_id
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        args.push("-activate".to_string());
        args.push(bundle.to_string());
    }
    args
}

pub fn build_notify_send_args(
    payload: &NotificationPayload,
    desktop_entry: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "-a".to_string(),
        "atm".to_string(),
        "-u".to_string(),
        payload.urgency.as_str().to_string(),
    ];
    if let Some(entry) = desktop_entry.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!(
            "--hint=string:desktop-entry:{}",
            sanitize_osc_text(entry)
        ));
    }
    args.push("--".to_string());
    args.push(payload.title.clone());
    args.push(payload.body.clone());
    args
}

fn spawn_macos_notification(payload: NotificationPayload, click_to_focus: bool) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }

    #[cfg(target_os = "macos")]
    if click_to_focus
        && payload.activate_bundle_id.is_some()
        && command_exists_in_path("terminal-notifier")
    {
        let args = build_terminal_notifier_args(&payload);
        tokio::spawn(async move {
            let _ = tokio::process::Command::new("terminal-notifier")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        });
        return;
    }
    let _ = click_to_focus;

    tokio::spawn(async move {
        // Pass title, subtitle, body, and sound strictly via argv so untrusted terminal
        // text can never inject AppleScript syntax.
        let script = r#"on run argv
  set nTitle to item 1 of argv
  set nBody to item 2 of argv
  set nSub to item 3 of argv
  set nSound to item 4 of argv
  if nSub is not "" and nSound is not "" then
    display notification nBody with title nTitle subtitle nSub sound name nSound
  else if nSub is not "" then
    display notification nBody with title nTitle subtitle nSub
  else if nSound is not "" then
    display notification nBody with title nTitle sound name nSound
  else
    display notification nBody with title nTitle
  end if
end run"#;
        let subtitle = payload.subtitle.unwrap_or_default();
        let sound = payload.sound.unwrap_or_default();
        let _ = tokio::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg("--")
            .arg(&payload.title)
            .arg(&payload.body)
            .arg(&subtitle)
            .arg(&sound)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

#[cfg(target_os = "linux")]
fn spawn_notify_send(payload: NotificationPayload, desktop_entry: Option<String>) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }

    let args = build_notify_send_args(&payload, desktop_entry.as_deref());
    tokio::spawn(async move {
        let _ = tokio::process::Command::new("notify-send")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn command_exists_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

fn find_pane<'a>(snapshot: &'a DashboardSnapshot, key: &PaneKey) -> Option<&'a TrackedPane> {
    snapshot.panes.iter().find(|p| p.key == *key)
}

fn pane_location_from(pane: Option<&TrackedPane>, key: &PaneKey) -> String {
    pane.map(|p| {
        format!(
            "{}:{}.{}",
            p.raw.session_name, p.raw.window_index, p.raw.pane_index
        )
    })
    .unwrap_or_else(|| key.pane_id.clone())
}

fn extract_task_title(pane: &TrackedPane, agent: &AgentKind) -> Option<String> {
    if let Some(custom) = pane
        .raw
        .custom_name
        .as_deref()
        .map(sanitize_osc_text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(custom);
    }

    if let Some(meta_title) = pane
        .raw
        .metadata_for(agent)
        .and_then(|m| m.title.as_deref())
        .map(sanitize_osc_text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(meta_title);
    }

    let raw_title = sanitize_osc_text(&pane.raw.pane_title);
    let trimmed = raw_title.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == pane.key.host.to_ascii_lowercase()
        || lower == agent.as_str().to_ascii_lowercase()
        || matches!(
            lower.as_str(),
            "zsh" | "bash" | "sh" | "fish" | "tmux" | "ssh" | "localhost"
        )
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn format_notification_title(state_tag: &str, host: &str, task_title: Option<&str>) -> String {
    match task_title {
        Some(t) => format!("atm: {state_tag} ({host}) - {t}"),
        None => format!("atm: {state_tag} ({host})"),
    }
}

fn sanitize_optional_token(raw: Option<&str>) -> Option<String> {
    let cleaned = sanitize_osc_text(raw?);
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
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
            worktree_conflicts: Vec::new(),
            pr_statuses: Vec::new(),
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
            ..NotificationConfig::default()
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
            ..NotificationConfig::default()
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

    #[test]
    fn formats_rich_notification_context_with_task_title_and_actionable_detail() {
        let mut snap = sample_snapshot();
        snap.panes[0].raw.custom_name = Some("Refactor Auth Flow".to_string());
        let cfg = NotificationConfig {
            enabled: true,
            backend: NotifyBackend::Osc9,
            waiting_sound: Some("Ping".to_string()),
            terminal_app: Some("Ghostty".to_string()),
            ..NotificationConfig::default()
        };
        let notifier = Notifier::new(cfg);
        let ev = SupervisorEvent::State(StateEvent::BecameWaiting {
            key: PaneKey::new("devbox", "%12"),
            agent: AgentKind::Claude,
            kind: WaitKind::Permission,
            detail: Some("Run cargo test --workspace".to_string()),
        });

        let (_, payload) = notifier
            .format_event_payload(&ev, &snap)
            .expect("payload built");
        assert_eq!(payload.title, "atm: WAIT (devbox) - Refactor Auth Flow");
        assert_eq!(
            payload.subtitle.as_deref(),
            Some("claude · devbox / api-server:1.0")
        );
        assert!(payload.body.contains("Run cargo test --workspace"));
        assert_eq!(payload.urgency, NotifyUrgency::Normal);
        assert_eq!(payload.sound.as_deref(), Some("Ping"));
        assert_eq!(
            payload.activate_bundle_id.as_deref(),
            Some("com.mitchellh.ghostty")
        );
    }

    #[test]
    fn per_state_cooldown_overrides_global_cooldown() {
        let cfg = NotificationConfig {
            enabled: true,
            backend: NotifyBackend::Bell,
            cooldown_secs: 60,
            waiting_cooldown_secs: Some(5),
            error_cooldown_secs: Some(0),
            ..NotificationConfig::default()
        };
        let mut notifier = Notifier::new(cfg);
        let snap = sample_snapshot();
        let t0 = Instant::now();

        let wait_ev = SupervisorEvent::State(StateEvent::BecameWaiting {
            key: PaneKey::new("devbox", "%12"),
            agent: AgentKind::Claude,
            kind: WaitKind::Question,
            detail: Some("Pick target env?".to_string()),
        });
        assert!(notifier.dispatch_at(&wait_ev, &snap, t0).is_some());
        assert!(notifier
            .dispatch_at(&wait_ev, &snap, t0 + Duration::from_secs(3))
            .is_none());
        assert!(notifier
            .dispatch_at(&wait_ev, &snap, t0 + Duration::from_secs(6))
            .is_some());

        // Error with error_cooldown_secs = 0 fires immediately even right after waiting.
        let err_ev = SupervisorEvent::State(StateEvent::BecameError {
            key: PaneKey::new("devbox", "%12"),
            agent: AgentKind::Claude,
            detail: Some("API 529 overloaded".to_string()),
        });
        assert!(notifier
            .dispatch_at(&err_ev, &snap, t0 + Duration::from_secs(7))
            .is_some());
    }

    #[test]
    fn click_to_focus_command_builders_quote_and_configure_safely() {
        assert_eq!(
            resolve_terminal_bundle_id(Some("iTerm2"), None, None).as_deref(),
            Some("com.googlecode.iterm2")
        );
        assert_eq!(
            resolve_terminal_bundle_id(None, Some("com.github.wez.wezterm"), None).as_deref(),
            Some("com.github.wez.wezterm")
        );
        assert_eq!(
            resolve_terminal_bundle_id(None, None, Some("Apple_Terminal")).as_deref(),
            Some("com.apple.Terminal")
        );

        let payload = NotificationPayload {
            title: "atm: ERR (local) - Payments".to_string(),
            subtitle: Some("codex · local / pay:0.0".to_string()),
            body: "codex in pay:0.0 - build failed".to_string(),
            urgency: NotifyUrgency::Critical,
            sound: Some("Basso".to_string()),
            activate_bundle_id: Some("com.mitchellh.ghostty".to_string()),
        };

        let linux_args = build_notify_send_args(&payload, Some("com.mitchellh.ghostty"));
        assert!(linux_args.contains(&"-u".to_string()));
        assert!(linux_args.contains(&"critical".to_string()));
        assert!(linux_args.contains(&"--".to_string()));
        assert!(linux_args
            .iter()
            .any(|a| a == "--hint=string:desktop-entry:com.mitchellh.ghostty"));

        let mac_args = build_terminal_notifier_args(&payload);
        assert!(mac_args.contains(&"-activate".to_string()));
        assert!(mac_args.contains(&"com.mitchellh.ghostty".to_string()));
        assert!(mac_args.contains(&"-sound".to_string()));
        assert!(mac_args.contains(&"Basso".to_string()));
    }
}
