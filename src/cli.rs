use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand};
use serde::Serialize;

use crate::config::{config_path, default_config_toml, load_config, Config};
use crate::detector::detect_pane;
use crate::detector::parsers::strip_ansi_lines;
use crate::hooks::{run_install_hooks, HookActionKind, HookAgent, InstallOptions};
use crate::model::{DetectionResult, HostHealth, RawPane};
use crate::supervisor::{probe_all_once, probe_hosts_once, probe_hosts_once_with_deep};
use crate::update::{run_update_command, UpdateOptions};
use crate::web::{run_web_command, WebServerConfig, DEFAULT_WEB_PORT};

#[derive(Debug, Parser)]
#[command(
    name = "atm",
    version = env!("ATM_VERSION"),
    about = "Agentic Tmux Manager - monitor and manage AI coding agents in tmux"
)]
pub struct Cli {
    /// Path to an alternate configuration file.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Additional remote SSH host(s) to monitor (repeatable).
    #[arg(long = "host", value_name = "SSH_TARGET")]
    pub hosts: Vec<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List detected agents across tmux panes.
    List {
        /// Output results as JSON.
        #[arg(long)]
        json: bool,

        /// Filter to or include specific host(s) / SSH targets (repeatable).
        #[arg(long = "host", value_name = "SSH_TARGET")]
        hosts: Vec<String>,

        /// Include non-agent panes in the output.
        #[arg(long)]
        all_panes: bool,
    },

    /// Explain agent identification and detection cascade for a specific pane.
    Explain {
        /// Host name or SSH target (for example: "local" or "devbox").
        host: String,

        /// Tmux pane id (for example: "%0").
        pane_id: String,
    },

    /// Write a starter configuration file at ~/.config/atm/config.toml.
    Init {
        /// Overwrite an existing configuration file.
        #[arg(long)]
        force: bool,
    },

    /// Install, update, or remove optional agent lifecycle hooks.
    InstallHooks {
        /// Remote host name or SSH target (defaults to local machine).
        #[arg(long, value_name = "HOST")]
        host: Option<String>,

        /// Restrict operation to specific agent(s) (repeatable: claude, codex, opencode, pi, hermes, agy).
        #[arg(long = "agent", value_name = "AGENT")]
        agents: Vec<String>,

        /// Target all supported agents even if not currently detected.
        #[arg(long)]
        all: bool,

        /// Preview hook changes without modifying any files.
        #[arg(long)]
        dry_run: bool,

        /// Remove atm-managed hooks while preserving existing user hooks.
        #[arg(long)]
        uninstall: bool,
    },

    /// Remove atm-managed agent lifecycle hooks and prune empty plugin directories.
    UninstallHooks {
        /// Remote host name or SSH target (defaults to local machine).
        #[arg(long, value_name = "HOST")]
        host: Option<String>,

        /// Restrict operation to specific agent(s) (repeatable: claude, codex, opencode, pi, hermes, agy).
        #[arg(long = "agent", value_name = "AGENT")]
        agents: Vec<String>,

        /// Target all supported agents even if not currently detected.
        #[arg(long)]
        all: bool,

        /// Preview hook removals without modifying any files.
        #[arg(long)]
        dry_run: bool,
    },

    /// Check GitHub Releases for a newer version of atm and optionally self-update.
    Update {
        /// Check for updates without downloading or modifying the installed binary.
        #[arg(long)]
        check: bool,

        /// Install a specific release tag (for example: "v0.2.0").
        #[arg(long, value_name = "TAG")]
        version: Option<String>,

        /// Reinstall even when already up to date or installed via Homebrew.
        #[arg(long)]
        force: bool,

        /// Output update status as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Start the local HTTP + SSE API server (and embedded web UI).
    Serve {
        /// IP address to bind (defaults to 127.0.0.1).
        #[arg(long, default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
        bind: IpAddr,

        /// TCP port to listen on (0 selects an ephemeral port).
        #[arg(long, default_value_t = DEFAULT_WEB_PORT)]
        port: u16,

        /// Disable all mutating API endpoints (monitoring only).
        #[arg(long)]
        read_only: bool,

        /// Explicit bearer token (at least 12 characters). Generates a random token if omitted.
        #[arg(long, value_name = "TOKEN")]
        token: Option<String>,

        /// Additional remote SSH host(s) to monitor (repeatable).
        #[arg(long = "host", value_name = "SSH_TARGET")]
        hosts: Vec<String>,
    },

    /// Start the embedded web UI server and open it in the default browser.
    Web {
        /// IP address to bind (defaults to 127.0.0.1).
        #[arg(long, default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
        bind: IpAddr,

        /// TCP port to listen on (0 selects an ephemeral port).
        #[arg(long, default_value_t = DEFAULT_WEB_PORT)]
        port: u16,

        /// Disable all mutating API endpoints (monitoring only).
        #[arg(long)]
        read_only: bool,

        /// Explicit bearer token (at least 12 characters). Generates a random token if omitted.
        #[arg(long, value_name = "TOKEN")]
        token: Option<String>,

        /// Do not open the system browser automatically.
        #[arg(long)]
        no_open: bool,

        /// Additional remote SSH host(s) to monitor (repeatable).
        #[arg(long = "host", value_name = "SSH_TARGET")]
        hosts: Vec<String>,
    },
}

#[derive(Debug, Serialize)]
struct ListEntry<'a> {
    host: &'a str,
    session: &'a str,
    window: String,
    pane_id: &'a str,
    agent: Option<String>,
    state: Option<String>,
    source: Option<String>,
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens: Option<crate::model::TokenUsage>,
    command: &'a str,
    path: &'a str,
}

