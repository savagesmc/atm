use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio::task::JoinSet;
use tracing::debug;

use crate::config::Config;
use crate::detector::detect_pane;
use crate::git_diff::{
    compute_worktree_conflicts, scan_host_worktree_dirty_files, WorktreeConflict,
    WorktreeDirtyState,
};
use crate::github::{match_pane_pr_badges, scan_host_pr_statuses, HostPrScan, PanePrStatus};
use crate::model::{
    HostHealth, HostProbeResult, PaneKey, TmuxVersion, TrackedPane, UnmanagedAgent,
};
use crate::state::{StateEvent, StateTracker};
use crate::transport::local::LocalTransport;
use crate::transport::ssh::SshTransport;
use crate::transport::ssh_detect::{
    detect_active_ssh_hosts_with_cache, resolve_ssh_endpoint, CanonicalSshEndpoint, DetectedSshHost,
};
use crate::transport::HostTransport;

const SSH_DETECT_INTERVAL: Duration = Duration::from_secs(5);
const WORKTREE_CONFLICT_SCAN_INTERVAL: Duration = Duration::from_secs(10);
const PR_STATUS_INITIAL_DELAY: Duration = Duration::from_secs(6);
const PR_STATUS_SCAN_INTERVAL: Duration = Duration::from_secs(60);
const MIN_POLL_INTERVAL_MS: u64 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    pub name: String,
    pub ssh_target: Option<String>,
    pub is_local: bool,
    pub auto_detected: bool,
    pub health: HostHealth,
    pub tmux_version: Option<TmuxVersion>,
    pub agent_count: usize,
    pub last_ok: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    pub hosts: Vec<HostInfo>,
    pub panes: Vec<TrackedPane>,
    #[serde(default)]
    pub unmanaged_agents: Vec<UnmanagedAgent>,
    #[serde(default)]
    pub worktree_conflicts: Vec<WorktreeConflict>,
    #[serde(default)]
    pub pr_statuses: Vec<PanePrStatus>,
    pub updated_at: DateTime<Utc>,
}

