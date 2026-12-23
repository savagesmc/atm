pub mod app;
pub mod diff_view;
pub mod keymap;
pub mod launch_modal;
pub mod mouse;
pub mod render;
pub(crate) mod table;
pub mod theme;

use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::Utc;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use tracing_subscriber::EnvFilter;

use crate::actions::{
    copy_to_clipboard, execute_session_lifecycle, format_pane_locator, inspect_pane_worktree,
    jump_to_local_pane, osc52_clipboard_sequence, read_clipboard_content, rename_agent_pane,
    sanitize_agent_name, send_prompt_with_attachments, send_quick_key,
    try_load_image_from_pasted_path, ClipboardContent, ImageAttachment, QuickKey,
    SessionLifecycleAction, WorktreeInspection, WorktreeRemovalRequest, MAX_COMPOSER_ATTACHMENTS,
};
use crate::config::{log_path, session_meta_path, Config, CustomAgentConfig};
use crate::git_diff::{fetch_git_diff, DiffLayout, GitDiffReport};
use crate::github::{fetch_github_issues, GithubIssue};
use crate::handoff::{inspect_handoff_source, HandoffInspection};
use crate::launch::{
    execute_launch, inspect_dir_for_launch_for_agent, inspect_host_for_launch,
    list_subdirs_for_launch, resize_detached_launched_pane, DetachedResizeOutcome, DirGitInfo,
    DirListing, HostLaunchInfo, LaunchRequest, LaunchResult,
};
use crate::model::{PaneKey, TrackedPane};
use crate::state::{Notifier, SessionMetaStore, TerminalAlert};
use crate::supervisor::{Supervisor, SupervisorHandle};
use crate::ui::app::{AppState, DragState, InputMode, LifecycleConfirmGuard};
use crate::ui::keymap::{map_key_event_for_context, UiCommand};
use crate::ui::launch_modal::LaunchTransition;
use crate::ui::mouse::{map_mouse_event, MouseAction};
use crate::update::check_for_update_tui;

const UI_TICK_INTERVAL: Duration = Duration::from_secs(1);
const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const INPUT_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(150);

struct ActionFeedback {
    message: String,
    is_error: bool,
    trigger_refresh: bool,
    terminal_alert: Option<TerminalAlert>,
}

struct ClipboardReadOutcome {
    open_composer_if_browse: bool,
    result: Result<ClipboardContent, String>,
}

struct DiffAsyncOutcome {
    generation: u64,
    pane_key: PaneKey,
    result: Result<GitDiffReport, String>,
}

struct LifecycleWorktreeOutcome {
    generation: u64,
    result: Result<WorktreeInspection, String>,
}

enum LaunchAsyncOutcome {
    HostInspected {
        generation: u64,
        result: Result<HostLaunchInfo, String>,
    },
    DirListed {
        generation: u64,
        result: Result<DirListing, String>,
    },
    DirInspected {
        generation: u64,
        result: Result<DirGitInfo, String>,
    },
    GithubIssuesLoaded {
        generation: u64,
        issues: Vec<GithubIssue>,
    },
    Launched {
        generation: u64,
        result: Result<LaunchResult, String>,
    },
    HandoffInspected {
        generation: u64,
        result: Result<HandoffInspection, String>,
    },
    HandoffLaunched {
        generation: u64,
        staged_prompt: Option<String>,
        result: Result<LaunchResult, String>,
    },
    DetachedPaneResized,
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<(Terminal<CrosstermBackend<Stdout>>, Self)> {
        enable_raw_mode().context("failed to enable terminal raw mode")?;
        let guard = Self;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )
        .context("failed to enter alternate screen and enable mouse/paste capture")?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend).context("failed to initialize ratatui terminal")?;
        Ok((terminal, guard))
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn restore_terminal() {
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = stdout.flush();
    let _ = disable_raw_mode();
}

fn install_panic_hook() {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));
}

fn init_file_tracing() {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };

    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_ansi(false)
        .with_writer(file)
        .try_init();
}

struct SignalOnDrop(std::sync::mpsc::SyncSender<()>);

impl Drop for SignalOnDrop {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

struct InputReaderHandle {
    stop: Arc<AtomicBool>,
    done_rx: std::sync::mpsc::Receiver<()>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl InputReaderHandle {
    fn spawn_with<F>(reader: F) -> Self
    where
        F: FnOnce(Arc<AtomicBool>) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = Arc::clone(&stop);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        let join_handle = std::thread::spawn(move || {
            let _done = SignalOnDrop(done_tx);
            reader(stop_for_thread);
        });
        Self {
            stop,
            done_rx,
            join_handle: Some(join_handle),
        }
    }

