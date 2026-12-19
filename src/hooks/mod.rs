pub mod templates;

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use chrono::Utc;

use crate::config::Config;
use crate::hooks::templates::{
    is_atm_managed_standalone, merge_hermes_yaml, merge_json_hooks, opencode_plugin_source,
    pi_extension_source, STANDALONE_FILE_MARKER,
};
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::ssh::SshTransport;

pub use templates::{HookAgent, ParseHookAgentError};

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub agents: Vec<HookAgent>,
    pub host: Option<String>,
    pub dry_run: bool,
    pub uninstall: bool,
    pub all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookActionKind {
    Create,
    Update,
    Remove,
    Unchanged,
    SkipNotInstalled,
}

impl HookActionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Remove => "remove",
            Self::Unchanged => "unchanged",
            Self::SkipNotInstalled => "skip",
        }
    }
}

impl std::fmt::Display for HookActionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookActionSummary {
    pub agent: HookAgent,
    pub path: String,
    pub action: HookActionKind,
    pub backup_path: Option<String>,
    pub note: Option<String>,
    pub preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePlan {
    Write {
        content: String,
        kind: HookActionKind,
    },
    DeleteFile,
    Unchanged {
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAgentSnapshot {
    pub detected: bool,
    pub existing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReadSnapshot {
    pub remote_home: String,
    pub agents: HashMap<HookAgent, RemoteAgentSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteMutation {
    Write {
        relative_path: &'static str,
        content: String,
    },
    Delete {
        relative_path: &'static str,
        prune_empty_parent: bool,
    },
}

pub async fn run_install_hooks(
    config: &Config,
    opts: &InstallOptions,
) -> Result<Vec<HookActionSummary>> {
    match opts
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => apply_local_hooks(opts),
        Some(host) if host.eq_ignore_ascii_case("local") => apply_local_hooks(opts),
        Some(host) => apply_remote_hooks(config, host, opts).await,
    }
}

pub fn apply_local_hooks(opts: &InstallOptions) -> Result<Vec<HookActionSummary>> {
    let home = dirs::home_dir()
        .context("could not determine user home directory for local hook installation")?;
    let path_env = std::env::var_os("PATH");
    apply_local_hooks_with_env(&home, path_env.as_deref(), opts)
}

pub fn apply_local_hooks_in_home(
    home: &Path,
    opts: &InstallOptions,
) -> Result<Vec<HookActionSummary>> {
    apply_local_hooks_with_env(home, None, opts)
}

pub fn apply_local_hooks_with_env(
    home: &Path,
    path_env: Option<&OsStr>,
    opts: &InstallOptions,
) -> Result<Vec<HookActionSummary>> {
    let (agents, explicit_or_all) = resolve_candidate_agents(opts);
    let now_ts = Utc::now().timestamp();
    let mut summaries = Vec::with_capacity(agents.len());

    for agent in agents {
        let target_path = home.join(agent.relative_target_path());
        let display_path = target_path.display().to_string();

        if !explicit_or_all && !is_agent_detected_locally(home, path_env, agent) {
            summaries.push(HookActionSummary {
                agent,
                path: display_path,
                action: HookActionKind::SkipNotInstalled,
                backup_path: None,
                note: Some("not detected (use --all or --agent to force)".to_string()),
                preview: None,
            });
            continue;
        }

        let existing = if target_path.exists() {
            let content = fs::read_to_string(&target_path).with_context(|| {
                format!(
                    "failed to read existing hook file {}",
                    target_path.display()
                )
            })?;
            Some(content)
        } else {
            None
        };

        let plan = plan_hook_file(agent, existing.as_deref(), opts.uninstall)?;

        if opts.dry_run {
            let preview = format_preview(&display_path, existing.as_deref(), &plan);
            let (action, note) = match plan {
                FilePlan::Write { kind, .. } => (kind, Some("dry-run (no files written)".into())),
                FilePlan::DeleteFile => (
                    HookActionKind::Remove,
                    Some("dry-run (no files removed)".into()),
                ),
                FilePlan::Unchanged { note } => (HookActionKind::Unchanged, note),
            };
            summaries.push(HookActionSummary {
                agent,
                path: display_path,
                action,
                backup_path: None,
                note,
                preview,
            });
            continue;
        }

        match plan {
            FilePlan::Write { content, kind } => {
                let backup_path = if existing.is_some() {
                    let bak = create_backup(&target_path, now_ts)?;
                    Some(bak.display().to_string())
                } else {
                    None
                };

                atomic_write_file(&target_path, &content)?;

                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: kind,
                    backup_path,
                    note: None,
                    preview: None,
                });
            }
            FilePlan::DeleteFile => {
                if target_path.exists() {
                    fs::remove_file(&target_path).with_context(|| {
                        format!(
                            "failed to remove managed hook file {}",
                            target_path.display()
                        )
                    })?;
                }

                if agent.is_standalone() {
                    remove_standalone_backups(&target_path);
                    if let Some(parent) = target_path.parent() {
                        // Only succeeds when the plugins/extensions directory is completely empty.
                        let _ = fs::remove_dir(parent);
                    }
                }

                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: HookActionKind::Remove,
                    backup_path: None,
                    note: None,
                    preview: None,
                });
            }
            FilePlan::Unchanged { note } => {
                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: HookActionKind::Unchanged,
                    backup_path: None,
                    note,
                    preview: None,
                });
            }
        }
    }

    Ok(summaries)
}