impl Default for DashboardSnapshot {
    fn default() -> Self {
        Self {
            hosts: Vec::new(),
            panes: Vec::new(),
            unmanaged_agents: Vec::new(),
            worktree_conflicts: Vec::new(),
            pr_statuses: Vec::new(),
            updated_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SupervisorEvent {
    State(StateEvent),
    HostOffline { host: String, error: String },
    HostRecovered { host: String },
}

pub struct InitialHost {
    pub transport: Arc<dyn HostTransport>,
    pub ssh_target: Option<String>,
    pub auto_detected: bool,
    pub poll_interval: Duration,
}

pub struct SupervisorHandle {
    pub snapshot_rx: watch::Receiver<DashboardSnapshot>,
    pub events_rx: broadcast::Receiver<SupervisorEvent>,
    events_tx: broadcast::Sender<SupervisorEvent>,
    refresh_notify: Arc<Notify>,
    refresh_epoch: Arc<AtomicU64>,
    watched_panes_tx: watch::Sender<HashSet<PaneKey>>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    shutdown_tx: watch::Sender<bool>,
    transports: Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>>,
}

impl SupervisorHandle {
    pub fn refresh_now(&self) {
        self.refresh_epoch.fetch_add(1, Ordering::SeqCst);
        self.refresh_notify.notify_waiters();
    }

    pub fn snapshot(&self) -> DashboardSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<SupervisorEvent> {
        self.events_tx.subscribe()
    }

    pub fn set_selected_pane(&self, key: Option<PaneKey>) {
        let mut set = HashSet::new();
        if let Some(k) = key {
            set.insert(k);
        }
        self.set_watched_panes(set);
    }

    pub fn set_watched_panes(&self, keys: HashSet<PaneKey>) {
        let _ = self.watched_panes_tx.send_if_modified(|current| {
            if *current == keys {
                false
            } else {
                *current = keys;
                true
            }
        });
    }

    pub fn acknowledge(&self, key: &PaneKey) {
        let _ = self.cmd_tx.send(CoordinatorMsg::Acknowledge(key.clone()));
    }

    pub fn transport_for(&self, host: &str) -> Option<Arc<dyn HostTransport>> {
        let guard = self.transports.read().ok()?;
        guard.get(host).cloned()
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.cmd_tx.send(CoordinatorMsg::Shutdown);
        self.refresh_notify.notify_waiters();
    }
}

pub struct Supervisor;

impl Supervisor {
    pub fn spawn(config: Config, extra_hosts: Vec<String>) -> SupervisorHandle {
        let initial_hosts = build_initial_hosts(&config, &extra_hosts);
        Self::spawn_with_transports(config, initial_hosts)
    }

    pub fn spawn_with_transports(
        config: Config,
        initial_hosts: Vec<InitialHost>,
    ) -> SupervisorHandle {
        let refresh_notify = Arc::new(Notify::new());
        let refresh_epoch = Arc::new(AtomicU64::new(0));
        let (watched_panes_tx, watched_panes_rx) =
            watch::channel::<HashSet<PaneKey>>(HashSet::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<CoordinatorMsg>();
        let (events_tx, events_rx) = broadcast::channel::<SupervisorEvent>(256);
        let transports: Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let mut managed_hosts: HashMap<String, ManagedHost> = HashMap::new();

        for host in initial_hosts {
            let name = host.transport.host_name().to_string();
            let is_local = host.transport.is_local();

            if let Ok(mut guard) = transports.write() {
                guard.insert(name.clone(), Arc::clone(&host.transport));
            }

            let (stop_tx, stop_rx) = watch::channel(false);
            let (known_panes_tx, known_panes_rx) = watch::channel(Vec::new());

            spawn_host_worker(
                Arc::clone(&host.transport),
                host.poll_interval,
                config.preview_scrollback_lines,
                known_panes_rx,
                watched_panes_rx.clone(),
                cmd_tx.clone(),
                Arc::clone(&refresh_notify),
                Arc::clone(&refresh_epoch),
                stop_rx,
            );

            managed_hosts.insert(
                name.clone(),
                ManagedHost {
                    info: HostInfo {
                        name,
                        ssh_target: host.ssh_target,
                        is_local,
                        auto_detected: host.auto_detected,
                        health: HostHealth::Connecting,
                        tmux_version: None,
                        agent_count: 0,
                        last_ok: None,
                    },
                    stop_tx,
                    known_panes_tx,
                    ssh_present: true,
                    unmanaged_agents: Vec::new(),
                    dirty_worktrees: Vec::new(),
                    pr_scan: HostPrScan::default(),
                    canonical_endpoint: None,
                },
            );
        }

        let initial_snapshot = DashboardSnapshot {
            hosts: sorted_host_infos(&managed_hosts),
            panes: Vec::new(),
            unmanaged_agents: Vec::new(),
            worktree_conflicts: Vec::new(),
            pr_statuses: Vec::new(),
            updated_at: Utc::now(),
        };
        let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);

        {
            let scan_snapshot_rx = snapshot_rx.clone();
            let scan_transports = Arc::clone(&transports);
            let scan_cmd_tx = cmd_tx.clone();
            let scan_shutdown_rx = shutdown_rx.clone();
            tokio::spawn(async move {
                run_worktree_conflict_scanner(
                    scan_snapshot_rx,
                    scan_transports,
                    scan_cmd_tx,
                    scan_shutdown_rx,
                )
                .await;
            });
        }

        {
            let pr_snapshot_rx = snapshot_rx.clone();
            let pr_transports = Arc::clone(&transports);
            let pr_cmd_tx = cmd_tx.clone();
            let pr_shutdown_rx = shutdown_rx.clone();
            tokio::spawn(async move {
                run_pr_status_scanner(pr_snapshot_rx, pr_transports, pr_cmd_tx, pr_shutdown_rx)
                    .await;
            });
        }

        if config.auto_detect_ssh {
            let ignore_hosts = config.ssh_ignore_hosts.clone();
            let control_dir = SshTransport::default_control_dir();
            let initial_targets: Vec<(String, String)> = managed_hosts
                .iter()
                .filter_map(|(name, m)| {
                    m.info
                        .ssh_target
                        .as_ref()
                        .map(|t| (name.clone(), t.clone()))
                })
                .collect();
            let detect_cmd_tx = cmd_tx.clone();
            let detect_shutdown_rx = shutdown_rx.clone();

            tokio::spawn(async move {
                run_ssh_detector(
                    ignore_hosts,
                    control_dir,
                    initial_targets,
                    detect_cmd_tx,
                    detect_shutdown_rx,
                )
                .await;
            });
        }

        let coordinator_transports = Arc::clone(&transports);
        let coordinator_refresh = Arc::clone(&refresh_notify);
        let coordinator_epoch = Arc::clone(&refresh_epoch);
        let coordinator_cmd_tx = cmd_tx.clone();
        let coordinator_events_tx = events_tx.clone();

        tokio::spawn(async move {
            run_coordinator(
                config,
                managed_hosts,
                cmd_rx,
                coordinator_cmd_tx,
                snapshot_tx,
                coordinator_events_tx,
                coordinator_transports,
                coordinator_refresh,
                coordinator_epoch,
                watched_panes_rx,
                shutdown_rx,
            )
            .await;
        });

        SupervisorHandle {
            snapshot_rx,
            events_rx,
            events_tx,
            refresh_notify,
            refresh_epoch,
            watched_panes_tx,
            cmd_tx,
            shutdown_tx,
            transports,
        }
    }
}

pub fn backoff_duration(consecutive_failures: u32) -> Duration {
    match consecutive_failures {
        0 => Duration::from_secs(0),
        1 => Duration::from_secs(2),
        2 => Duration::from_secs(5),
        3 => Duration::from_secs(15),
        _ => Duration::from_secs(30),
    }
}

pub async fn probe_all_once(
    config: &Config,
    host_filter: Option<&str>,
    extra_hosts: &[String],
) -> (Vec<HostInfo>, Vec<HostProbeResult>) {
    let filters: Vec<String> = host_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();
    probe_hosts_once(config, &filters, extra_hosts).await
}

pub async fn probe_hosts_once(
    config: &Config,
    host_filters: &[String],
    extra_hosts: &[String],
) -> (Vec<HostInfo>, Vec<HostProbeResult>) {
    probe_hosts_once_with_deep(config, host_filters, extra_hosts, None).await
}

pub async fn probe_hosts_once_with_deep(
    config: &Config,
    host_filters: &[String],
    extra_hosts: &[String],
    deep_pane_id: Option<&str>,
) -> (Vec<HostInfo>, Vec<HostProbeResult>) {
    let mut candidates = build_initial_hosts(config, extra_hosts);

    if config.auto_detect_ssh {
        let mut endpoint_cache = HashMap::new();
        let mut existing_endpoints: HashSet<CanonicalSshEndpoint> = HashSet::new();
        for item in &candidates {
            if let Some(target) = item.ssh_target.as_deref() {
                if let Some(ep) = resolve_ssh_endpoint(target).await {
                    endpoint_cache.insert(target.to_ascii_lowercase(), Some(ep.clone()));
                    existing_endpoints.insert(ep);
                }
            }
        }
        let detected = detect_active_ssh_hosts_with_cache(
            &config.ssh_ignore_hosts,
            &SshTransport::default_control_dir(),
            &mut endpoint_cache,
        )
        .await;
        append_detected_candidates(
            &mut candidates,
            detected,
            &existing_endpoints,
            remote_poll_interval(config),
        );
    }

    let selected = select_candidates(candidates, host_filters, remote_poll_interval(config));
    let deep_pane_owned = deep_pane_id.map(str::to_string);
    let deep_lines = config.preview_scrollback_lines;

    let mut join_set = JoinSet::new();
    for item in selected {
        let name = item.transport.host_name().to_string();
        let is_local = item.transport.is_local();
        let ssh_target = item.ssh_target;
        let auto_detected = item.auto_detected;
        let transport = item.transport;
        let deep_pane = deep_pane_owned.clone();

        join_set.spawn(async move {
            let deep = deep_pane.as_deref().map(|pane| (pane, deep_lines));
            let outcome = transport.probe(&[], deep).await;
            (name, ssh_target, is_local, auto_detected, outcome)
        });
    }

    let mut host_infos = Vec::new();
    let mut probe_results = Vec::new();

    while let Some(joined) = join_set.join_next().await {
        let Ok((name, ssh_target, is_local, auto_detected, outcome)) = joined else {
            continue;
        };

        match outcome {
            Ok(probe) => {
                let agent_count = probe
                    .panes
                    .iter()
                    .filter(|pane| detect_pane(pane, config, probe.probed_at).is_some())
                    .count();

                host_infos.push(HostInfo {
                    name,
                    ssh_target,
                    is_local,
                    auto_detected,
                    health: HostHealth::Connected,
                    tmux_version: probe.tmux_version.clone(),
                    agent_count,
                    last_ok: Some(probe.probed_at),
                });
                probe_results.push(probe);
            }
            Err(err) => {
                host_infos.push(HostInfo {
                    name,
                    ssh_target,
                    is_local,
                    auto_detected,
                    health: HostHealth::Offline(err.to_string()),
                    tmux_version: None,
                    agent_count: 0,
                    last_ok: None,
                });
            }
        }
    }

    sort_host_infos(&mut host_infos);
    probe_results.sort_by(|a, b| {
        let a_local = a.host == "local";
        let b_local = b.host == "local";
        b_local.cmp(&a_local).then_with(|| a.host.cmp(&b.host))
    });

    (host_infos, probe_results)
}

enum CoordinatorMsg {
    ProbeSucceeded {
        host: String,
        result: HostProbeResult,
    },
    ProbeFailed {
        host: String,
        error: String,
    },
    SshDetected(Vec<DetectedSshHost>),
    HostCanonicalEndpoints(HashMap<String, CanonicalSshEndpoint>),
    WorktreeDirtyStates {
        host: String,
        states: Vec<WorktreeDirtyState>,
    },
    PrScanUpdated {
        host: String,
        scan: HostPrScan,
    },
    Acknowledge(PaneKey),
    Shutdown,
}

struct ManagedHost {
    info: HostInfo,
    stop_tx: watch::Sender<bool>,
    known_panes_tx: watch::Sender<Vec<String>>,
    ssh_present: bool,
    unmanaged_agents: Vec<UnmanagedAgent>,
    dirty_worktrees: Vec<WorktreeDirtyState>,
    pr_scan: HostPrScan,
    canonical_endpoint: Option<CanonicalSshEndpoint>,
}

#[allow(clippy::too_many_arguments)]
async fn run_coordinator(
    config: Config,
    mut hosts: HashMap<String, ManagedHost>,
    mut cmd_rx: mpsc::UnboundedReceiver<CoordinatorMsg>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    snapshot_tx: watch::Sender<DashboardSnapshot>,
    events_tx: broadcast::Sender<SupervisorEvent>,
    transports: Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>>,
    refresh_notify: Arc<Notify>,
    refresh_epoch: Arc<AtomicU64>,
    watched_panes_rx: watch::Receiver<HashSet<PaneKey>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut tracker = StateTracker::new(config.working_hysteresis_ms);

    loop {
        let msg = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            maybe_msg = cmd_rx.recv() => {
                match maybe_msg {
                    Some(msg) => msg,
                    None => break,
                }
            }
        };

        match msg {
            CoordinatorMsg::Shutdown => break,
            CoordinatorMsg::Acknowledge(key) => {
                tracker.acknowledge(&key);
                publish_snapshot(&snapshot_tx, &hosts, &tracker);
            }
            CoordinatorMsg::WorktreeDirtyStates { host, states } => {
                if let Some(managed) = hosts.get_mut(&host) {
                    if managed.dirty_worktrees != states {
                        managed.dirty_worktrees = states;
                        publish_snapshot(&snapshot_tx, &hosts, &tracker);
                    }
                }
            }
            CoordinatorMsg::PrScanUpdated { host, scan } => {
                if let Some(managed) = hosts.get_mut(&host) {
                    if managed.pr_scan != scan {
                        managed.pr_scan = scan;
                        publish_snapshot(&snapshot_tx, &hosts, &tracker);
                    }
                }
            }
            CoordinatorMsg::ProbeSucceeded { host, result } => {
                if !hosts.contains_key(&host) {
                    continue;
                }

                let detections = result
                    .panes
                    .iter()
                    .filter_map(|pane| {
                        detect_pane(pane, &config, result.probed_at).map(|det| (pane.clone(), det))
                    })
                    .collect();

                let state_events = tracker.update_host(&result, detections);
                for ev in state_events {
                    let _ = events_tx.send(SupervisorEvent::State(ev));
                }

                let known_ids = tracker.known_pane_ids_for_host(&host);
                let agent_count = known_ids.len();

                let should_prune = if let Some(managed) = hosts.get_mut(&host) {
                    let was_offline = matches!(managed.info.health, HostHealth::Offline(_));
                    managed.info.health = HostHealth::Connected;
                    managed.info.tmux_version = result.tmux_version;
                    managed.info.agent_count = agent_count;
                    managed.info.last_ok = Some(result.probed_at);
                    managed.unmanaged_agents = result.unmanaged_agents;
                    let _ = managed.known_panes_tx.send(known_ids);

                    if was_offline {
                        let _ =
                            events_tx.send(SupervisorEvent::HostRecovered { host: host.clone() });
                    }

                    managed.info.auto_detected && !managed.ssh_present && agent_count == 0
                } else {
                    false
                };

                if should_prune {
                    prune_host(&host, &mut hosts, &transports, &mut tracker, &events_tx);
                }

                publish_snapshot(&snapshot_tx, &hosts, &tracker);
            }
            CoordinatorMsg::ProbeFailed { host, error } => {
                if !hosts.contains_key(&host) {
                    continue;
                }

                let should_prune = if let Some(managed) = hosts.get_mut(&host) {
                    let was_offline = matches!(managed.info.health, HostHealth::Offline(_));
                    managed.info.health = HostHealth::Offline(error.clone());
                    managed.unmanaged_agents.clear();
                    managed.dirty_worktrees.clear();
                    managed.pr_scan = HostPrScan::default();
                    if !was_offline {
                        let _ = events_tx.send(SupervisorEvent::HostOffline {
                            host: host.clone(),
                            error,
                        });
                    }

                    managed.info.auto_detected && !managed.ssh_present
                } else {
                    false
                };

                if should_prune {
                    prune_host(&host, &mut hosts, &transports, &mut tracker, &events_tx);
                }

                publish_snapshot(&snapshot_tx, &hosts, &tracker);
            }
            CoordinatorMsg::HostCanonicalEndpoints(map) => {
                for (host_name, endpoint) in map {
                    if let Some(managed) = hosts.get_mut(&host_name) {
                        managed.canonical_endpoint = Some(endpoint);
                    }
                }
            }
            CoordinatorMsg::SshDetected(detected_list) => {
                let mut changed = false;
                let detected_targets: HashSet<String> = detected_list
                    .iter()
                    .map(|d| d.target.to_ascii_lowercase())
                    .collect();
                let detected_endpoints: HashSet<CanonicalSshEndpoint> = detected_list
                    .iter()
                    .filter_map(|d| d.canonical_endpoint.clone())
                    .collect();

                for detected in detected_list {
                    if host_already_managed(
                        &hosts,
                        &detected.target,
                        detected.canonical_endpoint.as_ref(),
                    ) {
                        continue;
                    }

                    let name = unique_host_name(&hosts, &detected.display_name, &detected.target);
                    let transport: Arc<dyn HostTransport> = Arc::new(SshTransport::new(
                        name.clone(),
                        detected.target.clone(),
                        None,
                        None,
                    ));

                    if let Ok(mut guard) = transports.write() {
                        guard.insert(name.clone(), Arc::clone(&transport));
                    }

                    let (stop_tx, stop_rx) = watch::channel(false);
                    let (known_panes_tx, known_panes_rx) = watch::channel(Vec::new());

                    spawn_host_worker(
                        transport,
                        remote_poll_interval(&config),
                        config.preview_scrollback_lines,
                        known_panes_rx,
                        watched_panes_rx.clone(),
                        cmd_tx.clone(),
                        Arc::clone(&refresh_notify),
                        Arc::clone(&refresh_epoch),
                        stop_rx,
                    );

                    hosts.insert(
                        name.clone(),
                        ManagedHost {
                            info: HostInfo {
                                name,
                                ssh_target: Some(detected.target),
                                is_local: false,
                                auto_detected: true,
                                health: HostHealth::Connecting,
                                tmux_version: None,
                                agent_count: 0,
                                last_ok: None,
                            },
                            stop_tx,
                            known_panes_tx,
                            ssh_present: true,
                            unmanaged_agents: Vec::new(),
                            dirty_worktrees: Vec::new(),
                            pr_scan: HostPrScan::default(),
                            canonical_endpoint: detected.canonical_endpoint,
                        },
                    );
                    changed = true;
                }

                let mut to_prune = Vec::new();
                for (name, managed) in hosts.iter_mut() {
                    if !managed.info.auto_detected {
                        continue;
                    }
                    let present_by_target = managed
                        .info
                        .ssh_target
                        .as_deref()
                        .is_some_and(|t| detected_targets.contains(&t.to_ascii_lowercase()));
                    let present_by_endpoint = managed
                        .canonical_endpoint
                        .as_ref()
                        .is_some_and(|ep| detected_endpoints.contains(ep));
                    let present = present_by_target || present_by_endpoint;
                    managed.ssh_present = present;
                    if !present
                        && (managed.info.agent_count == 0
                            || matches!(managed.info.health, HostHealth::Offline(_)))
                    {
                        to_prune.push(name.clone());
                    }
                }

                for name in to_prune {
                    prune_host(&name, &mut hosts, &transports, &mut tracker, &events_tx);
                    changed = true;
                }

                if changed {
                    publish_snapshot(&snapshot_tx, &hosts, &tracker);
                }
            }
        }
    }

    for managed in hosts.values() {
        let _ = managed.stop_tx.send(true);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_host_worker(
    transport: Arc<dyn HostTransport>,
    poll_interval: Duration,
    deep_scrollback_lines: u32,
    known_panes_rx: watch::Receiver<Vec<String>>,
    mut watched_panes_rx: watch::Receiver<HashSet<PaneKey>>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    refresh_notify: Arc<Notify>,
    refresh_epoch: Arc<AtomicU64>,
    mut stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let host = transport.host_name().to_string();
        let is_local = transport.is_local();
        let mut consecutive_failures: u32 = 0;
        let mut idle_polls: u32 = 0;
        let mut last_fingerprint: Option<u64> = None;

        loop {
            if *stop_rx.borrow() {
                break;
            }

            let epoch_before = refresh_epoch.load(Ordering::SeqCst);
            let known_panes = known_panes_rx.borrow().clone();
            let deep_panes_for_host =
                watched_panes_for_host(&watched_panes_rx.borrow_and_update(), &host);
            let has_watched_pane = !deep_panes_for_host.is_empty();

            let probe_result = tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = transport.probe_multi(&known_panes, &deep_panes_for_host, deep_scrollback_lines) => res,
            };

            let wait = match probe_result {
                Ok(result) => {
                    consecutive_failures = 0;
                    let has_any_panes = !result.panes.is_empty();
                    let fp = probe_activity_fingerprint(&result);
                    if last_fingerprint == Some(fp) {
                        idle_polls = idle_polls.saturating_add(1);
                    } else {
                        last_fingerprint = Some(fp);
                        idle_polls = 0;
                    }
                    if cmd_tx
                        .send(CoordinatorMsg::ProbeSucceeded {
                            host: host.clone(),
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                    adaptive_poll_interval(
                        poll_interval,
                        is_local,
                        has_watched_pane,
                        has_any_panes,
                        idle_polls,
                    )
                }
                Err(err) => {
                    consecutive_failures = consecutive_failures.saturating_add(1);
                    idle_polls = 0;
                    last_fingerprint = None;
                    if cmd_tx
                        .send(CoordinatorMsg::ProbeFailed {
                            host: host.clone(),
                            error: err.to_string(),
                        })
                        .is_err()
                    {
                        break;
                    }
                    backoff_duration(consecutive_failures)
                }
            };

            let notified = refresh_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if refresh_epoch.load(Ordering::SeqCst) != epoch_before {
                consecutive_failures = 0;
                idle_polls = 0;
                continue;
            }

            let sleep = tokio::time::sleep(wait);
            tokio::pin!(sleep);
            let mut should_stop = false;

            loop {
                let next_deep_panes =
                    watched_panes_for_host(&watched_panes_rx.borrow_and_update(), &host);
                if next_deep_panes
                    .iter()
                    .any(|id| !deep_panes_for_host.contains(id))
                {
                    consecutive_failures = 0;
                    idle_polls = 0;
                    break;
                }

                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            should_stop = true;
                            break;
                        }
                    }
                    _ = &mut notified => {
                        consecutive_failures = 0;
                        idle_polls = 0;
                        break;
                    }
                    changed = watched_panes_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = &mut sleep => {
                        break;
                    }
                }
            }

            if should_stop {
                break;
            }
        }

        debug!(host = %host, "host worker stopped");
    });
}