pub async fn run(cli: Cli) -> Result<()> {
    if let Some(Command::Init { force }) = cli.command {
        return cmd_init(cli.config, force);
    }

    let config = load_config(cli.config.as_deref())?;

    match cli.command {
        None => crate::ui::run_tui(config, cli.hosts).await,
        Some(Command::List {
            json,
            mut hosts,
            all_panes,
        }) => {
            let mut merged_hosts = cli.hosts;
            merged_hosts.append(&mut hosts);
            cmd_list(&config, json, &merged_hosts, all_panes).await
        }
        Some(Command::Explain { host, pane_id }) => {
            cmd_explain(&config, &host, &pane_id, &cli.hosts).await
        }
        Some(Command::Init { .. }) => unreachable!("handled before config load"),
        Some(Command::InstallHooks {
            host,
            agents,
            all,
            dry_run,
            uninstall,
        }) => {
            let effective_host = resolve_single_host_arg(host, &cli.hosts, "install-hooks")?;
            cmd_install_hooks(&config, effective_host, agents, all, dry_run, uninstall).await
        }
        Some(Command::UninstallHooks {
            host,
            agents,
            all,
            dry_run,
        }) => {
            let effective_host = resolve_single_host_arg(host, &cli.hosts, "uninstall-hooks")?;
            cmd_install_hooks(&config, effective_host, agents, all, dry_run, true).await
        }
        Some(Command::Update {
            check,
            version,
            force,
            json,
        }) => {
            let opts = UpdateOptions {
                check_only: check,
                target_version: version,
                force,
                json,
            };
            run_update_command(&opts).await
        }
        Some(Command::Serve {
            bind,
            port,
            read_only,
            token,
            mut hosts,
        }) => {
            let mut merged_hosts = cli.hosts;
            merged_hosts.append(&mut hosts);
            let web_cfg = WebServerConfig {
                bind,
                port,
                read_only,
                token,
                open_browser: false,
            };
            run_web_command(config, merged_hosts, web_cfg).await
        }
        Some(Command::Web {
            bind,
            port,
            read_only,
            token,
            no_open,
            mut hosts,
        }) => {
            let mut merged_hosts = cli.hosts;
            merged_hosts.append(&mut hosts);
            let web_cfg = WebServerConfig {
                bind,
                port,
                read_only,
                token,
                open_browser: !no_open,
            };
            run_web_command(config, merged_hosts, web_cfg).await
        }
    }
}

fn resolve_single_host_arg(
    host: Option<String>,
    global_hosts: &[String],
    cmd_name: &str,
) -> Result<Option<String>> {
    match (host, global_hosts) {
        (Some(h), []) => Ok(Some(h)),
        (None, []) => Ok(None),
        (None, [single]) => Ok(Some(single.clone())),
        (Some(_), [..]) | (None, [_, _, ..]) => {
            bail!("{cmd_name} accepts at most one --host target at a time");
        }
    }
}