pub fn resolve_remote_transport(config: &Config, host_spec: &str) -> Result<SshTransport> {
    let trimmed = host_spec.trim();
    if trimmed.is_empty() {
        bail!("remote host must not be empty");
    }

    if let Some(cfg) = config.hosts.iter().find(|h| {
        h.name.eq_ignore_ascii_case(trimmed) || h.ssh_target.eq_ignore_ascii_case(trimmed)
    }) {
        return Ok(SshTransport::new(
            cfg.name.clone(),
            cfg.ssh_target.clone(),
            cfg.tmux_bin.clone(),
            cfg.tmux_socket.clone(),
        ));
    }

    Ok(SshTransport::new(
        trimmed.to_string(),
        trimmed.to_string(),
        None,
        None,
    ))
}

pub async fn apply_remote_hooks(
    config: &Config,
    host: &str,
    opts: &InstallOptions,
) -> Result<Vec<HookActionSummary>> {
    let transport = resolve_remote_transport(config, host)?;
    apply_remote_hooks_with_transport(&transport, opts).await
}

pub async fn apply_remote_hooks_with_transport(
    transport: &SshTransport,
    opts: &InstallOptions,
) -> Result<Vec<HookActionSummary>> {
    let (agents, explicit_or_all) = resolve_candidate_agents(opts);
    let sentinel = generate_sentinel();
    let read_script = build_remote_read_script(&sentinel, &agents);

    let read_stdout = transport
        .exec_remote_shell(&read_script)
        .await
        .with_context(|| {
            format!(
                "failed to inspect remote hook files on '{}'",
                transport.ssh_target()
            )
        })?;

    let snapshot = parse_remote_read_output(&sentinel, &read_stdout)?;
    let now_ts = Utc::now().timestamp();

    let (summaries, mutations) = plan_remote_actions(
        &snapshot,
        &agents,
        explicit_or_all,
        opts.uninstall,
        opts.dry_run,
        now_ts,
    )?;

    if !opts.dry_run && !mutations.is_empty() {
        let write_script = build_remote_write_script(&mutations, now_ts);
        transport
            .exec_remote_shell(&write_script)
            .await
            .with_context(|| {
                format!(
                    "failed to write remote hook files on '{}'",
                    transport.ssh_target()
                )
            })?;
    }

    Ok(summaries)
}