fn probe_activity_fingerprint(result: &HostProbeResult) -> u64 {
    let mut hasher = DefaultHasher::new();
    result.panes.len().hash(&mut hasher);
    result.unmanaged_agents.len().hash(&mut hasher);
    for pane in &result.panes {
        pane.pane_id.hash(&mut hasher);
        pane.pane_current_command.hash(&mut hasher);
        pane.pane_title.hash(&mut hasher);
        pane.pane_last_output_time.hash(&mut hasher);
        pane.hook_state.hash(&mut hasher);
        pane.hook_ts.hash(&mut hasher);
        pane.hook_detail.hash(&mut hasher);
        pane.pane_alternate_on.hash(&mut hasher);
        pane.captured_ansi.hash(&mut hasher);
        pane.history_text.hash(&mut hasher);
    }
    hasher.finish()
}

fn adaptive_poll_interval(
    base: Duration,
    is_local: bool,
    has_watched_pane: bool,
    has_any_panes: bool,
    idle_polls: u32,
) -> Duration {
    const MIN_ADAPTIVE_BASE: Duration = Duration::from_millis(500);
    if is_local || base < MIN_ADAPTIVE_BASE || idle_polls < 2 {
        return base;
    }
    if has_watched_pane {
        if idle_polls < 4 {
            return base;
        }
        return base.saturating_mul(2).min(Duration::from_secs(3)).max(base);
    }
    if has_any_panes {
        base.saturating_mul(3).min(Duration::from_secs(5)).max(base)
    } else {
        base.saturating_mul(4).min(Duration::from_secs(6)).max(base)
    }
}