    // Crossterm 0.29's Unix mio backend loops forever on EOF or EIO when the
    // controlling PTY is revoked. Bound shutdown so process exit reaps the thread.
    fn stop_and_join(mut self, timeout: Duration) -> bool {
        self.stop.store(true, Ordering::Relaxed);
        if matches!(
            self.done_rx.recv_timeout(timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            return false;
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
        true
    }
}

fn spawn_input_reader(
    stdin_started_as_tty: bool,
) -> (mpsc::UnboundedReceiver<Event>, InputReaderHandle) {
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = InputReaderHandle::spawn_with(move |stop| {
        while !stop.load(Ordering::Relaxed) {
            if stdin_started_as_tty && !io::stdin().is_terminal() {
                break;
            }
            match event::poll(INPUT_POLL_INTERVAL) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => continue,
                Err(_) => break,
            }
        }
    });
    (rx, handle)
}

fn write_terminal_alert(terminal: &mut Terminal<CrosstermBackend<Stdout>>, alert: &TerminalAlert) {
    let seq = alert.to_escape_sequence();
    let writer = terminal.backend_mut();
    let _ = writer.write_all(seq.as_bytes());
    let _ = writer.flush();
}

#[cfg(unix)]
async fn wait_for_termination_signal(
    sigterm: &mut tokio::signal::unix::Signal,
    sighup: &mut tokio::signal::unix::Signal,
) {
    tokio::select! {
        _ = sigterm.recv() => {}
        _ = sighup.recv() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_termination_signal() {
    std::future::pending::<()>().await;
}

pub async fn run_tui(config: Config, extra_hosts: Vec<String>) -> Result<()> {
    init_file_tracing();
    install_panic_hook();

    let (mut terminal, _guard) = TerminalGuard::enter()?;
    terminal.clear().context("failed to clear terminal")?;

    #[cfg(unix)]
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("failed to register SIGTERM handler")?;
    #[cfg(unix)]
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("failed to register SIGHUP handler")?;

    let mut supervisor = Supervisor::spawn(config.clone(), extra_hosts);
    let mut notifier = Notifier::new(config.notifications.clone());

    let mut app = AppState::new();
    app.theme_name = config.theme;
    app.preview_colors = config.preview_colors;
    app.warn_unmanaged_agents = config.warn_unmanaged_agents;
    app.session_meta = SessionMetaStore::load_from(&session_meta_path());
    app.update_snapshot(supervisor.snapshot_rx.borrow().clone());
    supervisor.set_watched_panes(app.watched_pane_keys());

    let stdin_started_as_tty = io::stdin().is_terminal();
    let (mut input_rx, input_reader) = spawn_input_reader(stdin_started_as_tty);
    let (action_tx, mut action_rx) = mpsc::unbounded_channel::<ActionFeedback>();
    let (paste_tx, mut paste_rx) = mpsc::unbounded_channel::<ClipboardReadOutcome>();
    let (launch_tx, mut launch_rx) = mpsc::unbounded_channel::<LaunchAsyncOutcome>();
    let (diff_tx, mut diff_rx) = mpsc::unbounded_channel::<DiffAsyncOutcome>();
    let (lifecycle_tx, mut lifecycle_rx) = mpsc::unbounded_channel::<LifecycleWorktreeOutcome>();
    let (update_tx, mut update_rx) = mpsc::unbounded_channel::<String>();
    if config.check_for_updates {
        let tx = update_tx.clone();
        tokio::spawn(async move {
            if let Some(tag) = check_for_update_tui().await {
                let _ = tx.send(tag);
            }
        });
    }
    let mut ui_tick = tokio::time::interval(UI_TICK_INTERVAL);
    ui_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let config = Arc::new(config);
    let mut needs_redraw = true;
    let mut last_draw_utc = Utc::now();
    let mut loop_result: Result<()> = Ok(());

    loop {
        if stdin_started_as_tty && !io::stdin().is_terminal() {
            break;
        }

        if needs_redraw {
            let now = Instant::now();
            last_draw_utc = Utc::now();
            app.clear_expired_toast(now);
            if let Err(err) = terminal
                .draw(|frame| render::draw(frame, &mut app, now))
                .context("failed to draw TUI frame")
            {
                loop_result = Err(err);
                break;
            }
            maybe_sync_detached_launched_pane(&mut app, &supervisor, &launch_tx, now);
            needs_redraw = false;
        }

        #[cfg(unix)]
        let term_fut = wait_for_termination_signal(&mut sigterm, &mut sighup);
        #[cfg(not(unix))]
        let term_fut = wait_for_termination_signal();

        tokio::select! {
            biased;
            _ = term_fut => {
                break;
            }
            maybe_event = input_rx.recv() => {
                let Some(ev) = maybe_event else {
                    break;
                };
                match ev {
                    Event::Key(key) => {
                        let cmd = map_key_event_for_context(app.mode, app.focus, key);
                        if handle_command(
                            cmd,
                            &mut app,
                            &mut terminal,
                            &supervisor,
                            &config,
                            &action_tx,
                            &paste_tx,
                            &launch_tx,
                            &diff_tx,
                            &lifecycle_tx,
                        ) {
                            break;
                        }
                        supervisor.set_watched_panes(app.watched_pane_keys());
                        maybe_refresh_diff_for_selected(&mut app, &supervisor, &diff_tx);
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse) => {
                        match map_mouse_event(&mut app, mouse) {
                            MouseAction::None => {}
                            MouseAction::Redraw => {
                                needs_redraw = true;
                            }
                            MouseAction::AcknowledgeAndRedraw(key) => {
                                supervisor.acknowledge(&key);
                                needs_redraw = true;
                            }
                            MouseAction::CopyText(text) => {
                                spawn_copy_selection(text, action_tx.clone());
                                needs_redraw = true;
                            }
                            MouseAction::PasteFromClipboard => {
                                spawn_clipboard_paste(paste_tx.clone(), false);
                            }
                        }
                        supervisor.set_watched_panes(app.watched_pane_keys());
                        if maybe_refresh_diff_for_selected(&mut app, &supervisor, &diff_tx) {
                            needs_redraw = true;
                        }
                    }
                    Event::Paste(text) => match app.mode {
                        InputMode::Compose => {
                            if text.is_empty() {
                                spawn_clipboard_paste(paste_tx.clone(), false);
                            } else {
                                handle_pasted_text_in_composer(&mut app, &text);
                                needs_redraw = true;
                            }
                        }
                        InputMode::Browse => {
                            if app.selected_pane().is_some() {
                                if text.is_empty() {
                                    spawn_clipboard_paste(paste_tx.clone(), true);
                                } else {
                                    handle_pasted_text_in_browse(&mut app, &text);
                                    needs_redraw = true;
                                }
                            }
                        }
                        InputMode::Launch => {
                            if !text.is_empty() {
                                if let Some(modal) = app.launch_modal.as_mut() {
                                    modal.insert_pasted_text(&text);
                                    maybe_spawn_dir_listing(modal, &supervisor, &launch_tx);
                                    needs_redraw = true;
                                }
                            }
                        }
                        InputMode::Rename => {
                            if !text.is_empty() {
                                app.rename_insert_str(&text);
                                needs_redraw = true;
                            }
                        }
                        InputMode::SessionMeta => {
                            if !text.is_empty() {
                                app.session_meta_insert_str(&text);
                                needs_redraw = true;
                            }
                        }
                        InputMode::Search => {
                            if !text.is_empty() {
                                app.search_insert_str(&text);
                                needs_redraw = true;
                            }
                        }
                        InputMode::Visual
                        | InputMode::QuickAction
                        | InputMode::Lifecycle
                        | InputMode::Handoff
                        | InputMode::Help => {}
                    },
                    Event::Resize(_, _) => {
                        app.resize_sync_not_before =
                            Some(Instant::now() + Duration::from_millis(250));
                        needs_redraw = true;
                    }
                    _ => {}
                }
            }
            changed = supervisor.snapshot_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let snapshot = supervisor.snapshot_rx.borrow_and_update().clone();
                if app.apply_snapshot(snapshot) {
                    needs_redraw = true;
                }
                supervisor.set_watched_panes(app.watched_pane_keys());
            }
            maybe_sup_event = supervisor.events_rx.recv() => {
                if let Ok(sup_event) = maybe_sup_event {
                    if let Some(alert) = notifier.notify_event(&sup_event, &app.snapshot) {
                        write_terminal_alert(&mut terminal, &alert);
                    }
                }
            }
            maybe_feedback = action_rx.recv() => {
                if let Some(feedback) = maybe_feedback {
                    if let Some(alert) = &feedback.terminal_alert {
                        write_terminal_alert(&mut terminal, alert);
                    }
                    app.set_toast(feedback.message, feedback.is_error, Instant::now());
                    if feedback.trigger_refresh {
                        supervisor.refresh_now();
                    }
                    needs_redraw = true;
                }
            }
            maybe_paste = paste_rx.recv() => {
                if let Some(outcome) = maybe_paste {
                    match outcome.result {
                        Ok(ClipboardContent::Image(img)) => {
                            let can_attach = app.mode == InputMode::Compose
                                || (outcome.open_composer_if_browse
                                    && app.mode == InputMode::Browse
                                    && app.enter_compose());
                            if can_attach {
                                attach_image_to_composer(&mut app, img);
                                needs_redraw = true;
                            }
                        }
                        Ok(ClipboardContent::Text(text)) => {
                            if app.mode == InputMode::Compose {
                                handle_pasted_text_in_composer(&mut app, &text);
                                needs_redraw = true;
                            } else if outcome.open_composer_if_browse
                                && app.mode == InputMode::Browse
                            {
                                handle_pasted_text_in_browse(&mut app, &text);
                                needs_redraw = true;
                            }
                        }
                        Ok(ClipboardContent::Empty) => {
                            if app.mode == InputMode::Compose {
                                app.set_toast("Clipboard is empty", false, Instant::now());
                                needs_redraw = true;
                            }
                        }
                        Err(msg) => {
                            app.set_toast(msg, true, Instant::now());
                            needs_redraw = true;
                        }
                    }
                }
            }
            maybe_launch = launch_rx.recv() => {
                if let Some(outcome) = maybe_launch {
                    match outcome {
                        LaunchAsyncOutcome::HostInspected { generation, result } => {
                            if let Some(modal) = app.launch_modal.as_mut() {
                                modal.apply_host_info(generation, result);
                                maybe_spawn_dir_listing(modal, &supervisor, &launch_tx);
                                needs_redraw = true;
                            }
                        }
                        LaunchAsyncOutcome::DirListed { generation, result } => {
                            if let Some(modal) = app.launch_modal.as_mut() {
                                modal.apply_dir_listing(generation, result);
                                needs_redraw = true;
                            }
                        }
                        LaunchAsyncOutcome::DirInspected { generation, result } => {
                            if let Some(modal) = app.launch_modal.as_mut() {
                                modal.apply_dir_info(generation, result);
                                maybe_spawn_github_issues(modal, &supervisor, &launch_tx);
                                needs_redraw = true;
                            }
                        }
                        LaunchAsyncOutcome::GithubIssuesLoaded { generation, issues } => {
                            if let Some(modal) = app.launch_modal.as_mut() {
                                modal.apply_github_issues(generation, issues);
                                needs_redraw = true;
                            }
                        }
                        LaunchAsyncOutcome::Launched { generation, result } => {
                            let active_gen = app.launch_modal.as_ref().map(|m| m.generation);
                            if active_gen == Some(generation) {
                                match result {
                                    Ok(launched) => {
                                        let key = PaneKey {
                                            host: launched.host.clone(),
                                            pane_id: launched.pane_id.clone(),
                                        };
                                        app.cancel_modal();
                                        app.pending_select_key = Some(key);
                                        let extra = match (&launched.worktree_created, &launched.branch_created) {
                                            (Some(_), Some(br)) => format!(" [worktree {br}]"),
                                            (None, Some(br)) => format!(" [branch {br}]"),
                                            _ => String::new(),
                                        };
                                        app.set_toast(
                                            format!(
                                                "Launched {} on {} ({}, {}){extra}",
                                                launched.agent,
                                                launched.host,
                                                launched.session_name,
                                                launched.pane_id
                                            ),
                                            false,
                                            Instant::now(),
                                        );
                                        supervisor.refresh_now();
                                        needs_redraw = true;
                                    }
                                    Err(err) => {
                                        if let Some(modal) = app.launch_modal.as_mut() {
                                            modal.apply_launch_error(generation, err);
                                            needs_redraw = true;
                                        }
                                    }
                                }
                            }
                        }
                        LaunchAsyncOutcome::HandoffInspected { generation, result } => {
                            app.apply_handoff_inspection(generation, result);
                            needs_redraw = true;
                        }
                        LaunchAsyncOutcome::HandoffLaunched {
                            generation,
                            staged_prompt,
                            result,
                        } => {
                            let active_gen = app.handoff_modal.as_ref().map(|m| m.generation);
                            if active_gen == Some(generation) {
                                match result {
                                    Ok(launched) => {
                                        let key = PaneKey {
                                            host: launched.host.clone(),
                                            pane_id: launched.pane_id.clone(),
                                        };
                                        app.cancel_modal();
                                        app.pending_select_key = Some(key.clone());
                                        let suffix = if let Some(prompt) = staged_prompt {
                                            app.stage_composer_draft(key, &prompt);
                                            " — press i to review/send handoff prompt"
                                        } else {
                                            ""
                                        };
                                        app.set_toast(
                                            format!(
                                                "Handed off to {} on {} ({}, {}){suffix}",
                                                launched.agent,
                                                launched.host,
                                                launched.session_name,
                                                launched.pane_id
                                            ),
                                            false,
                                            Instant::now(),
                                        );
                                        supervisor.refresh_now();
                                        needs_redraw = true;
                                    }
                                    Err(err) => {
                                        if let Some(modal) = app.handoff_modal.as_mut() {
                                            modal.launching = false;
                                            modal.error = Some(err);
                                            needs_redraw = true;
                                        }
                                    }
                                }
                            }
                        }
                        LaunchAsyncOutcome::DetachedPaneResized => {
                            supervisor.refresh_now();
                        }
                    }
                }
            }
            maybe_diff = diff_rx.recv() => {
                if let Some(outcome) = maybe_diff {
                    if app.diff_view.apply_result(
                        outcome.generation,
                        &outcome.pane_key,
                        outcome.result,
                    ) {
                        needs_redraw = true;
                    }
                }
            }
            maybe_lifecycle = lifecycle_rx.recv() => {
                if let Some(outcome) = maybe_lifecycle {
                    app.apply_lifecycle_worktree_info(outcome.generation, outcome.result);
                    needs_redraw = true;
                }
            }
            maybe_update = update_rx.recv() => {
                if let Some(tag) = maybe_update {
                    app.available_update = Some(tag);
                    needs_redraw = true;
                }
            }
            _ = ui_tick.tick() => {
                if app.needs_periodic_redraw(Utc::now(), last_draw_utc) {
                    needs_redraw = true;
                }
            }
        }
    }

    supervisor.shutdown();
    let _ = input_reader.stop_and_join(INPUT_SHUTDOWN_TIMEOUT);
    loop_result
}

/// Applies a single `UiCommand`. Returns `true` if the application should quit.
#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: UiCommand,
    app: &mut AppState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    supervisor: &SupervisorHandle,
    config: &Arc<Config>,
    action_tx: &mpsc::UnboundedSender<ActionFeedback>,
    paste_tx: &mpsc::UnboundedSender<ClipboardReadOutcome>,
    launch_tx: &mpsc::UnboundedSender<LaunchAsyncOutcome>,
    diff_tx: &mpsc::UnboundedSender<DiffAsyncOutcome>,
    lifecycle_tx: &mpsc::UnboundedSender<LifecycleWorktreeOutcome>,
) -> bool {
    if !matches!(cmd, UiCommand::PreviewChordG | UiCommand::VisualChordG) {
        app.pending_g_chord = false;
    }

    match cmd {
        UiCommand::None => false,
        UiCommand::Quit => true,
        UiCommand::FocusRoster => {
            app.focus_roster();
            false
        }
        UiCommand::FocusPreview => {
            app.focus_preview();
            false
        }
        UiCommand::SelectNext => {
            if let Some(key) = app.select_next() {
                if let Some(ack_key) = app.unacked_done_key(&key) {
                    supervisor.acknowledge(&ack_key);
                }
            }
            false
        }
        UiCommand::SelectPrev => {
            if let Some(key) = app.select_prev() {
                if let Some(ack_key) = app.unacked_done_key(&key) {
                    supervisor.acknowledge(&ack_key);
                }
            }
            false
        }
        UiCommand::SelectNextAttention => {
            if let Some(key) = app.select_next_attention() {
                if let Some(ack_key) = app.unacked_done_key(&key) {
                    supervisor.acknowledge(&ack_key);
                }
            } else {
                app.set_toast("No panes currently need attention", false, Instant::now());
            }
            false
        }
        UiCommand::ScrollPreviewUp(n) => {
            app.scroll_active_preview_up(n);
            false
        }
        UiCommand::ScrollPreviewDown(n) => {
            app.scroll_active_preview_down(n);
            false
        }
        UiCommand::ScrollPreviewPageUp => {
            let step = app.preview_page_step();
            app.scroll_active_preview_up(step);
            false
        }
        UiCommand::ScrollPreviewPageDown => {
            let step = app.preview_page_step();
            app.scroll_active_preview_down(step);
            false
        }
        UiCommand::ScrollPreviewHalfPageUp => {
            let step = app.preview_half_page_step();
            app.scroll_active_preview_up(step);
            false
        }
        UiCommand::ScrollPreviewHalfPageDown => {
            let step = app.preview_half_page_step();
            app.scroll_active_preview_down(step);
            false
        }
        UiCommand::SnapPreviewTop => {
            app.snap_active_preview_top();
            false
        }
        UiCommand::SnapPreviewBottom => {
            app.snap_active_preview_bottom();
            false
        }
        UiCommand::PreviewChordG => {
            if app.pending_g_chord {
                app.pending_g_chord = false;
                app.snap_active_preview_top();
            } else {
                app.pending_g_chord = true;
            }
            false
        }
        UiCommand::PreviewEscape => {
            if app.preview_selection.is_some() {
                app.clear_preview_selection();
            } else if app.clear_preview_search() {
                // Cleared active scrollback search highlights.
            } else if app.diff_view.open {
                app.close_diff_view();
            } else {
                app.focus_roster();
            }
            false
        }
        UiCommand::ToggleDiffView => {
            if app.selected_pane().is_none() && !app.diff_view.open {
                app.set_toast("No pane selected", true, Instant::now());
                return false;
            }
            if app.toggle_diff_view() {
                trigger_diff_fetch(app, supervisor, diff_tx);
            }
            false
        }
        UiCommand::ToggleDiffScope => {
            if !app.diff_view.open {
                return false;
            }
            let scope = app.toggle_diff_scope();
            app.set_toast(
                format!("Diff scope: {}", scope.label()),
                false,
                Instant::now(),
            );
            trigger_diff_fetch(app, supervisor, diff_tx);
            false
        }
        UiCommand::ToggleDiffLayout => {
            if !app.diff_view.open {
                return false;
            }
            let layout = app.toggle_diff_layout();
            let msg = if layout == DiffLayout::SideBySide
                && app.layout.preview_area.width.saturating_sub(2) < 76
            {
                "Split diff selected (widen pane >= 76 cols for side-by-side)"
            } else {
                match layout {
                    DiffLayout::Unified => "Diff layout: Unified",
                    DiffLayout::SideBySide => "Diff layout: Side-by-Side",
                }
            };
            app.set_toast(msg, false, Instant::now());
            false
        }
        UiCommand::ToggleDiffFileSummary => {
            if !app.diff_view.open {
                return false;
            }
            let visible = app.toggle_diff_file_summary();
            let msg = if visible {
                "Changed-files summary shown"
            } else {
                "Changed-files summary hidden"
            };
            app.set_toast(msg, false, Instant::now());
            false
        }
        UiCommand::DiffNextFile => {
            if app.diff_view.open {
                app.diff_jump_next_file();
            }
            false
        }
        UiCommand::DiffPrevFile => {
            if app.diff_view.open {
                app.diff_jump_prev_file();
            }
            false
        }
        UiCommand::DiffNextHunk => {
            if app.diff_view.open {
                app.diff_jump_next_hunk();
            }
            false
        }
        UiCommand::DiffPrevHunk => {
            if app.diff_view.open {
                app.diff_jump_prev_hunk();
            }
            false
        }
        UiCommand::EnterCompose => {
            if !app.enter_compose() {
                app.set_toast("No pane selected", true, Instant::now());
            }
            false
        }
        UiCommand::ExitCompose => {
            app.exit_compose_preserve_draft();
            false
        }
        UiCommand::EnterRename => {
            if !app.enter_rename() {
                app.set_toast("No pane selected", true, Instant::now());
            }
            false
        }
        UiCommand::RenameChar(ch) => {
            app.rename_insert_char(ch);
            false
        }
        UiCommand::RenameBackspace => {
            app.rename_backspace();
            false
        }
        UiCommand::RenameDelete => {
            app.rename_delete();
            false
        }
        UiCommand::RenameLeft => {
            app.rename_move_left();
            false
        }
        UiCommand::RenameRight => {
            app.rename_move_right();
            false
        }
        UiCommand::RenameHome => {
            app.rename_move_home();
            false
        }
        UiCommand::RenameEnd => {
            app.rename_move_end();
            false
        }
        UiCommand::RenameClear => {
            app.rename_clear();
            false
        }
        UiCommand::RenameDeleteWord => {
            app.rename_delete_word();
            false
        }
        UiCommand::RenameSubmit => {
            let Some(pane) = app.modal_target_pane().cloned() else {
                app.cancel_modal();
                app.set_toast("Target pane closed; rename cancelled", true, Instant::now());
                return false;
            };
            let sanitized = sanitize_agent_name(&app.rename_input);
            let optimistic = (!sanitized.is_empty()).then_some(sanitized.clone());
            app.apply_optimistic_rename(&pane.key, optimistic);
            app.cancel_modal();
            spawn_rename_agent(pane, sanitized, supervisor, action_tx.clone());
            false
        }
        UiCommand::EnterLifecycle => {
            if !app.enter_lifecycle() {
                app.set_toast("No pane selected", true, Instant::now());
                return false;
            }
            if let (Some(pane), Some(modal)) = (
                app.modal_target_pane().cloned(),
                app.lifecycle_modal.as_ref(),
            ) {
                spawn_inspect_worktree(pane, modal.generation, supervisor, lifecycle_tx.clone());
            }
            false
        }
        UiCommand::EnterHandoff => {
            let Some(generation) = app.enter_handoff() else {
                app.set_toast("No pane selected", true, Instant::now());
                return false;
            };
            if let Some(pane) = app.modal_target_pane().cloned() {
                spawn_inspect_handoff(
                    pane,
                    config.custom_agents.clone(),
                    generation,
                    supervisor,
                    launch_tx.clone(),
                );
            }
            false
        }
        UiCommand::HandoffNext => {
            app.handoff_next();
            false
        }
        UiCommand::HandoffPrev => {
            app.handoff_prev();
            false
        }
        UiCommand::HandoffTogglePrompt => {
            app.handoff_toggle_prompt();
            false
        }
        UiCommand::HandoffTogglePlacement => {
            app.handoff_toggle_placement();
            false
        }
        UiCommand::HandoffConfirm => {
            let Some((mut req, staged_prompt)) = app.build_handoff_submission() else {
                return false;
            };
            let generation = match app.handoff_modal.as_mut() {
                Some(modal) => {
                    modal.launching = true;
                    modal.error = None;
                    modal.generation
                }
                None => return false,
            };
            if app.layout.preview_inner.width >= 40 && app.layout.preview_inner.height >= 12 {
                req.initial_size = Some((
                    app.layout.preview_inner.width,
                    app.layout.preview_inner.height,
                ));
            }
            spawn_execute_handoff(
                req,
                staged_prompt,
                generation,
                supervisor,
                launch_tx.clone(),
            );
            false
        }
        UiCommand::LifecycleNext => {
            app.lifecycle_next_action();
            false
        }
        UiCommand::LifecyclePrev => {
            app.lifecycle_prev_action();
            false
        }
        UiCommand::LifecycleSelect(action) => {
            app.lifecycle_select_action(action);
            false
        }
        UiCommand::LifecycleToggleWorktree => {
            app.lifecycle_toggle_worktree();
            false
        }
        UiCommand::LifecycleToggleForceDirty => {
            app.lifecycle_toggle_force_dirty();
            false
        }
        UiCommand::LifecycleConfirm => {
            let Some(pane) = app.modal_target_pane().cloned() else {
                app.cancel_modal();
                app.set_toast("Target pane closed; action cancelled", true, Instant::now());
                return false;
            };
            let Some(action) = app.lifecycle_modal.as_ref().map(|m| m.action) else {
                app.cancel_modal();
                return false;
            };
            match app.lifecycle_confirm_guard() {
                LifecycleConfirmGuard::NoTarget => {
                    app.cancel_modal();
                    app.set_toast("Target pane closed; action cancelled", true, Instant::now());
                }
                LifecycleConfirmGuard::NeedsDirtyWorktreeForce(count) => {
                    app.set_toast(
                        format!(
                            "Worktree has {count} uncommitted change(s); press [f] to force-remove or [Space] to uncheck"
                        ),
                        true,
                        Instant::now(),
                    );
                }
                LifecycleConfirmGuard::Ready(worktree_req) => {
                    app.cancel_modal();
                    spawn_session_lifecycle(
                        pane,
                        action,
                        worktree_req,
                        supervisor,
                        Arc::clone(config),
                        action_tx.clone(),
                    );
                }
            }
            false
        }
        UiCommand::TogglePinPane => {
            let pinned_label = app
                .selected_pane()
                .map(|p| format!("{} ({})", p.agent, p.key.pane_id));
            if app.selected_key.is_none() {
                app.set_toast("No pane selected", true, Instant::now());
            } else if app.toggle_pin_selected() {
                let target = pinned_label.unwrap_or_else(|| "pane".to_string());
                app.set_toast(
                    format!("Pinned {target} — select another agent for split view"),
                    false,
                    Instant::now(),
                );
            } else {
                app.set_toast("Unpinned split preview pane", false, Instant::now());
            }
            false
        }
        UiCommand::TogglePinnedFocus => {
            if !app.toggle_pinned_focus() {
                app.set_toast(
                    "Pin a pane with [p] and select another pane to toggle split focus",
                    false,
                    Instant::now(),
                );
            }
            false
        }
        UiCommand::ToggleFavorite => {
            match app.toggle_selected_favorite() {
                Some(true) => {
                    persist_session_meta(app);
                    app.set_toast("Pinned session as favorite (*)", false, Instant::now());
                }
                Some(false) => {
                    persist_session_meta(app);
                    app.set_toast("Removed favorite from session", false, Instant::now());
                }
                None => {
                    app.set_toast("No pane selected", true, Instant::now());
                }
            }
            false
        }
        UiCommand::EnterSessionMeta => {
            if !app.enter_session_meta() {
                app.set_toast("No pane selected", true, Instant::now());
            }
            false
        }
        UiCommand::ToggleGroupCollapse => {
            match app.toggle_selected_group_collapse() {
                Some((group, true)) => {
                    persist_session_meta(app);
                    app.set_toast(
                        format!("Collapsed group '{group}' (press Z to expand)"),
                        false,
                        Instant::now(),
                    );
                }
                Some((group, false)) => {
                    persist_session_meta(app);
                    app.set_toast(format!("Expanded group '{group}'"), false, Instant::now());
                }
                None => {
                    app.set_toast("Assign a group with [M] first", false, Instant::now());
                }
            }
            false
        }
        UiCommand::ExpandAllGroups => {
            let count = app.expand_all_groups();
            if count > 0 {
                persist_session_meta(app);
                app.set_toast(
                    format!("Expanded {count} collapsed group(s)"),
                    false,
                    Instant::now(),
                );
            } else {
                app.set_toast("No groups are collapsed", false, Instant::now());
            }
            false
        }
        UiCommand::SessionMetaSwitchField => {
            app.session_meta_switch_field();
            false
        }
        UiCommand::SessionMetaChar(ch) => {
            app.session_meta_insert_char(ch);
            false
        }
        UiCommand::SessionMetaBackspace => {
            app.session_meta_backspace();
            false
        }
        UiCommand::SessionMetaDelete => {
            app.session_meta_delete();
            false
        }
        UiCommand::SessionMetaLeft => {
            app.session_meta_move_left();
            false
        }
        UiCommand::SessionMetaRight => {
            app.session_meta_move_right();
            false
        }
        UiCommand::SessionMetaHome => {
            app.session_meta_move_home();
            false
        }
        UiCommand::SessionMetaEnd => {
            app.session_meta_move_end();
            false
        }
        UiCommand::SessionMetaClear => {
            app.session_meta_clear_field();
            false
        }
        UiCommand::SessionMetaDeleteWord => {
            app.session_meta_delete_word();
            false
        }
        UiCommand::SessionMetaSubmit => {
            if app.commit_session_meta() {
                persist_session_meta(app);
                app.set_toast("Saved session group and note", false, Instant::now());
            } else {
                app.set_toast("Target pane closed; save cancelled", true, Instant::now());
            }
            false
        }
        UiCommand::EnterSearch => {
            app.enter_search();
            false
        }
        UiCommand::SearchChar(ch) => {
            app.search_insert_char(ch);
            false
        }
        UiCommand::SearchBackspace => {
            app.search_backspace();
            false
        }
        UiCommand::SearchDelete => {
            app.search_delete();
            false
        }
        UiCommand::SearchLeft => {
            app.search_move_left();
            false
        }
        UiCommand::SearchRight => {
            app.search_move_right();
            false
        }
        UiCommand::SearchHome => {
            app.search_move_home();
            false
        }
        UiCommand::SearchEnd => {
            app.search_move_end();
            false
        }
        UiCommand::SearchClear => {
            app.search_clear_input();
            false
        }
        UiCommand::SearchDeleteWord => {
            app.search_delete_word();
            false
        }
        UiCommand::SearchLock => {
            app.lock_search();
            false
        }
        UiCommand::SearchCancel => {
            app.clear_active_search();
            false
        }
        UiCommand::PreviewSearchNext => {
            if app.has_active_preview_search() {
                if app.preview_search_next().is_none() {
                    app.set_toast("No matching lines in preview", false, Instant::now());
                }
            } else if let Some(key) = app.select_next_attention() {
                if let Some(ack_key) = app.unacked_done_key(&key) {
                    supervisor.acknowledge(&ack_key);
                }
            } else {
                app.set_toast("No panes currently need attention", false, Instant::now());
            }
            false
        }
        UiCommand::PreviewSearchPrev => {
            if app.has_active_preview_search() {
                if app.preview_search_prev().is_none() {
                    app.set_toast("No matching lines in preview", false, Instant::now());
                }
            } else {
                app.enter_launch();
            }
            false
        }
        UiCommand::EnterQuickAction => {
            if !app.enter_quick_action() {
                app.set_toast("No pane selected", true, Instant::now());
            }
            false
        }
        UiCommand::EnterLaunch => {
            app.enter_launch();
            false
        }
        UiCommand::CancelModal => {
            app.cancel_modal();
            false
        }
        UiCommand::ToggleHelp => {
            app.mode = if app.mode == InputMode::Help {
                InputMode::Browse
            } else {
                InputMode::Help
            };
            false
        }
        UiCommand::CycleFilter => {
            app.cycle_filter();
            false
        }
        UiCommand::ToggleSort => {
            app.toggle_sort();
            false
        }
        UiCommand::CycleTheme => {
            let next = app.cycle_theme();
            app.set_toast(format!("Theme: {}", next.as_str()), false, Instant::now());
            false
        }
        UiCommand::TogglePreviewWrap => {
            let enabled = app.toggle_preview_wrap();
            let msg = if enabled {
                "Preview wrap ON"
            } else {
                "Preview wrap OFF (raw pane lines)"
            };
            app.set_toast(msg, false, Instant::now());
            false
        }
        UiCommand::ForceRefresh => {
            let _ = terminal.clear();
            app.last_synced_pane_size = None;
            app.resize_sync_not_before = None;
            supervisor.refresh_now();
            if app.diff_view.open {
                trigger_diff_fetch(app, supervisor, diff_tx);
            }
            app.set_toast("Refreshing all hosts...", false, Instant::now());
            false
        }
        UiCommand::JumpLocal => {
            let Some(pane) = app.selected_pane().cloned() else {
                app.set_toast("No pane selected", true, Instant::now());
                return false;
            };
            if pane.key.host != "local" {
                app.set_toast(
                    format!(
                        "Jump is local-only; press [c] to copy locator for {}",
                        pane.key.host
                    ),
                    true,
                    Instant::now(),
                );
                return false;
            }
            spawn_jump_local(pane, action_tx.clone());
            false
        }
        UiCommand::CopyLocator => {
            let Some(pane) = app.selected_pane().cloned() else {
                app.set_toast("No pane selected", true, Instant::now());
                return false;
            };
            let ssh_target = app.ssh_target_for(&pane.key.host).map(ToString::to_string);
            spawn_copy_locator(pane, ssh_target, action_tx.clone());
            false
        }
        UiCommand::ResizeSplitLeft => {
            app.adjust_split_percent(-3);
            app.resize_sync_not_before = Some(Instant::now() + Duration::from_millis(250));
            false
        }
        UiCommand::ResizeSplitRight => {
            app.adjust_split_percent(3);
            app.resize_sync_not_before = Some(Instant::now() + Duration::from_millis(250));
            false
        }
        UiCommand::ToggleMouseCapture => {
            app.mouse_capture_enabled = !app.mouse_capture_enabled;
            let result = if app.mouse_capture_enabled {
                execute!(terminal.backend_mut(), EnableMouseCapture)
            } else {
                execute!(terminal.backend_mut(), DisableMouseCapture)
            };
            if let Err(err) = result {
                app.mouse_capture_enabled = !app.mouse_capture_enabled;
                app.set_toast(
                    format!("Failed to toggle mouse capture: {err}"),
                    true,
                    Instant::now(),
                );
            } else if app.mouse_capture_enabled {
                app.set_toast("Mouse capture ON", false, Instant::now());
            } else {
                app.set_toast(
                    "Mouse capture OFF (native terminal selection)",
                    false,
                    Instant::now(),
                );
            }
            false
        }
        UiCommand::CopyPreviewSelection => {
            if let Some(text) = app.selected_preview_text() {
                spawn_copy_selection(text, action_tx.clone());
            }
            false
        }
        UiCommand::ClearPreviewSelection => {
            if app.preview_selection.is_some() {
                app.clear_preview_selection();
            } else {
                app.clear_roster_search();
            }
            false
        }
        UiCommand::EnterVisual(sel_mode) => {
            if !app.enter_visual(sel_mode) {
                app.set_toast("No preview content to select", true, Instant::now());
            }
            false
        }
        UiCommand::ToggleVisualMode(sel_mode) => {
            app.toggle_visual_mode(sel_mode);
            false
        }
        UiCommand::ExitVisual => {
            app.exit_visual();
            false
        }
        UiCommand::VisualMoveLeft => {
            app.visual_move_left();
            false
        }
        UiCommand::VisualMoveRight => {
            app.visual_move_right();
            false
        }
        UiCommand::VisualMoveUp => {
            app.visual_move_up(1);
            false
        }
        UiCommand::VisualMoveDown => {
            app.visual_move_down(1);
            false
        }
        UiCommand::VisualLineStart => {
            app.visual_line_start();
            false
        }
        UiCommand::VisualLineEnd => {
            app.visual_line_end();
            false
        }
        UiCommand::VisualWordNext => {
            app.visual_word_next();
            false
        }
        UiCommand::VisualWordPrev => {
            app.visual_word_prev();
            false
        }
        UiCommand::VisualPageUp => {
            let step = app.preview_page_step() as usize;
            app.visual_move_up(step);
            false
        }
        UiCommand::VisualPageDown => {
            let step = app.preview_page_step() as usize;
            app.visual_move_down(step);
            false
        }
        UiCommand::VisualHalfPageUp => {
            let step = app.preview_half_page_step() as usize;
            app.visual_move_up(step);
            false
        }
        UiCommand::VisualHalfPageDown => {
            let step = app.preview_half_page_step() as usize;
            app.visual_move_down(step);
            false
        }
        UiCommand::VisualChordG => {
            if app.pending_g_chord {
                app.pending_g_chord = false;
                app.visual_jump_top();
            } else {
                app.pending_g_chord = true;
            }
            false
        }
        UiCommand::VisualBottom => {
            app.visual_jump_bottom();
            false
        }
        UiCommand::VisualYank => {
            if let Some(text) = app.selected_preview_text() {
                app.exit_visual();
                spawn_copy_selection(text, action_tx.clone());
            } else {
                app.exit_visual();
                app.set_toast("Nothing selected", true, Instant::now());
            }
            false
        }
        UiCommand::SendQuickKey(quick_key) => {
            let Some(pane) = app.modal_target_pane().cloned() else {
                app.cancel_modal();
                app.set_toast("Target pane closed; action cancelled", true, Instant::now());
                return false;
            };
            if !quick_key.keeps_modal_open() {
                app.cancel_modal();
            }
            spawn_send_quick_key(
                pane,
                quick_key,
                supervisor,
                Arc::clone(config),
                action_tx.clone(),
            );
            false
        }
        UiCommand::ComposeChar(ch) => {
            app.composer_insert_char(ch);
            false
        }
        UiCommand::ComposeNewline => {
            app.composer_insert_newline();
            false
        }
        UiCommand::ComposeBackspace => {
            app.composer_backspace();
            false
        }
        UiCommand::ComposeDelete => {
            app.composer_delete();
            false
        }
        UiCommand::ComposeLeft => {
            app.composer_move_left();
            false
        }
        UiCommand::ComposeRight => {
            app.composer_move_right();
            false
        }
        UiCommand::ComposeUp => {
            app.composer_move_up();
            false
        }
        UiCommand::ComposeDown => {
            app.composer_move_down();
            false
        }
        UiCommand::ComposeHome => {
            app.composer_move_home();
            false
        }
        UiCommand::ComposeEnd => {
            app.composer_move_end();
            false
        }
        UiCommand::ComposePasteClipboard => {
            spawn_clipboard_paste(paste_tx.clone(), false);
            false
        }
        UiCommand::ComposeRemoveLastAttachment => {
            if let Some(removed) = app.composer_remove_last_attachment() {
                app.set_toast(
                    format!("Removed image: {}", removed.filename),
                    false,
                    Instant::now(),
                );
            } else {
                app.set_toast("No attached images to remove", false, Instant::now());
            }
            false
        }
        UiCommand::ComposeSubmit => {
            let Some(pane) = app.modal_target_pane().cloned() else {
                app.cancel_modal();
                app.set_toast("Target pane closed; action cancelled", true, Instant::now());
                return false;
            };
            let text = app.composer_text();
            let attachments = app.composer_attachments.clone();
            if text.trim().is_empty() && attachments.is_empty() {
                app.set_toast("Prompt is empty", true, Instant::now());
                return false;
            }
            app.cancel_modal();
            spawn_send_prompt(
                pane,
                text,
                attachments,
                supervisor,
                Arc::clone(config),
                action_tx.clone(),
            );
            false
        }
        UiCommand::LaunchUp => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.move_up();
            }
            false
        }
        UiCommand::LaunchDown => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.move_down();
            }
            false
        }
        UiCommand::LaunchTab => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.handle_tab();
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchBack => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.go_back();
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchBackspace => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.handle_backspace();
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchDeleteWord => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.handle_delete_word();
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchClearInput => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.handle_clear_input();
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchChar(ch) => {
            if let Some(modal) = app.launch_modal.as_mut() {
                modal.handle_char(ch);
                maybe_spawn_dir_listing(modal, supervisor, launch_tx);
            }
            false
        }
        UiCommand::LaunchConfirm => {
            let transition = app
                .launch_modal
                .as_mut()
                .map(|m| m.confirm())
                .unwrap_or(LaunchTransition::Stay);
            match transition {
                LaunchTransition::Stay => {
                    if let Some(modal) = app.launch_modal.as_mut() {
                        maybe_spawn_dir_listing(modal, supervisor, launch_tx);
                    }
                }
                LaunchTransition::InspectHost { host, generation } => {
                    let known_dirs = app.known_dirs_for_host(&host);
                    spawn_inspect_host(
                        host,
                        known_dirs,
                        config.custom_agents.clone(),
                        generation,
                        supervisor,
                        launch_tx.clone(),
                    );
                }
                LaunchTransition::InspectDir {
                    host,
                    raw_dir,
                    generation,
                } => {
                    let selected_agent = app
                        .launch_modal
                        .as_ref()
                        .and_then(|m| m.selected_agent())
                        .map(|a| a.kind.clone());
                    spawn_inspect_dir(
                        host,
                        raw_dir,
                        selected_agent,
                        generation,
                        supervisor,
                        launch_tx.clone(),
                    );
                }
                LaunchTransition::Execute {
                    mut req,
                    generation,
                } => {
                    req.initial_size = Some(resolve_launch_pane_size(app.layout.preview_inner));
                    spawn_execute_launch(req, generation, supervisor, launch_tx.clone());
                }
            }
            false
        }
    }
}