pub fn plan_hook_file(
    agent: HookAgent,
    existing: Option<&str>,
    uninstall: bool,
) -> Result<FilePlan> {
    match agent {
        HookAgent::Claude | HookAgent::Codex | HookAgent::Agy => {
            let Some(updated) = merge_json_hooks(existing, agent, uninstall)? else {
                return Ok(FilePlan::Unchanged { note: None });
            };
            if uninstall && updated.trim() == "{}" {
                return Ok(FilePlan::DeleteFile);
            }
            let kind = if uninstall {
                HookActionKind::Remove
            } else if existing.is_some() {
                HookActionKind::Update
            } else {
                HookActionKind::Create
            };
            Ok(FilePlan::Write {
                content: updated,
                kind,
            })
        }
        HookAgent::Hermes => {
            let Some(updated) = merge_hermes_yaml(existing, uninstall)? else {
                return Ok(FilePlan::Unchanged { note: None });
            };
            let kind = if uninstall {
                HookActionKind::Remove
            } else if existing.is_some() {
                HookActionKind::Update
            } else {
                HookActionKind::Create
            };
            Ok(FilePlan::Write {
                content: updated,
                kind,
            })
        }
        HookAgent::Pi | HookAgent::OpenCode => {
            let desired = match agent {
                HookAgent::Pi => pi_extension_source(),
                HookAgent::OpenCode => opencode_plugin_source(),
                _ => unreachable!(),
            };

            if uninstall {
                let Some(content) = existing else {
                    return Ok(FilePlan::Unchanged { note: None });
                };
                if !is_atm_managed_standalone(content) {
                    return Ok(FilePlan::Unchanged {
                        note: Some(format!(
                            "refused to delete: missing '{STANDALONE_FILE_MARKER}' marker"
                        )),
                    });
                }
                return Ok(FilePlan::DeleteFile);
            }

            match existing {
                None => Ok(FilePlan::Write {
                    content: desired.to_string(),
                    kind: HookActionKind::Create,
                }),
                Some(content) if content == desired => Ok(FilePlan::Unchanged { note: None }),
                Some(_) => Ok(FilePlan::Write {
                    content: desired.to_string(),
                    kind: HookActionKind::Update,
                }),
            }
        }
    }
}

pub fn build_remote_read_script(sentinel: &str, agents: &[HookAgent]) -> String {
    let quoted_sentinel = shell_quote(sentinel);
    let mut script = String::new();
    script.push_str(&format!(
        r##"set -eu
S={quoted_sentinel}
atm_b64_encode() {{
  if command -v base64 >/dev/null 2>&1; then
    base64 | tr -d '\r\n'
  elif command -v openssl >/dev/null 2>&1; then
    openssl base64 -A
  else
    echo "atm: no base64 encoder found on remote host" >&2
    exit 1
  fi
}}
printf '%s HOME %s\n' "$S" "$HOME"
"##
    ));

    for &agent in agents {
        let name = agent.as_str();
        let rel = agent.relative_target_path();
        let dir = agent.detection_config_dir();

        let mut check_parts = vec![
            format!("[ -d \"$HOME/{dir}\" ]"),
            format!("[ -f \"$HOME/{rel}\" ]"),
        ];
        for bin in agent.binary_names() {
            check_parts.push(format!("command -v {} >/dev/null 2>&1", shell_quote(bin)));
        }
        let check_expr = check_parts.join(" || ");

        script.push_str(&format!(
            r##"if {check_expr}; then
  printf '%s PRESENT {name} 1\n' "$S"
else
  printf '%s PRESENT {name} 0\n' "$S"
fi
TARGET="$HOME/{rel}"
if [ -f "$TARGET" ]; then
  printf '%s FILE {name} EXISTS\n' "$S"
  if [ -s "$TARGET" ]; then
    atm_b64_encode < "$TARGET"
    printf '\n'
  fi
  printf '%s FILE_END {name}\n' "$S"
else
  printf '%s FILE {name} MISSING\n' "$S"
fi
"##
        ));
    }

    script.push_str("printf '%s END\\n' \"$S\"\n");
    script
}