async fn cmd_list(
    config: &Config,
    as_json: bool,
    host_filters: &[String],
    all_panes: bool,
) -> Result<()> {
    let (host_infos, probes) = match host_filters {
        [] => probe_all_once(config, None, &[]).await,
        [single] => probe_all_once(config, Some(single), &[]).await,
        many => probe_hosts_once(config, many, &[]).await,
    };

    let mut offline_errors = Vec::new();
    for info in &host_infos {
        if let HostHealth::Offline(err) = &info.health {
            offline_errors.push(format!("{}: {err}", info.name));
            eprintln!("warning: host '{}' offline: {err}", info.name);
        }
    }

    if probes.is_empty() && !offline_errors.is_empty() && !host_filters.is_empty() {
        bail!(
            "failed to probe requested host(s): {}",
            offline_errors.join("; ")
        );
    }

    let now = Utc::now();
    let mut rows: Vec<(String, RawPane, Option<DetectionResult>)> = Vec::new();
    let mut unmanaged = Vec::new();

    for probe in probes {
        let host_name = probe.host;
        unmanaged.extend(probe.unmanaged_agents);
        for pane in probe.panes {
            let det = detect_pane(&pane, config, now);
            if det.is_some() || all_panes {
                rows.push((host_name.clone(), pane, det));
            }
        }
    }

    rows.sort_by(|(a_host, a_pane, a_det), (b_host, b_pane, b_det)| {
        let a_rank = a_det.as_ref().map(|d| d.state.urgency_rank()).unwrap_or(99);
        let b_rank = b_det.as_ref().map(|d| d.state.urgency_rank()).unwrap_or(99);
        a_rank
            .cmp(&b_rank)
            .then_with(|| a_host.cmp(b_host))
            .then_with(|| a_pane.pane_id.cmp(&b_pane.pane_id))
    });

    if as_json {
        let entries: Vec<ListEntry<'_>> = rows
            .iter()
            .map(|(host, pane, det)| ListEntry {
                host: host.as_str(),
                session: &pane.session_name,
                window: format!("{}:{}", pane.window_index, pane.window_name),
                pane_id: &pane.pane_id,
                agent: det.as_ref().map(|d| d.agent.to_string()),
                state: det.as_ref().map(|d| d.state.to_string()),
                source: det.as_ref().map(|d| d.source.to_string()),
                detail: det
                    .as_ref()
                    .and_then(|d| d.state.detail().map(ToString::to_string)),
                tokens: det.as_ref().and_then(|d| d.tokens.clone()),
                command: &pane.pane_current_command,
                path: &pane.pane_current_path,
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }

    if rows.is_empty() {
        if host_infos.len() == 1 {
            println!("No agent panes found on host '{}'.", host_infos[0].name);
        } else {
            println!("No agent panes found across {} host(s).", host_infos.len());
        }
        print_unmanaged_summary(config, &unmanaged);
        return Ok(());
    }

    println!(
        "{:<12} {:<14} {:<6} {:<10} {:<14} {:<10} DETAIL / COMMAND",
        "HOST", "SESSION", "PANE", "AGENT", "STATE", "SOURCE"
    );
    for (host, pane, det) in &rows {
        let agent = det
            .as_ref()
            .map(|d| d.agent.to_string())
            .unwrap_or_else(|| "-".to_string());
        let state = det
            .as_ref()
            .map(|d| d.state.to_string())
            .unwrap_or_else(|| "-".to_string());
        let source = det
            .as_ref()
            .map(|d| d.source.to_string())
            .unwrap_or_else(|| "-".to_string());
        let info = det
            .as_ref()
            .and_then(|d| d.state.detail())
            .unwrap_or(pane.pane_current_command.as_str());
        println!(
            "{:<12} {:<14} {:<6} {:<10} {:<14} {:<10} {}",
            host, pane.session_name, pane.pane_id, agent, state, source, info
        );
    }

    print_unmanaged_summary(config, &unmanaged);
    Ok(())
}

fn print_unmanaged_summary(config: &Config, unmanaged: &[crate::model::UnmanagedAgent]) {
    if !config.warn_unmanaged_agents || unmanaged.is_empty() {
        return;
    }
    let items: Vec<String> = unmanaged
        .iter()
        .map(|u| format!("{} on {} (pid {}, {})", u.agent, u.host, u.pid, u.tty))
        .collect();
    println!("\nOutside tmux (not previewable): {}", items.join(", "));
}

async fn cmd_explain(
    config: &Config,
    host: &str,
    pane_id: &str,
    extra_hosts: &[String],
) -> Result<()> {
    let filters = vec![host.trim().to_string()];
    let (host_infos, probes) =
        probe_hosts_once_with_deep(config, &filters, extra_hosts, Some(pane_id)).await;

    let Some(probe) = probes.into_iter().next() else {
        if let Some(info) = host_infos.first() {
            if let HostHealth::Offline(err) = &info.health {
                bail!("failed to probe host '{}': {err}", info.name);
            }
        }
        bail!("host '{host}' could not be probed");
    };

    let Some(pane) = probe.panes.iter().find(|p| p.pane_id == pane_id) else {
        bail!("pane '{pane_id}' was not found on host '{}'", probe.host);
    };

    let now = Utc::now();
    let detection = detect_pane(pane, config, now);

    println!("Host: {}", probe.host);
    println!(
        "Tmux version: {}",
        probe
            .tmux_version
            .as_ref()
            .map(|v| format!(
                "{} (osc94={}, osc7501={})",
                v.raw,
                v.supports_osc94(),
                v.supports_osc7501()
            ))
            .unwrap_or_else(|| "unknown".to_string())
    );
    println!(
        "Pane: {} (session={} window={}:{} index={} pid={})",
        pane.pane_id,
        pane.session_name,
        pane.window_index,
        pane.window_name,
        pane.pane_index,
        pane.pane_pid
    );
    println!("Command: {}", pane.pane_current_command);
    println!("Title: {}", pane.pane_title);
    println!("Path: {}", pane.pane_current_path);
    println!(
        "Screen: alternate_on={} captured_lines={} history_lines={}",
        pane.pane_alternate_on,
        pane.captured_ansi
            .as_deref()
            .map(|c| c.lines().count())
            .unwrap_or(0),
        pane.history_text
            .as_deref()
            .map(|h| h.lines().count())
            .unwrap_or(0)
    );
    println!("Child processes ({}):", pane.child_commands.len());
    for child in &pane.child_commands {
        println!("  - {child}");
    }
    println!(
        "OSC 7501: state={:?} name={:?} message={:?}",
        pane.pane_program_state, pane.pane_program_name, pane.pane_program_message
    );
    println!(
        "OSC 9;4: pane_pb_state={:?} last_output_time={:?}",
        pane.pane_pb_state, pane.pane_last_output_time
    );
    println!(
        "Hook options: @atm_agent={:?} @atm_state={:?} @atm_ts={:?} @atm_detail={:?} @atm_tokens={:?} @atm_name={:?}",
        pane.hook_agent, pane.hook_state, pane.hook_ts, pane.hook_detail, pane.hook_tokens, pane.custom_name
    );
    for meta in &pane.agent_metadata {
        println!(
            "Agent metadata [{}]: tokens={:?} model={:?} session_id={:?} status={:?}",
            meta.agent, meta.tokens, meta.model, meta.session_id, meta.session_status
        );
    }

    match detection {
        Some(det) => {
            println!("Detected agent: {}", det.agent);
            println!("Detected state: {}", det.state);
            println!("Detection source: {}", det.source);
            println!("Detection reason: {}", det.reason);
            if let Some(summary) = det
                .tokens
                .as_ref()
                .and_then(crate::model::TokenUsage::format_full_summary)
            {
                println!("Tokens: {summary}");
            }
        }
        None => {
            println!("Detected agent: none");
        }
    }

    if let Some(captured) = &pane.captured_ansi {
        let lines = strip_ansi_lines(captured);
        let tail_start = lines.len().saturating_sub(20);
        println!("Captured tail (last {} lines):", lines.len() - tail_start);
        for line in &lines[tail_start..] {
            println!("  | {line}");
        }
    } else {
        println!("Captured tail: <none>");
    }

    Ok(())
}

fn cmd_init(explicit_path: Option<PathBuf>, force: bool) -> Result<()> {
    let target = explicit_path.unwrap_or_else(config_path);
    if target.exists() && !force {
        bail!(
            "config file already exists at {} (pass --force to overwrite)",
            target.display()
        );
    }

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config directory {}", parent.display()))?;
    }

    fs::write(&target, default_config_toml())
        .with_context(|| format!("failed to write config file at {}", target.display()))?;

    println!("Wrote starter configuration to {}", target.display());
    Ok(())
}

async fn cmd_install_hooks(
    config: &Config,
    host: Option<String>,
    raw_agents: Vec<String>,
    all: bool,
    dry_run: bool,
    uninstall: bool,
) -> Result<()> {
    let mut parsed_agents = Vec::with_capacity(raw_agents.len());
    for raw in raw_agents {
        let agent: HookAgent = raw.parse()?;
        parsed_agents.push(agent);
    }

    let opts = InstallOptions {
        agents: parsed_agents,
        host: host.clone(),
        dry_run,
        uninstall,
        all,
    };

    let summaries = run_install_hooks(config, &opts).await?;

    let target_label = host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("local"))
        .map(|h| format!("remote:{h}"))
        .unwrap_or_else(|| "local".to_string());
    let verb = if uninstall { "uninstall" } else { "install" };
    if dry_run {
        println!("[dry-run] Hook {verb} plan ({target_label}):");
    } else {
        println!("Hook {verb} summary ({target_label}):");
    }

    println!("{:<10} {:<10} {:<48} DETAIL", "AGENT", "ACTION", "PATH");
    for item in &summaries {
        let mut details = Vec::new();
        if let Some(bak) = &item.backup_path {
            details.push(format!("backup: {bak}"));
        }
        if let Some(note) = &item.note {
            details.push(note.clone());
        }
        println!(
            "{:<10} {:<10} {:<48} {}",
            item.agent,
            item.action,
            item.path,
            details.join("; ")
        );
    }

    if dry_run {
        let mut printed_preview = false;
        for item in &summaries {
            if let Some(preview) = &item.preview {
                if !printed_preview {
                    println!();
                    printed_preview = true;
                }
                println!("=== {} ({}) ===", item.agent, item.action);
                print!("{preview}");
            }
        }
        println!("\nDry run complete: no files were modified.");
    } else {
        let skipped = summaries
            .iter()
            .filter(|s| s.action == HookActionKind::SkipNotInstalled)
            .count();
        if skipped > 0 && !all && opts.agents.is_empty() {
            println!(
                "Note: skipped {skipped} undetected agent(s); pass --all or --agent <name> to target them."
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_accepts_repeatable_host_flag_on_root_and_list() {
        let root = Cli::try_parse_from(["atm", "--host", "devbox", "--host", "alice@gpu"])
            .expect("root --host flags");
        assert_eq!(root.hosts, vec!["devbox", "alice@gpu"]);
        assert!(root.command.is_none());

        let list = Cli::try_parse_from([
            "atm", "list", "--json", "--host", "local", "--host", "devbox",
        ])
        .expect("list --host flags");
        match list.command {
            Some(Command::List { json, hosts, .. }) => {
                assert!(json);
                assert_eq!(hosts, vec!["local", "devbox"]);
            }
            other => panic!("expected List command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_install_hooks_flags() {
        let parsed = Cli::try_parse_from([
            "atm",
            "install-hooks",
            "--host",
            "devbox",
            "--agent",
            "claude",
            "--agent",
            "hermes",
            "--all",
            "--dry-run",
            "--uninstall",
        ])
        .expect("install-hooks flags");

        match parsed.command {
            Some(Command::InstallHooks {
                host,
                agents,
                all,
                dry_run,
                uninstall,
            }) => {
                assert_eq!(host.as_deref(), Some("devbox"));
                assert_eq!(agents, vec!["claude", "hermes"]);
                assert!(all);
                assert!(dry_run);
                assert!(uninstall);
            }
            other => panic!("expected InstallHooks command, got {other:?}"),
        }

        let uninstall_cmd = Cli::try_parse_from([
            "atm",
            "uninstall-hooks",
            "--host",
            "devbox",
            "--agent",
            "opencode",
            "--dry-run",
        ])
        .expect("uninstall-hooks flags");

        match uninstall_cmd.command {
            Some(Command::UninstallHooks {
                host,
                agents,
                all,
                dry_run,
            }) => {
                assert_eq!(host.as_deref(), Some("devbox"));
                assert_eq!(agents, vec!["opencode"]);
                assert!(!all);
                assert!(dry_run);
            }
            other => panic!("expected UninstallHooks command, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn cli_run_init_with_nonexistent_explicit_config_path_succeeds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("nested").join("config.toml");

        let cli = Cli::try_parse_from(["atm", "--config", cfg_path.to_str().unwrap(), "init"])
            .expect("parse init");
        run(cli).await.expect("init should create missing config");
        assert!(cfg_path.is_file());

        let cli_no_force =
            Cli::try_parse_from(["atm", "--config", cfg_path.to_str().unwrap(), "init"])
                .expect("parse second init");
        assert!(run(cli_no_force).await.is_err());

        let cli_force = Cli::try_parse_from([
            "atm",
            "--config",
            cfg_path.to_str().unwrap(),
            "init",
            "--force",
        ])
        .expect("parse force init");
        run(cli_force).await.expect("init --force should overwrite");
    }
}