fn maybe_spawn_dir_listing(
    modal: &mut crate::ui::launch_modal::LaunchModalState,
    supervisor: &SupervisorHandle,
    tx: &mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some((host, parent, generation)) = modal.take_needed_dir_listing() else {
        return;
    };
    let Some(transport) = supervisor.transport_for(&host) else {
        modal.dir_listing_inflight = None;
        return;
    };
    let tx = tx.clone();
    tokio::spawn(async move {
        let result = list_subdirs_for_launch(transport.as_ref(), &parent)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::DirListed { generation, result });
    });
}

fn maybe_spawn_github_issues(
    modal: &mut crate::ui::launch_modal::LaunchModalState,
    supervisor: &SupervisorHandle,
    tx: &mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some((host, repo_dir, generation)) = modal.take_needed_github_issues() else {
        return;
    };
    let Some(transport) = supervisor.transport_for(&host) else {
        modal.github_issues_loading = false;
        return;
    };
    let tx = tx.clone();
    tokio::spawn(async move {
        let issues = tokio::time::timeout(
            Duration::from_secs(8),
            fetch_github_issues(transport.as_ref(), &repo_dir, 20),
        )
        .await
        .unwrap_or_default();
        let _ = tx.send(LaunchAsyncOutcome::GithubIssuesLoaded { generation, issues });
    });
}