pub fn parse_remote_read_output(sentinel: &str, stdout: &str) -> Result<RemoteReadSnapshot> {
    if sentinel.is_empty() {
        bail!("remote read sentinel must not be empty");
    }

    let prefix = format!("{sentinel} ");
    let mut seen_sentinel = false;
    let mut remote_home = String::new();
    let mut agents: HashMap<HookAgent, RemoteAgentSnapshot> = HashMap::new();
    let mut active_file: Option<(HookAgent, String)> = None;

    for line in stdout.lines() {
        if let Some(header) = line.strip_prefix(&prefix) {
            seen_sentinel = true;

            if let Some(home) = header.strip_prefix("HOME ") {
                remote_home = home.trim().to_string();
                continue;
            }
            if let Some(rest) = header.strip_prefix("PRESENT ") {
                let mut parts = rest.split_whitespace();
                let Some(agent_raw) = parts.next() else {
                    continue;
                };
                let Some(flag) = parts.next() else {
                    continue;
                };
                let agent: HookAgent = agent_raw.parse()?;
                let entry = agents.entry(agent).or_insert(RemoteAgentSnapshot {
                    detected: false,
                    existing: None,
                });
                entry.detected = flag == "1";
                continue;
            }
            if let Some(rest) = header.strip_prefix("FILE ") {
                let mut parts = rest.split_whitespace();
                let Some(agent_raw) = parts.next() else {
                    continue;
                };
                let Some(status) = parts.next() else {
                    continue;
                };
                let agent: HookAgent = agent_raw.parse()?;
                let entry = agents.entry(agent).or_insert(RemoteAgentSnapshot {
                    detected: false,
                    existing: None,
                });
                if status == "EXISTS" {
                    active_file = Some((agent, String::new()));
                } else {
                    entry.existing = None;
                }
                continue;
            }
            if let Some(agent_raw) = header.strip_prefix("FILE_END ") {
                let agent: HookAgent = agent_raw.trim().parse()?;
                if let Some((active_agent, b64)) = active_file.take() {
                    if active_agent != agent {
                        bail!(
                            "mismatched remote file end marker: expected '{}', got '{}'",
                            active_agent.as_str(),
                            agent.as_str()
                        );
                    }
                    let bytes = base64_decode(&b64).with_context(|| {
                        format!("failed to decode remote file for '{}'", agent.as_str())
                    })?;
                    let text = String::from_utf8(bytes).with_context(|| {
                        format!(
                            "remote hook file for '{}' is not valid UTF-8",
                            agent.as_str()
                        )
                    })?;
                    let entry = agents.entry(agent).or_insert(RemoteAgentSnapshot {
                        detected: false,
                        existing: None,
                    });
                    entry.existing = Some(text);
                }
                continue;
            }
            if header == "END" {
                break;
            }
            continue;
        }

        if let Some((_, ref mut b64_buf)) = active_file {
            b64_buf.push_str(line.trim());
        }
    }

    if !seen_sentinel {
        bail!("remote hook inspection did not return expected sentinel");
    }

    if active_file.is_some() {
        bail!("remote hook inspection output ended before FILE_END marker");
    }

    Ok(RemoteReadSnapshot {
        remote_home,
        agents,
    })
}