fn watched_panes_for_host(watched: &HashSet<PaneKey>, host: &str) -> Vec<String> {
    let mut ids: Vec<String> = watched
        .iter()
        .filter(|key| key.host == host)
        .map(|key| key.pane_id.clone())
        .collect();
    ids.sort();
    ids
}

async fn run_ssh_detector(
    ignore_hosts: Vec<String>,
    control_dir: std::path::PathBuf,
    initial_targets: Vec<(String, String)>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut endpoint_cache: HashMap<String, Option<CanonicalSshEndpoint>> = HashMap::new();

    if !initial_targets.is_empty() {
        let mut resolved_initial = HashMap::new();
        for (host_name, target) in initial_targets {
            if *shutdown_rx.borrow() {
                return;
            }
            let ep = resolve_ssh_endpoint(&target).await;
            endpoint_cache.insert(target.to_ascii_lowercase(), ep.clone());
            if let Some(canonical) = ep {
                resolved_initial.insert(host_name, canonical);
            }
        }
        if !resolved_initial.is_empty()
            && cmd_tx
                .send(CoordinatorMsg::HostCanonicalEndpoints(resolved_initial))
                .is_err()
        {
            return;
        }
    }

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let detected =
            detect_active_ssh_hosts_with_cache(&ignore_hosts, &control_dir, &mut endpoint_cache)
                .await;
        if cmd_tx.send(CoordinatorMsg::SshDetected(detected)).is_err() {
            break;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(SSH_DETECT_INTERVAL) => {}
        }
    }
}