fn spawn_inspect_handoff(
    pane: TrackedPane,
    custom_agents: Vec<CustomAgentConfig>,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = tx.send(LaunchAsyncOutcome::HandoffInspected {
            generation,
            result: Err(format!("Host '{}' is unavailable", pane.key.host)),
        });
        return;
    };
    let cwd = pane.raw.pane_current_path.clone();
    tokio::spawn(async move {
        let result = inspect_handoff_source(transport.as_ref(), &cwd, &custom_agents)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::HandoffInspected { generation, result });
    });
}

fn spawn_execute_handoff(
    req: LaunchRequest,
    staged_prompt: Option<String>,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&req.host) else {
        let _ = tx.send(LaunchAsyncOutcome::HandoffLaunched {
            generation,
            staged_prompt,
            result: Err(format!("Host '{}' is unavailable", req.host)),
        });
        return;
    };
    tokio::spawn(async move {
        let result = execute_launch(transport.as_ref(), &req)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::HandoffLaunched {
            generation,
            staged_prompt,
            result,
        });
    });
}

fn spawn_inspect_host(
    host: String,
    known_dirs: Vec<String>,
    custom_agents: Vec<CustomAgentConfig>,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&host) else {
        let _ = tx.send(LaunchAsyncOutcome::HostInspected {
            generation,
            result: Err(format!("Host '{host}' is unavailable")),
        });
        return;
    };
    tokio::spawn(async move {
        let result = inspect_host_for_launch(transport.as_ref(), &known_dirs, &custom_agents)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::HostInspected { generation, result });
    });
}