pub fn plan_remote_actions(
    snapshot: &RemoteReadSnapshot,
    agents: &[HookAgent],
    explicit_or_all: bool,
    uninstall: bool,
    dry_run: bool,
    unix_ts: i64,
) -> Result<(Vec<HookActionSummary>, Vec<RemoteMutation>)> {
    let mut summaries = Vec::with_capacity(agents.len());
    let mut mutations = Vec::new();

    for &agent in agents {
        let rel = agent.relative_target_path();
        let display_path = if snapshot.remote_home.is_empty() {
            format!("~/{rel}")
        } else {
            format!("{}/{rel}", snapshot.remote_home.trim_end_matches('/'))
        };

        let remote_state = snapshot.agents.get(&agent);
        let detected = remote_state.is_some_and(|s| s.detected);
        let existing = remote_state.and_then(|s| s.existing.as_deref());

        if !explicit_or_all && !detected {
            summaries.push(HookActionSummary {
                agent,
                path: display_path,
                action: HookActionKind::SkipNotInstalled,
                backup_path: None,
                note: Some("not detected on remote host (use --all or --agent to force)".into()),
                preview: None,
            });
            continue;
        }

        let plan = plan_hook_file(agent, existing, uninstall)?;
        let preview = if dry_run {
            format_preview(&display_path, existing, &plan)
        } else {
            None
        };

        match plan {
            FilePlan::Write { content, kind } => {
                let backup_path = if !dry_run && existing.is_some() {
                    Some(format!("{display_path}.bak.{unix_ts}"))
                } else {
                    None
                };
                if !dry_run {
                    mutations.push(RemoteMutation::Write {
                        relative_path: rel,
                        content,
                    });
                }
                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: kind,
                    backup_path,
                    note: dry_run.then(|| "dry-run (no remote files written)".to_string()),
                    preview,
                });
            }
            FilePlan::DeleteFile => {
                if !dry_run {
                    mutations.push(RemoteMutation::Delete {
                        relative_path: rel,
                        prune_empty_parent: agent.is_standalone(),
                    });
                }
                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: HookActionKind::Remove,
                    backup_path: None,
                    note: dry_run.then(|| "dry-run (no remote files removed)".to_string()),
                    preview,
                });
            }
            FilePlan::Unchanged { note } => {
                summaries.push(HookActionSummary {
                    agent,
                    path: display_path,
                    action: HookActionKind::Unchanged,
                    backup_path: None,
                    note,
                    preview: None,
                });
            }
        }
    }

    Ok((summaries, mutations))
}