fn build_initial_hosts(config: &Config, extra_hosts: &[String]) -> Vec<InitialHost> {
    let mut items = Vec::new();
    let local_interval = Duration::from_millis(config.poll_interval_ms.max(MIN_POLL_INTERVAL_MS));
    let default_remote_interval = remote_poll_interval(config);

    items.push(InitialHost {
        transport: Arc::new(LocalTransport::new()),
        ssh_target: None,
        auto_detected: false,
        poll_interval: local_interval,
    });

    for host_cfg in &config.hosts {
        if !host_cfg.enabled {
            continue;
        }
        let target = host_cfg.ssh_target.trim();
        let name = host_cfg.name.trim();
        if target.is_empty() || name.is_empty() || name == "local" {
            continue;
        }
        if candidate_exists(&items, target) {
            continue;
        }
        let unique_name = unique_candidate_name(&items, name, target);

        let interval = Duration::from_millis(
            host_cfg
                .poll_interval_ms
                .unwrap_or(config.remote_poll_interval_ms)
                .max(MIN_POLL_INTERVAL_MS),
        );

        items.push(InitialHost {
            transport: Arc::new(SshTransport::new(
                unique_name,
                target.to_string(),
                host_cfg.tmux_bin.clone(),
                host_cfg.tmux_socket.clone(),
            )),
            ssh_target: Some(target.to_string()),
            auto_detected: false,
            poll_interval: interval,
        });
    }

    for raw in extra_hosts {
        let target = raw.trim();
        if target.is_empty() || target == "local" {
            continue;
        }
        if candidate_exists(&items, target) {
            continue;
        }
        let preferred_name = derive_display_name(target);
        let name = unique_candidate_name(&items, &preferred_name, target);
        items.push(InitialHost {
            transport: Arc::new(SshTransport::new(name, target.to_string(), None, None)),
            ssh_target: Some(target.to_string()),
            auto_detected: false,
            poll_interval: default_remote_interval,
        });
    }

    items
}

fn append_detected_candidates(
    candidates: &mut Vec<InitialHost>,
    detected: Vec<DetectedSshHost>,
    existing_endpoints: &HashSet<CanonicalSshEndpoint>,
    poll_interval: Duration,
) {
    for item in detected {
        if candidate_exists(candidates, &item.target) {
            continue;
        }
        if item
            .canonical_endpoint
            .as_ref()
            .is_some_and(|ep| existing_endpoints.contains(ep))
        {
            continue;
        }
        let name = unique_candidate_name(candidates, &item.display_name, &item.target);
        candidates.push(InitialHost {
            transport: Arc::new(SshTransport::new(name, item.target.clone(), None, None)),
            ssh_target: Some(item.target),
            auto_detected: true,
            poll_interval,
        });
    }
}

fn select_candidates(
    candidates: Vec<InitialHost>,
    host_filters: &[String],
    default_remote_interval: Duration,
) -> Vec<InitialHost> {
    let normalized_filters: Vec<String> = host_filters
        .iter()
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .collect();

    if normalized_filters.is_empty() {
        return candidates;
    }

    let mut remaining = candidates;
    let mut selected = Vec::new();

    for filter in normalized_filters {
        let filter_lower = filter.to_ascii_lowercase();
        if let Some(pos) = remaining.iter().position(|item| {
            item.transport.host_name().eq_ignore_ascii_case(&filter)
                || item
                    .ssh_target
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&filter))
        }) {
            selected.push(remaining.remove(pos));
            continue;
        }

        if filter_lower == "local" {
            continue;
        }

        let already_selected = selected.iter().any(|item| {
            item.transport.host_name().eq_ignore_ascii_case(&filter)
                || item
                    .ssh_target
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&filter))
        });
        if already_selected {
            continue;
        }

        let preferred_name = derive_display_name(&filter);
        let name = unique_candidate_name(&selected, &preferred_name, &filter);
        selected.push(InitialHost {
            transport: Arc::new(SshTransport::new(name, filter.clone(), None, None)),
            ssh_target: Some(filter),
            auto_detected: false,
            poll_interval: default_remote_interval,
        });
    }

    selected
}

fn remote_poll_interval(config: &Config) -> Duration {
    Duration::from_millis(config.remote_poll_interval_ms.max(MIN_POLL_INTERVAL_MS))
}

fn derive_display_name(target: &str) -> String {
    target
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(target)
        .to_string()
}

fn candidate_exists(items: &[InitialHost], target: &str) -> bool {
    items.iter().any(|item| {
        item.ssh_target
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(target))
    })
}