fn maybe_sync_detached_launched_pane(
    app: &mut AppState,
    supervisor: &SupervisorHandle,
    tx: &mpsc::UnboundedSender<LaunchAsyncOutcome>,
    now: Instant,
) {
    if app.mode != InputMode::Browse || app.drag_state != DragState::None {
        return;
    }
    if app.resize_sync_not_before.is_some_and(|ready| now < ready) {
        return;
    }
    app.resize_sync_not_before = None;

    let Some(pane) = app.selected_pane().cloned() else {
        return;
    };
    if !pane.raw.atm_launched || pane.raw.session_attached {
        return;
    }

    let inner = app.layout.preview_inner;
    if inner.width < 40 || inner.height < 12 {
        return;
    }
    let cols = inner.width;
    let rows = inner.height;

    if pane.raw.pane_width == cols && pane.raw.pane_height == rows {
        app.last_synced_pane_size = Some((pane.key, cols, rows));
        return;
    }
    if app
        .last_synced_pane_size
        .as_ref()
        .is_some_and(|(k, c, r)| k == &pane.key && *c == cols && *r == rows)
    {
        return;
    }

    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        return;
    };
    app.last_synced_pane_size = Some((pane.key.clone(), cols, rows));
    let pane_id = pane.key.pane_id.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        match resize_detached_launched_pane(transport.as_ref(), &pane_id, cols, rows).await {
            Ok(DetachedResizeOutcome::Resized) => {
                let _ = tx.send(LaunchAsyncOutcome::DetachedPaneResized);
            }
            Ok(_) => {}
            Err(err) => {
                debug!("detached pane resize sync skipped for {pane_id}: {err}");
            }
        }
    });
}

