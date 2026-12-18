use std::collections::HashSet;
use std::path::Path;

use tokio::process::Command;
use tracing::debug;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedSshHost {
    pub target: String,
    pub display_name: String,
}

const OPTION_WITH_ARG: &str = "BbcDEeFIiJLlmoOpPQRSWw";
const SKIP_REMOTE_COMMANDS: &[&str] = &[
    "git-upload-pack",
    "git-receive-pack",
    "git-upload-archive",
    "scp",
    "sftp",
    "sftp-server",
    "rsync",
];

pub fn parse_active_ssh_targets(
    ps_output: &str,
    ignore_hosts: &[String],
    own_control_dir: &Path,
) -> Vec<DetectedSshHost> {
    let own_dir = own_control_dir.to_string_lossy();
    let own_dir_str = own_dir.as_ref();

    let ignored_lower: Vec<String> = ignore_hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();

    let mut seen_targets: HashSet<String> = HashSet::new();
    let mut used_display_names: HashSet<String> = HashSet::new();
    let mut detected: Vec<DetectedSshHost> = Vec::new();

    for line in ps_output.lines() {
        let Some(args) = extract_ps_args(line) else {
            continue;
        };

        let Some(target) = parse_ssh_invocation(args, own_dir_str) else {
            continue;
        };

        let host_part = extract_host_part(&target);
        if is_ignored_host(&target, host_part, &ignored_lower) {
            continue;
        }

        let target_key = target.to_ascii_lowercase();
        if !seen_targets.insert(target_key) {
            continue;
        }

        let display_candidate = host_part.to_string();
        let display_key = display_candidate.to_ascii_lowercase();
        let display_name = if used_display_names.insert(display_key) {
            display_candidate
        } else {
            used_display_names.insert(target.to_ascii_lowercase());
            target.clone()
        };

        detected.push(DetectedSshHost {
            target,
            display_name,
        });
    }

    detected
}