pub fn build_remote_write_script(mutations: &[RemoteMutation], unix_ts: i64) -> String {
    let mut script = String::new();
    script.push_str(&format!(
        r##"set -eu
TS={unix_ts}
atm_b64_decode() {{
  if printf 'QQ==' | base64 -d >/dev/null 2>&1; then
    base64 -d
  elif printf 'QQ==' | base64 -D >/dev/null 2>&1; then
    base64 -D
  elif command -v openssl >/dev/null 2>&1; then
    openssl base64 -d -A
  else
    echo "atm: no base64 decoder found on remote host" >&2
    exit 1
  fi
}}
atm_backup_file() {{
  src="$1"
  bak="${{src}}.bak.${{TS}}"
  if [ -e "$bak" ]; then
    n=1
    while [ -e "${{bak}}.${{n}}" ]; do
      n=$((n + 1))
    done
    bak="${{bak}}.${{n}}"
  fi
  cp -p "$src" "$bak"
}}
atm_copy_mode() {{
  src="$1"
  dst="$2"
  mode=$(stat -c '%a' "$src" 2>/dev/null || stat -f '%Lp' "$src" 2>/dev/null || true)
  if [ -n "$mode" ]; then
    chmod "$mode" "$dst" 2>/dev/null || true
  fi
}}
atm_write_file() {{
  target="$1"
  dir=$(dirname "$target")
  mkdir -p "$dir"
  tmp="${{target}}.atm-tmp.$$"
  rm -f "$tmp"
  if ! atm_b64_decode > "$tmp"; then
    rm -f "$tmp"
    exit 1
  fi
  if [ -f "$target" ]; then
    if ! atm_backup_file "$target"; then
      rm -f "$tmp"
      exit 1
    fi
    atm_copy_mode "$target" "$tmp"
  fi
  if ! mv -f "$tmp" "$target"; then
    rm -f "$tmp"
    exit 1
  fi
}}
atm_write_empty() {{
  target="$1"
  dir=$(dirname "$target")
  mkdir -p "$dir"
  tmp="${{target}}.atm-tmp.$$"
  rm -f "$tmp"
  if ! : > "$tmp"; then
    rm -f "$tmp"
    exit 1
  fi
  if [ -f "$target" ]; then
    if ! atm_backup_file "$target"; then
      rm -f "$tmp"
      exit 1
    fi
    atm_copy_mode "$target" "$tmp"
  fi
  if ! mv -f "$tmp" "$target"; then
    rm -f "$tmp"
    exit 1
  fi
}}
atm_delete_file() {{
  target="$1"
  prune_dir="$2"
  rm -f "$target"
  if [ "$prune_dir" = "1" ]; then
    rm -f "${{target}}.bak."* 2>/dev/null || true
    dir=$(dirname "$target")
    rmdir "$dir" 2>/dev/null || true
  fi
}}
"##
    ));

    for mutation in mutations {
        match mutation {
            RemoteMutation::Write {
                relative_path,
                content,
            } => {
                if content.is_empty() {
                    script.push_str(&format!("atm_write_empty \"$HOME/{relative_path}\"\n"));
                } else {
                    let encoded = base64_encode(content.as_bytes());
                    script.push_str(&format!(
                        "atm_write_file \"$HOME/{relative_path}\" <<'__ATM_B64_EOF__'\n{encoded}\n__ATM_B64_EOF__\n"
                    ));
                }
            }
            RemoteMutation::Delete {
                relative_path,
                prune_empty_parent,
            } => {
                let flag = if *prune_empty_parent { "1" } else { "0" };
                script.push_str(&format!(
                    "atm_delete_file \"$HOME/{relative_path}\" {flag}\n"
                ));
            }
        }
    }

    script
}

fn resolve_candidate_agents(opts: &InstallOptions) -> (Vec<HookAgent>, bool) {
    if opts.agents.is_empty() {
        return (HookAgent::all().to_vec(), opts.all);
    }

    let mut seen = HashSet::new();
    let mut ordered = Vec::with_capacity(opts.agents.len());
    for &agent in &opts.agents {
        if seen.insert(agent) {
            ordered.push(agent);
        }
    }
    (ordered, true)
}

fn is_agent_detected_locally(home: &Path, path_env: Option<&OsStr>, agent: HookAgent) -> bool {
    if home.join(agent.detection_config_dir()).exists()
        || home.join(agent.relative_target_path()).exists()
    {
        return true;
    }

    let Some(path_var) = path_env else {
        return false;
    };

    for dir in std::env::split_paths(path_var) {
        for bin in agent.binary_names() {
            let candidate = dir.join(bin);
            if is_executable_file(&candidate) {
                return true;
            }
        }
    }

    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn remove_standalone_backups(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let Some(file_name) = path.file_name().and_then(OsStr::to_str) else {
        return;
    };
    let prefix = format!("{file_name}.bak.");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|s| s.starts_with(&prefix)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn create_backup(path: &Path, unix_ts: i64) -> Result<PathBuf> {
    let file_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .with_context(|| format!("invalid file path for backup: {}", path.display()))?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));

    let mut candidate = parent.join(format!("{file_name}.bak.{unix_ts}"));
    if candidate.exists() {
        let mut suffix: u32 = 1;
        loop {
            let next = parent.join(format!("{file_name}.bak.{unix_ts}.{suffix}"));
            if !next.exists() {
                candidate = next;
                break;
            }
            suffix += 1;
        }
    }

    fs::copy(path, &candidate).with_context(|| {
        format!(
            "failed to create backup {} from {}",
            candidate.display(),
            path.display()
        )
    })?;
    Ok(candidate)
}