fn spawn_inspect_dir(
    host: String,
    raw_dir: String,
    agent: Option<crate::model::AgentKind>,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&host) else {
        let _ = tx.send(LaunchAsyncOutcome::DirInspected {
            generation,
            result: Err(format!("Host '{host}' is unavailable")),
        });
        return;
    };
    tokio::spawn(async move {
        let result = inspect_dir_for_launch_for_agent(transport.as_ref(), &raw_dir, agent.as_ref())
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::DirInspected { generation, result });
    });
}

fn resolve_launch_pane_size(preview_inner: ratatui::layout::Rect) -> (u16, u16) {
    let cols = if preview_inner.width >= 40 {
        preview_inner.width
    } else {
        118
    };
    let rows = if preview_inner.height >= 12 {
        preview_inner.height
    } else {
        40
    };
    (cols, rows)
}

fn spawn_execute_launch(
    req: LaunchRequest,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LaunchAsyncOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&req.host) else {
        let _ = tx.send(LaunchAsyncOutcome::Launched {
            generation,
            result: Err(format!("Host '{}' is unavailable", req.host)),
        });
        return;
    };
    tokio::spawn(async move {
        let result = execute_launch(transport.as_ref(), &req)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LaunchAsyncOutcome::Launched { generation, result });
    });
}