fn unique_candidate_name(items: &[InitialHost], preferred: &str, fallback: &str) -> String {
    let is_taken = |candidate: &str| {
        items
            .iter()
            .any(|item| item.transport.host_name().eq_ignore_ascii_case(candidate))
    };
    if !is_taken(preferred) {
        return preferred.to_string();
    }
    if !is_taken(fallback) {
        return fallback.to_string();
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{fallback}-{suffix}");
        if !is_taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn host_already_managed(
    hosts: &HashMap<String, ManagedHost>,
    target: &str,
    canonical_endpoint: Option<&CanonicalSshEndpoint>,
) -> bool {
    hosts.values().any(|managed| {
        let same_target = managed
            .info
            .ssh_target
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(target));
        let same_endpoint = canonical_endpoint.is_some()
            && managed.canonical_endpoint.as_ref() == canonical_endpoint;
        same_target || same_endpoint
    })
}

fn unique_host_name(
    hosts: &HashMap<String, ManagedHost>,
    preferred: &str,
    fallback: &str,
) -> String {
    let is_taken = |candidate: &str| {
        hosts
            .keys()
            .any(|existing| existing.eq_ignore_ascii_case(candidate))
    };
    if !is_taken(preferred) {
        return preferred.to_string();
    }
    if !is_taken(fallback) {
        return fallback.to_string();
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{fallback}-{suffix}");
        if !is_taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn prune_host(
    name: &str,
    hosts: &mut HashMap<String, ManagedHost>,
    transports: &Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>>,
    tracker: &mut StateTracker,
    events_tx: &broadcast::Sender<SupervisorEvent>,
) {
    if let Some(removed) = hosts.remove(name) {
        let _ = removed.stop_tx.send(true);
    }
    if let Ok(mut guard) = transports.write() {
        guard.remove(name);
    }
    for ev in tracker.remove_host(name) {
        let _ = events_tx.send(SupervisorEvent::State(ev));
    }
}

fn publish_snapshot(
    snapshot_tx: &watch::Sender<DashboardSnapshot>,
    hosts: &HashMap<String, ManagedHost>,
    tracker: &StateTracker,
) {
    let panes: Vec<TrackedPane> = tracker.panes().into_iter().cloned().collect();
    let host_dirty: HashMap<String, Vec<WorktreeDirtyState>> = hosts
        .iter()
        .filter(|(_, m)| !m.dirty_worktrees.is_empty())
        .map(|(name, m)| (name.clone(), m.dirty_worktrees.clone()))
        .collect();
    let worktree_conflicts = compute_worktree_conflicts(&panes, &host_dirty);
    let host_pr_scans: HashMap<String, HostPrScan> = hosts
        .iter()
        .filter(|(_, m)| !m.pr_scan.repo_prs.is_empty())
        .map(|(name, m)| (name.clone(), m.pr_scan.clone()))
        .collect();
    let pr_statuses = match_pane_pr_badges(&panes, &host_pr_scans);
    let snapshot = DashboardSnapshot {
        hosts: sorted_host_infos(hosts),
        panes,
        unmanaged_agents: sorted_unmanaged_agents(hosts),
        worktree_conflicts,
        pr_statuses,
        updated_at: Utc::now(),
    };
    let _ = snapshot_tx.send(snapshot);
}

async fn run_worktree_conflict_scanner(
    snapshot_rx: watch::Receiver<DashboardSnapshot>,
    transports: Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(WORKTREE_CONFLICT_SCAN_INTERVAL) => {}
        }

        if *shutdown_rx.borrow() {
            break;
        }

        let mut cwds_by_host: HashMap<String, HashSet<String>> = HashMap::new();
        {
            let snap = snapshot_rx.borrow();
            for pane in &snap.panes {
                let cwd = pane.raw.pane_current_path.trim();
                if !cwd.is_empty() {
                    cwds_by_host
                        .entry(pane.key.host.clone())
                        .or_default()
                        .insert(cwd.to_string());
                }
            }
        }

        let host_list: Vec<(String, Arc<dyn HostTransport>)> = match transports.read() {
            Ok(guard) => guard
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect(),
            Err(_) => continue,
        };

        for (host, transport) in host_list {
            let cwds: Vec<String> = cwds_by_host
                .remove(&host)
                .map(|set| set.into_iter().collect())
                .unwrap_or_default();
            if cwds.len() < 2 {
                let _ = cmd_tx.send(CoordinatorMsg::WorktreeDirtyStates {
                    host,
                    states: Vec::new(),
                });
                continue;
            }
            if let Ok(states) = scan_host_worktree_dirty_files(transport.as_ref(), &cwds).await {
                let _ = cmd_tx.send(CoordinatorMsg::WorktreeDirtyStates { host, states });
            }
        }
    }
}

async fn run_pr_status_scanner(
    snapshot_rx: watch::Receiver<DashboardSnapshot>,
    transports: Arc<RwLock<HashMap<String, Arc<dyn HostTransport>>>>,
    cmd_tx: mpsc::UnboundedSender<CoordinatorMsg>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut delay = PR_STATUS_INITIAL_DELAY;
    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(delay) => {}
        }
        delay = PR_STATUS_SCAN_INTERVAL;

        if *shutdown_rx.borrow() {
            break;
        }

        let mut cwds_by_host: HashMap<String, HashSet<String>> = HashMap::new();
        {
            let snap = snapshot_rx.borrow();
            for pane in &snap.panes {
                let cwd = pane.raw.pane_current_path.trim();
                if !cwd.is_empty() {
                    cwds_by_host
                        .entry(pane.key.host.clone())
                        .or_default()
                        .insert(cwd.to_string());
                }
            }
        }

        let host_list: Vec<(String, Arc<dyn HostTransport>)> = match transports.read() {
            Ok(guard) => guard
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect(),
            Err(_) => continue,
        };

        for (host, transport) in host_list {
            let cwds: Vec<String> = cwds_by_host
                .remove(&host)
                .map(|set| set.into_iter().collect())
                .unwrap_or_default();
            if cwds.is_empty() {
                let _ = cmd_tx.send(CoordinatorMsg::PrScanUpdated {
                    host,
                    scan: HostPrScan::default(),
                });
                continue;
            }
            if let Ok(scan) = scan_host_pr_statuses(transport.as_ref(), &cwds).await {
                let _ = cmd_tx.send(CoordinatorMsg::PrScanUpdated { host, scan });
            }
        }
    }
}