pub async fn detect_active_ssh_hosts(
    ignore_hosts: &[String],
    own_control_dir: &Path,
) -> Vec<DetectedSshHost> {
    #[cfg(unix)]
    let output_res = {
        let uid = crate::transport::ssh::current_uid().to_string();
        Command::new("ps")
            .args(["-u", &uid, "-o", "pid=,ppid=,args="])
            .kill_on_drop(true)
            .output()
            .await
    };

    #[cfg(not(unix))]
    let output_res = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,args="])
        .kill_on_drop(true)
        .output()
        .await;

    let output = match output_res {
        Ok(out) if out.status.success() => out,
        Ok(out) => {
            debug!(
                status = %out.status,
                "ps exited with non-zero status during SSH auto-detection"
            );
            return Vec::new();
        }
        Err(err) => {
            debug!(error = %err, "failed to invoke ps during SSH auto-detection");
            return Vec::new();
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_active_ssh_targets(&stdout, ignore_hosts, own_control_dir)
}

fn extract_ps_args(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let pid_end = trimmed.find(char::is_whitespace)?;
    trimmed[..pid_end].parse::<u32>().ok()?;

    let rest = trimmed[pid_end..].trim_start();
    let ppid_end = rest.find(char::is_whitespace)?;
    rest[..ppid_end].parse::<u32>().ok()?;

    let args = rest[ppid_end..].trim();
    if args.is_empty() {
        return None;
    }

    Some(args)
}

fn parse_ssh_invocation(args: &str, own_control_dir: &str) -> Option<String> {
    if args.contains("[mux]") || args.contains("atm-ssh-") {
        return None;
    }
    if !own_control_dir.is_empty() && args.contains(own_control_dir) {
        return None;
    }

    let tokens = split_args(args);
    let argv0 = tokens.first()?;
    let basename = argv0.rsplit('/').next().unwrap_or(argv0);
    if basename != "ssh" {
        return None;
    }

    let mut login_user: Option<String> = None;
    let mut idx = 1;
    let mut destination: Option<String> = None;
    let mut remote_cmd_start: Option<usize> = None;

    while idx < tokens.len() {
        let token = &tokens[idx];

        if token == "--" {
            idx += 1;
            if idx < tokens.len() {
                destination = Some(tokens[idx].clone());
                remote_cmd_start = Some(idx + 1);
            }
            break;
        }

        if !token.starts_with('-') || token == "-" {
            destination = Some(token.clone());
            remote_cmd_start = Some(idx + 1);
            break;
        }

        let flag_chars: Vec<char> = token[1..].chars().collect();
        let mut char_idx = 0;

        while char_idx < flag_chars.len() {
            let flag = flag_chars[char_idx];

            if matches!(flag, 'N' | 'G' | 'V' | 's') {
                return None;
            }

            if OPTION_WITH_ARG.contains(flag) {
                let inline_arg: String = flag_chars[char_idx + 1..].iter().collect();
                let arg_value = if !inline_arg.is_empty() {
                    inline_arg
                } else {
                    idx += 1;
                    tokens.get(idx)?.clone()
                };

                if matches!(flag, 'O' | 'W' | 'Q') {
                    return None;
                }

                if flag == 'l' && !arg_value.trim().is_empty() {
                    login_user = Some(arg_value.trim().to_string());
                }

                if flag == 'o' && should_skip_ssh_option(&arg_value, own_control_dir) {
                    return None;
                }

                break;
            }

            char_idx += 1;
        }

        idx += 1;
    }

    let raw_dest = destination?;
    let dest = normalize_destination(&raw_dest)?;

    if let Some(start) = remote_cmd_start {
        let remote_tokens = &tokens[start..];
        if !remote_tokens.is_empty() && is_non_interactive_remote_command(remote_tokens) {
            return None;
        }
    }

    if dest.contains('@') {
        return Some(dest);
    }

    if let Some(user) = login_user {
        return Some(format!("{user}@{dest}"));
    }

    Some(dest)
}

fn should_skip_ssh_option(opt_val: &str, own_control_dir: &str) -> bool {
    if opt_val.contains("atm-ssh-") {
        return true;
    }
    if !own_control_dir.is_empty() && opt_val.contains(own_control_dir) {
        return true;
    }

    let normalized = opt_val.trim().to_ascii_lowercase();
    if let Some((key, val)) = normalized
        .split_once('=')
        .or_else(|| normalized.split_once(char::is_whitespace))
    {
        if key.trim() == "controlmaster" && val.trim() == "yes" {
            return true;
        }
    }

    false
}

fn normalize_destination(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("ssh://") {
        let authority = rest.split('/').next().unwrap_or("");
        let without_port = match authority.rsplit_once(':') {
            Some((before_colon, port))
                if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) =>
            {
                before_colon
            }
            _ => authority,
        };
        if without_port.is_empty() {
            return None;
        }
        return Some(without_port.to_string());
    }

    Some(trimmed.to_string())
}

fn is_non_interactive_remote_command(remote_tokens: &[String]) -> bool {
    let Some(first) = remote_tokens.first() else {
        return false;
    };

    let first_word = first
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c| c == '\'' || c == '"');
    let basename = first_word
        .rsplit('/')
        .next()
        .unwrap_or(first_word)
        .to_ascii_lowercase();

    if SKIP_REMOTE_COMMANDS.contains(&basename.as_str()) {
        return true;
    }

    remote_tokens.iter().any(|tok| {
        let lower = tok.to_ascii_lowercase();
        lower.contains("git-upload-pack")
            || lower.contains("git-receive-pack")
            || lower.contains("git-upload-archive")
            || lower.contains("sftp-server")
    })
}

fn extract_host_part(target: &str) -> &str {
    target
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(target)
}

fn is_ignored_host(target: &str, host_part: &str, ignored_lower: &[String]) -> bool {
    let target_lower = target.to_ascii_lowercase();
    let host_lower = host_part.to_ascii_lowercase();
    ignored_lower
        .iter()
        .any(|ignored| ignored == &target_lower || ignored == &host_lower)
}

fn split_args(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_ascii_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            other => {
                current.push(other);
            }
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}