fn persist_session_meta(app: &mut AppState) {
    if let Err(err) = app.session_meta.save_to(&session_meta_path()) {
        warn!(error = %err, "failed to persist session metadata");
        app.set_toast(
            format!("Failed to save session metadata: {err}"),
            true,
            Instant::now(),
        );
    }
}

fn spawn_inspect_worktree(
    pane: TrackedPane,
    generation: u64,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<LifecycleWorktreeOutcome>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = tx.send(LifecycleWorktreeOutcome {
            generation,
            result: Err(format!("Host '{}' is unavailable", pane.key.host)),
        });
        return;
    };
    let pane_path = pane.raw.pane_current_path.clone();
    tokio::spawn(async move {
        let result = inspect_pane_worktree(transport.as_ref(), &pane_path)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(LifecycleWorktreeOutcome { generation, result });
    });
}

fn spawn_session_lifecycle(
    pane: TrackedPane,
    action: SessionLifecycleAction,
    remove_worktree: Option<WorktreeRemovalRequest>,
    supervisor: &SupervisorHandle,
    config: Arc<Config>,
    action_tx: mpsc::UnboundedSender<ActionFeedback>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = action_tx.send(ActionFeedback {
            message: format!("Host '{}' is unavailable", pane.key.host),
            is_error: true,
            trigger_refresh: false,
            terminal_alert: None,
        });
        return;
    };

    tokio::spawn(async move {
        let target = pane.key.to_string();
        let session = pane.raw.session_name.clone();
        match execute_session_lifecycle(
            transport.as_ref(),
            &pane.key.pane_id,
            &session,
            action,
            remove_worktree,
            &config,
        )
        .await
        {
            Ok(outcome) => {
                debug!(target = %target, action = ?outcome.action, "session lifecycle action completed");
                let wt_note = match outcome.removed_worktree {
                    Some(wt) => format!(" and removed worktree {wt}"),
                    None => String::new(),
                };
                let verb = match outcome.action {
                    SessionLifecycleAction::GracefulStop => "Stopped",
                    SessionLifecycleAction::KillPane => "Killed pane",
                    SessionLifecycleAction::KillSession => "Killed session",
                };
                let _ = action_tx.send(ActionFeedback {
                    message: format!("{verb} {target} ({}){wt_note}", outcome.agent),
                    is_error: false,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
            Err(err) => {
                warn!(target = %target, action = ?action, error = %err, "session lifecycle action failed");
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Close failed ({target}): {err}"),
                    is_error: true,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
        }
    });
}

fn spawn_send_quick_key(
    pane: TrackedPane,
    quick_key: QuickKey,
    supervisor: &SupervisorHandle,
    config: Arc<Config>,
    action_tx: mpsc::UnboundedSender<ActionFeedback>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = action_tx.send(ActionFeedback {
            message: format!("Host '{}' is unavailable", pane.key.host),
            is_error: true,
            trigger_refresh: false,
            terminal_alert: None,
        });
        return;
    };

    tokio::spawn(async move {
        let label = quick_key.display_label();
        let target = pane.key.to_string();
        match send_quick_key(transport.as_ref(), &pane.key.pane_id, quick_key, &config).await {
            Ok(_) => {
                debug!(target = %target, key = %label, "sent quick key");
                if quick_key.keeps_modal_open() {
                    // Brief pause so the remote TUI updates its button highlight before refresh.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Sent '{label}' to {target}"),
                    is_error: false,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
            Err(err) => {
                warn!(target = %target, key = %label, error = %err, "failed to send quick key");
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Send failed ({target}): {err}"),
                    is_error: true,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
        }
    });
}

fn spawn_send_prompt(
    pane: TrackedPane,
    text: String,
    attachments: Vec<ImageAttachment>,
    supervisor: &SupervisorHandle,
    config: Arc<Config>,
    action_tx: mpsc::UnboundedSender<ActionFeedback>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = action_tx.send(ActionFeedback {
            message: format!("Host '{}' is unavailable", pane.key.host),
            is_error: true,
            trigger_refresh: false,
            terminal_alert: None,
        });
        return;
    };

    tokio::spawn(async move {
        let target = pane.key.to_string();
        let img_count = attachments.len();
        match send_prompt_with_attachments(
            transport.as_ref(),
            &pane.key.pane_id,
            &text,
            &attachments,
            &config,
        )
        .await
        {
            Ok(_) => {
                debug!(target = %target, images = img_count, "sent prompt");
                let message = if img_count == 0 {
                    format!("Sent prompt to {target}")
                } else if img_count == 1 {
                    format!("Sent prompt + 1 image to {target}")
                } else {
                    format!("Sent prompt + {img_count} images to {target}")
                };
                let _ = action_tx.send(ActionFeedback {
                    message,
                    is_error: false,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
            Err(err) => {
                warn!(target = %target, error = %err, "failed to send prompt");
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Prompt failed ({target}): {err}"),
                    is_error: true,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
        }
    });
}

fn spawn_jump_local(pane: TrackedPane, action_tx: mpsc::UnboundedSender<ActionFeedback>) {
    tokio::spawn(async move {
        let target = format!(
            "{}:{}.{} ({})",
            pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index, pane.raw.pane_id
        );
        match jump_to_local_pane(
            &pane.raw.session_name,
            pane.raw.window_index,
            &pane.raw.pane_id,
        )
        .await
        {
            Ok(()) => {
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Jumped to {target}"),
                    is_error: false,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
            Err(err) => {
                let _ = action_tx.send(ActionFeedback {
                    message: err.to_string(),
                    is_error: true,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
        }
    });
}

fn spawn_copy_locator(
    pane: TrackedPane,
    ssh_target: Option<String>,
    action_tx: mpsc::UnboundedSender<ActionFeedback>,
) {
    tokio::spawn(async move {
        let locator = format_pane_locator(&pane, ssh_target.as_deref());
        let target = pane.key.to_string();
        match copy_to_clipboard(&locator).await {
            Ok(()) => {
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Copied locator for {target}"),
                    is_error: false,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
            Err(_) => {
                let osc52 = osc52_clipboard_sequence(&locator);
                let _ = action_tx.send(ActionFeedback {
                    message: format!("Copied locator for {target} (OSC 52)"),
                    is_error: false,
                    trigger_refresh: false,
                    terminal_alert: Some(TerminalAlert::Osc52(osc52)),
                });
            }
        }
    });
}

fn spawn_copy_selection(text: String, action_tx: mpsc::UnboundedSender<ActionFeedback>) {
    tokio::spawn(async move {
        let char_count = text.chars().count();
        let line_count = text.lines().count().max(1);
        let summary = if line_count > 1 {
            format!("Copied {char_count} chars ({line_count} lines)")
        } else {
            format!("Copied {char_count} chars")
        };
        match copy_to_clipboard(&text).await {
            Ok(()) => {
                let _ = action_tx.send(ActionFeedback {
                    message: summary,
                    is_error: false,
                    trigger_refresh: false,
                    terminal_alert: None,
                });
            }
            Err(_) => {
                let osc52 = osc52_clipboard_sequence(&text);
                let _ = action_tx.send(ActionFeedback {
                    message: format!("{summary} (OSC 52)"),
                    is_error: false,
                    trigger_refresh: false,
                    terminal_alert: Some(TerminalAlert::Osc52(osc52)),
                });
            }
        }
    });
}

fn attach_image_to_composer(app: &mut AppState, img: ImageAttachment) {
    let name = img.filename.clone();
    let size = img.format_size();
    if app.composer_add_attachment(img) {
        app.set_toast(
            format!("Attached image: {name} ({size})"),
            false,
            Instant::now(),
        );
    } else {
        app.set_toast(
            format!("Maximum of {MAX_COMPOSER_ATTACHMENTS} images already attached"),
            true,
            Instant::now(),
        );
    }
}

fn handle_pasted_text_in_composer(app: &mut AppState, text: &str) {
    match try_load_image_from_pasted_path(text) {
        Ok(Some(img)) => attach_image_to_composer(app, img),
        Ok(None) => app.composer_insert_str(text),
        Err(err) => app.set_toast(err.to_string(), true, Instant::now()),
    }
}

fn handle_pasted_text_in_browse(app: &mut AppState, text: &str) {
    match try_load_image_from_pasted_path(text) {
        Ok(Some(img)) => {
            if app.enter_compose() {
                attach_image_to_composer(app, img);
            }
        }
        Ok(None) => {
            if app.enter_compose() {
                app.composer_insert_str(text);
                app.set_toast(
                    "Pasted into composer (Enter to send, Esc to cancel)",
                    false,
                    Instant::now(),
                );
            }
        }
        Err(err) => app.set_toast(err.to_string(), true, Instant::now()),
    }
}

fn spawn_rename_agent(
    pane: TrackedPane,
    new_name: String,
    supervisor: &SupervisorHandle,
    tx: mpsc::UnboundedSender<ActionFeedback>,
) {
    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        let _ = tx.send(ActionFeedback {
            message: format!("No transport available for host '{}'", pane.key.host),
            is_error: true,
            trigger_refresh: false,
            terminal_alert: None,
        });
        return;
    };

    tokio::spawn(async move {
        match rename_agent_pane(transport.as_ref(), &pane.key.pane_id, &new_name).await {
            Ok(Some(name)) => {
                let _ = tx.send(ActionFeedback {
                    message: format!("Renamed {} to \"{name}\"", pane.key),
                    is_error: false,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
            Ok(None) => {
                let _ = tx.send(ActionFeedback {
                    message: format!("Reset custom name for {}", pane.key),
                    is_error: false,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
            Err(err) => {
                let _ = tx.send(ActionFeedback {
                    message: format!("Rename failed: {err}"),
                    is_error: true,
                    trigger_refresh: true,
                    terminal_alert: None,
                });
            }
        }
    });
}

fn spawn_clipboard_paste(
    paste_tx: mpsc::UnboundedSender<ClipboardReadOutcome>,
    open_composer_if_browse: bool,
) {
    tokio::spawn(async move {
        let result = read_clipboard_content()
            .await
            .map_err(|err| format!("Paste failed: {err}"));
        let _ = paste_tx.send(ClipboardReadOutcome {
            open_composer_if_browse,
            result,
        });
    });
}

fn maybe_refresh_diff_for_selected(
    app: &mut AppState,
    supervisor: &SupervisorHandle,
    diff_tx: &mpsc::UnboundedSender<DiffAsyncOutcome>,
) -> bool {
    if !app.diff_view.open {
        return false;
    }
    if app.selected_key != app.diff_view.target_pane {
        app.diff_view.report = None;
        app.preview_scroll = Some(0);
        trigger_diff_fetch(app, supervisor, diff_tx);
        return true;
    }
    false
}

fn trigger_diff_fetch(
    app: &mut AppState,
    supervisor: &SupervisorHandle,
    diff_tx: &mpsc::UnboundedSender<DiffAsyncOutcome>,
) {
    let Some(pane) = app.selected_pane().cloned() else {
        app.diff_view.loading = false;
        app.diff_view.target_pane = None;
        app.diff_view.report = None;
        return;
    };
    let pane_key = pane.key.clone();
    let cwd = pane.raw.pane_current_path.clone();
    let scope = app.diff_view.scope;
    let generation = app.diff_view.begin_fetch(pane_key.clone());

    let Some(transport) = supervisor.transport_for(&pane.key.host) else {
        app.diff_view.apply_result(
            generation,
            &pane_key,
            Err(format!(
                "No transport available for host '{}'",
                pane.key.host
            )),
        );
        return;
    };

    let tx = diff_tx.clone();
    tokio::spawn(async move {
        let result = fetch_git_diff(transport.as_ref(), &cwd, scope)
            .await
            .map_err(|err| err.to_string());
        let _ = tx.send(DiffAsyncOutcome {
            generation,
            pane_key,
            result,
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_reader_handle_joins_cleanly_when_reader_respects_stop() {
        let handle = InputReaderHandle::spawn_with(|stop| {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
        });

        assert!(handle.stop_and_join(Duration::from_millis(300)));
    }

    #[test]
    fn input_reader_handle_returns_within_timeout_when_reader_is_stuck() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let handle = InputReaderHandle::spawn_with(move |_stop| {
            let _ = release_rx.recv();
        });

        let started = Instant::now();
        let joined = handle.stop_and_join(Duration::from_millis(40));
        let elapsed = started.elapsed();

        drop(release_tx);

        assert!(!joined);
        assert!(
            elapsed < Duration::from_millis(500),
            "bounded shutdown took too long: {elapsed:?}"
        );
    }
}