fn sorted_unmanaged_agents(hosts: &HashMap<String, ManagedHost>) -> Vec<UnmanagedAgent> {
    let mut items: Vec<UnmanagedAgent> = hosts
        .values()
        .flat_map(|m| m.unmanaged_agents.iter().cloned())
        .collect();
    items.sort_by(|a, b| {
        let a_local = a.host == "local";
        let b_local = b.host == "local";
        b_local
            .cmp(&a_local)
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.agent.as_str().cmp(b.agent.as_str()))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    items
}

fn sorted_host_infos(hosts: &HashMap<String, ManagedHost>) -> Vec<HostInfo> {
    let mut infos: Vec<HostInfo> = hosts.values().map(|m| m.info.clone()).collect();
    sort_host_infos(&mut infos);
    infos
}

fn sort_host_infos(infos: &mut [HostInfo]) {
    infos.sort_by(|a, b| {
        b.is_local
            .cmp(&a.is_local)
            .then_with(|| a.auto_detected.cmp(&b.auto_detected))
            .then_with(|| a.name.cmp(&b.name))
    });
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    use anyhow::{bail, Result};
    use async_trait::async_trait;

    use super::*;
    use crate::model::{AgentKind, AgentState, RawPane};

    struct MockTransport {
        name: String,
        is_local: bool,
        responses: Mutex<Vec<Result<HostProbeResult, String>>>,
        calls: AtomicUsize,
        deep_captures: Mutex<Vec<Option<(String, u32)>>>,
    }

    impl MockTransport {
        fn new(name: &str, responses: Vec<Result<HostProbeResult, String>>) -> Self {
            Self {
                name: name.to_string(),
                is_local: false,
                responses: Mutex::new(responses),
                calls: AtomicUsize::new(0),
                deep_captures: Mutex::new(Vec::new()),
            }
        }

        fn recorded_deep_captures(&self) -> Vec<Option<(String, u32)>> {
            self.deep_captures.lock().expect("deep lock").clone()
        }
    }

    #[async_trait]
    impl HostTransport for MockTransport {
        fn host_name(&self) -> &str {
            &self.name
        }

        fn is_local(&self) -> bool {
            self.is_local
        }

        async fn probe(
            &self,
            _capture_panes: &[String],
            deep_capture: Option<(&str, u32)>,
        ) -> Result<HostProbeResult> {
            self.deep_captures
                .lock()
                .expect("deep lock")
                .push(deep_capture.map(|(id, lines)| (id.to_string(), lines)));
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            let guard = self.responses.lock().expect("lock responses");
            let selected = if idx < guard.len() {
                &guard[idx]
            } else {
                guard.last().expect("at least one mock response")
            };
            match selected {
                Ok(probe) => {
                    let mut cloned = probe.clone();
                    cloned.probed_at = Utc::now();
                    Ok(cloned)
                }
                Err(msg) => bail!("{msg}"),
            }
        }

        async fn exec_tmux(&self, _args: &[&str], _stdin_data: Option<&[u8]>) -> Result<String> {
            Ok("ok".to_string())
        }

        async fn upload_file(&self, _remote_path: &str, _bytes: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    fn claude_done_probe(host: &str) -> HostProbeResult {
        HostProbeResult {
            host: host.to_string(),
            tmux_version: TmuxVersion::parse("tmux 3.5a"),
            panes: vec![RawPane {
                session_name: "work".to_string(),
                window_index: 0,
                window_name: "claude".to_string(),
                pane_id: "%1".to_string(),
                pane_pid: 4242,
                pane_current_command: "claude".to_string(),
                pane_current_path: "/srv/app".to_string(),
                hook_agent: Some("claude".to_string()),
                hook_state: Some("done".to_string()),
                hook_ts: Some(Utc::now().timestamp()),
                hook_detail: Some("finished tests".to_string()),
                ..RawPane::default()
            }],
            unmanaged_agents: Vec::new(),
            probed_at: Utc::now(),
        }
    }

    #[test]
    fn backoff_duration_follows_expected_exponential_schedule() {
        assert_eq!(backoff_duration(0), Duration::from_secs(0));
        assert_eq!(backoff_duration(1), Duration::from_secs(2));
        assert_eq!(backoff_duration(2), Duration::from_secs(5));
        assert_eq!(backoff_duration(3), Duration::from_secs(15));
        assert_eq!(backoff_duration(4), Duration::from_secs(30));
        assert_eq!(backoff_duration(9), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn supervisor_updates_snapshot_tracks_offline_recovery_and_acknowledges() {
        let config = Config {
            auto_detect_ssh: false,
            ..Config::default()
        };

        let mock = Arc::new(MockTransport::new(
            "devbox",
            vec![
                Ok(claude_done_probe("devbox")),
                Err("SSH connection/auth failed for 'devbox': Connection refused".to_string()),
                Ok(claude_done_probe("devbox")),
            ],
        ));

        let mut handle = Supervisor::spawn_with_transports(
            config,
            vec![InitialHost {
                transport: mock,
                ssh_target: Some("devbox".to_string()),
                auto_detected: false,
                poll_interval: Duration::from_secs(60),
            }],
        );

        assert!(handle.transport_for("devbox").is_some());
        assert!(handle.transport_for("unknown").is_none());

        // Wait for initial successful probe to populate snapshot.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = handle.snapshot_rx.borrow_and_update().clone();
                if snap.panes.len() == 1
                    && snap
                        .hosts
                        .iter()
                        .any(|h| h.name == "devbox" && h.health == HostHealth::Connected)
                {
                    assert_eq!(snap.panes[0].agent, AgentKind::Claude);
                    assert!(snap.panes[0].state.is_done());
                    assert!(snap.panes[0].unacked_done);
                    break;
                }
                handle
                    .snapshot_rx
                    .changed()
                    .await
                    .expect("snapshot channel");
            }
        })
        .await
        .expect("timed out waiting for initial connected snapshot");

        // Trigger second probe which fails -> HostOffline event + Offline health.
        handle.refresh_now();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let ev = handle.events_rx.recv().await.expect("event channel");
                if let SupervisorEvent::HostOffline { host, error } = ev {
                    assert_eq!(host, "devbox");
                    assert!(error.contains("Connection refused"));
                    break;
                }
            }
        })
        .await
        .expect("timed out waiting for HostOffline event");

        // Trigger third probe immediately via refresh_now (bypasses 2s backoff) -> HostRecovered.
        handle.refresh_now();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let ev = handle.events_rx.recv().await.expect("event channel");
                if let SupervisorEvent::HostRecovered { host } = ev {
                    assert_eq!(host, "devbox");
                    break;
                }
            }
        })
        .await
        .expect("timed out waiting for HostRecovered event");

        // Acknowledge the done pane and verify unacked_done clears in snapshot.
        let key = PaneKey::new("devbox", "%1");
        handle.acknowledge(&key);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = handle.snapshot_rx.borrow_and_update().clone();
                if let Some(pane) = snap.panes.iter().find(|p| p.key == key) {
                    if !pane.unacked_done && pane.state == AgentState::Idle {
                        break;
                    }
                }
                handle
                    .snapshot_rx
                    .changed()
                    .await
                    .expect("snapshot channel");
            }
        })
        .await
        .expect("timed out waiting for acknowledged snapshot");

        handle.shutdown();
    }

    #[test]
    fn multi_user_ssh_targets_are_tracked_without_collision() {
        let cfg = Config {
            auto_detect_ssh: false,
            ..Config::default()
        };
        let extra = vec!["alice@devbox".to_string(), "bob@devbox".to_string()];
        let initial = build_initial_hosts(&cfg, &extra);

        let remote_targets: Vec<(&str, &str)> = initial
            .iter()
            .filter_map(|h| {
                h.ssh_target
                    .as_deref()
                    .map(|t| (h.transport.host_name(), t))
            })
            .collect();
        assert_eq!(
            remote_targets,
            vec![("devbox", "alice@devbox"), ("bob@devbox", "bob@devbox")]
        );

        // Also verify append_detected_candidates and host_already_managed keep both users.
        let mut candidates = build_initial_hosts(&cfg, &["alice@devbox".to_string()]);
        append_detected_candidates(
            &mut candidates,
            vec![
                DetectedSshHost {
                    target: "alice@devbox".to_string(),
                    display_name: "devbox".to_string(),
                    canonical_endpoint: None,
                },
                DetectedSshHost {
                    target: "bob@devbox".to_string(),
                    display_name: "devbox".to_string(),
                    canonical_endpoint: None,
                },
            ],
            &HashSet::new(),
            Duration::from_secs(2),
        );
        let targets_after: Vec<(&str, &str)> = candidates
            .iter()
            .filter_map(|h| {
                h.ssh_target
                    .as_deref()
                    .map(|t| (h.transport.host_name(), t))
            })
            .collect();
        assert_eq!(
            targets_after,
            vec![("devbox", "alice@devbox"), ("bob@devbox", "bob@devbox")]
        );

        let alice_ep = CanonicalSshEndpoint {
            user: "alice".to_string(),
            hostname: "198.51.100.72".to_string(),
            port: 22,
        };
        let bob_ep = CanonicalSshEndpoint {
            user: "bob".to_string(),
            hostname: "198.51.100.72".to_string(),
            port: 22,
        };

        let (stop_tx, _) = watch::channel(false);
        let (known_tx, _) = watch::channel(Vec::new());
        let mut managed = HashMap::new();
        managed.insert(
            "devbox".to_string(),
            ManagedHost {
                info: HostInfo {
                    name: "devbox".to_string(),
                    ssh_target: Some("alice@devbox".to_string()),
                    is_local: false,
                    auto_detected: true,
                    health: HostHealth::Connected,
                    tmux_version: None,
                    agent_count: 0,
                    last_ok: None,
                },
                stop_tx,
                known_panes_tx: known_tx,
                ssh_present: true,
                unmanaged_agents: Vec::new(),
                dirty_worktrees: Vec::new(),
                pr_scan: HostPrScan::default(),
                canonical_endpoint: Some(alice_ep.clone()),
            },
        );
        assert!(host_already_managed(&managed, "alice@devbox", None));
        assert!(host_already_managed(&managed, "ALICE@DEVBOX", None));
        // Raw IP pointing to the same canonical (user, hostname, port) is recognized as already managed.
        assert!(host_already_managed(
            &managed,
            "198.51.100.72",
            Some(&alice_ep)
        ));
        // Different user on the same IP remains distinct.
        assert!(!host_already_managed(&managed, "bob@devbox", Some(&bob_ep)));
        assert_eq!(
            unique_host_name(&managed, "devbox", "bob@devbox"),
            "bob@devbox"
        );
    }

    #[tokio::test]
    async fn prunes_offline_auto_detected_host_and_clears_stale_panes() {
        let config = Config {
            auto_detect_ssh: false,
            ..Config::default()
        };

        let mock = Arc::new(MockTransport::new(
            "ephemeral",
            vec![
                Ok(claude_done_probe("ephemeral")),
                Err("SSH connection/auth failed for 'ephemeral': Connection reset".to_string()),
            ],
        ));

        let mut handle = Supervisor::spawn_with_transports(
            config,
            vec![InitialHost {
                transport: mock,
                ssh_target: Some("ephemeral".to_string()),
                auto_detected: true,
                poll_interval: Duration::from_secs(60),
            }],
        );

        // Wait until initial probe populates one pane on the auto-detected host.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = handle.snapshot_rx.borrow_and_update().clone();
                if snap.panes.len() == 1 && snap.hosts.len() == 1 {
                    break;
                }
                handle
                    .snapshot_rx
                    .changed()
                    .await
                    .expect("snapshot channel");
            }
        })
        .await
        .expect("initial snapshot");

        // Simulate local SSH process exiting (auto-detected host no longer present in `ps`).
        let _ = handle.cmd_tx.send(CoordinatorMsg::SshDetected(Vec::new()));

        // Next probe fails -> host must be pruned AND its stale pane removed from tracker.
        handle.refresh_now();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = handle.snapshot_rx.borrow_and_update().clone();
                if snap.hosts.is_empty() && snap.panes.is_empty() {
                    break;
                }
                handle
                    .snapshot_rx
                    .changed()
                    .await
                    .expect("snapshot channel");
            }
        })
        .await
        .expect("timed out waiting for offline auto-detected host to be pruned");

        assert!(handle.transport_for("ephemeral").is_none());
        handle.shutdown();
    }

    #[tokio::test]
    async fn set_selected_pane_wakes_only_selected_host_with_deep_scrollback() {
        let config = Config {
            auto_detect_ssh: false,
            preview_scrollback_lines: 1500,
            ..Config::default()
        };

        let host_a = Arc::new(MockTransport::new(
            "host-a",
            vec![Ok(claude_done_probe("host-a"))],
        ));
        let host_b = Arc::new(MockTransport::new(
            "host-b",
            vec![Ok(claude_done_probe("host-b"))],
        ));

        let mut handle = Supervisor::spawn_with_transports(
            config,
            vec![
                InitialHost {
                    transport: Arc::clone(&host_a) as Arc<dyn HostTransport>,
                    ssh_target: Some("host-a".to_string()),
                    auto_detected: false,
                    poll_interval: Duration::from_secs(60),
                },
                InitialHost {
                    transport: Arc::clone(&host_b) as Arc<dyn HostTransport>,
                    ssh_target: Some("host-b".to_string()),
                    auto_detected: false,
                    poll_interval: Duration::from_secs(60),
                },
            ],
        );

        // Wait for initial probes on both hosts.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if host_a.calls.load(Ordering::SeqCst) >= 1
                    && host_b.calls.load(Ordering::SeqCst) >= 1
                {
                    break;
                }
                let _ = handle.snapshot_rx.changed().await;
            }
        })
        .await
        .expect("initial probes");

        let b_calls_before = host_b.calls.load(Ordering::SeqCst);

        // Select pane on host-a -> host-a wakes immediately with deep capture (1500), host-b stays asleep.
        handle.set_selected_pane(Some(PaneKey::new("host-a", "%1")));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if host_a
                    .recorded_deep_captures()
                    .contains(&Some(("%1".to_string(), 1500)))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("host-a should immediately deep-capture %1");

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            host_b.calls.load(Ordering::SeqCst),
            b_calls_before,
            "unselected host-b must not be woken when host-a selection changes"
        );
        assert!(host_b.recorded_deep_captures().iter().all(Option::is_none));

        handle.shutdown();
    }

    #[test]
    fn adaptive_poll_interval_scales_idle_remote_hosts_and_preserves_local_and_fast_tests() {
        let base = Duration::from_millis(1500);

        // Local host always stays at base interval.
        assert_eq!(adaptive_poll_interval(base, true, false, false, 10), base);

        // Short test intervals (<500ms) never back off.
        let fast = Duration::from_millis(200);
        assert_eq!(adaptive_poll_interval(fast, false, false, false, 10), fast);

        // Active / newly idle remote hosts stay at base interval.
        assert_eq!(adaptive_poll_interval(base, false, false, true, 0), base);
        assert_eq!(adaptive_poll_interval(base, false, false, true, 1), base);

        // Watched remote host stays responsive for 4 unchanged polls, then gently doubles to 3s.
        assert_eq!(adaptive_poll_interval(base, false, true, true, 3), base);
        assert_eq!(
            adaptive_poll_interval(base, false, true, true, 4),
            Duration::from_secs(3)
        );

        // Unwatched remote host with idle agents relaxes to 4.5s (capped at 5s).
        assert_eq!(
            adaptive_poll_interval(base, false, false, true, 2),
            Duration::from_millis(4500)
        );

        // Unwatched empty remote host (0 panes) relaxes to 6s.
        assert_eq!(
            adaptive_poll_interval(base, false, false, false, 2),
            Duration::from_secs(6)
        );
    }
}