fn atomic_write_file(path: &Path, content: &str) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let existing_perms = fs::metadata(path).ok().map(|m| m.permissions());
    let file_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("hook-file");

    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.atm-tmp-{}-{seq}", std::process::id()));

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(content.as_bytes())
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to flush temp file {}", tmp_path.display()))?;
        if let Some(perms) = existing_perms {
            fs::set_permissions(&tmp_path, perms).with_context(|| {
                format!(
                    "failed to preserve permissions on temp file {}",
                    tmp_path.display()
                )
            })?;
        }
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "failed to atomically replace {} with {}",
                path.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_result
}

fn format_preview(path: &str, existing: Option<&str>, plan: &FilePlan) -> Option<String> {
    match plan {
        FilePlan::Unchanged { .. } => None,
        FilePlan::DeleteFile => {
            let mut out = format!("--- {path}\n+++ /dev/null\n");
            if let Some(old) = existing {
                for line in old.lines() {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
            }
            Some(out)
        }
        FilePlan::Write { content, .. } => {
            let old_lines: Vec<&str> = existing.map(|s| s.lines().collect()).unwrap_or_default();
            let new_lines: Vec<&str> = content.lines().collect();

            let mut out = if existing.is_some() {
                format!("--- {path}\n+++ {path}\n")
            } else {
                format!("--- /dev/null\n+++ {path}\n")
            };

            let prefix_len = old_lines
                .iter()
                .zip(new_lines.iter())
                .take_while(|(a, b)| a == b)
                .count();

            let old_tail = &old_lines[prefix_len..];
            let new_tail = &new_lines[prefix_len..];

            let suffix_len = old_tail
                .iter()
                .rev()
                .zip(new_tail.iter().rev())
                .take_while(|(a, b)| a == b)
                .count();

            let old_mid = &old_tail[..old_tail.len() - suffix_len];
            let new_mid = &new_tail[..new_tail.len() - suffix_len];

            let context_before = prefix_len.saturating_sub(2);
            for line in &old_lines[context_before..prefix_len] {
                out.push(' ');
                out.push_str(line);
                out.push('\n');
            }
            for line in old_mid {
                out.push('-');
                out.push_str(line);
                out.push('\n');
            }
            for line in new_mid {
                out.push('+');
                out.push_str(line);
                out.push('\n');
            }
            let suffix_start = new_lines.len() - suffix_len;
            let context_after = (suffix_start + 2).min(new_lines.len());
            for line in &new_lines[suffix_start..context_after] {
                out.push(' ');
                out.push_str(line);
                out.push('\n');
            }

            Some(out)
        }
    }
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);

    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        bail!("invalid base64 length {}", cleaned.len());
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (chunk_idx, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (chunk_idx + 1) * 4 == cleaned.len();
        let v0 = decode_b64_digit(chunk[0])?;
        let v1 = decode_b64_digit(chunk[1])?;

        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';

        if (pad2 || pad3) && !is_last {
            bail!("unexpected base64 padding before end of input");
        }
        if pad2 && !pad3 {
            bail!("invalid base64 padding sequence");
        }

        let v2 = if pad2 { 0 } else { decode_b64_digit(chunk[2])? };
        let v3 = if pad3 { 0 } else { decode_b64_digit(chunk[3])? };

        let triple = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
        out.push(((triple >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((triple & 0xff) as u8);
        }
    }

    Ok(out)
}

fn decode_b64_digit(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        other => bail!("invalid base64 byte 0x{other:02x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_arbitrary_bytes() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            b"{\"hooks\": {\"Stop\": [\"a;b;c\"]}}\n",
            &[0u8, 1, 2, 127, 128, 254, 255],
        ] {
            let enc = base64_encode(sample);
            let dec = base64_decode(&enc).expect("valid base64");
            assert_eq!(dec, sample);
        }
    }
}
