use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use async_trait::async_trait;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::model::HostProbeResult;
use crate::transport::probe_script::{
    build_probe_script_with_cache, generate_sentinel, parse_probe_output_with_cache,
    remote_path_export_line, shell_quote, ProbeCaptureCache, ProbeOptions,
    REMOTE_PATH_FALLBACK_DIRS,
};
use crate::transport::{validate_upload_path, HostTransport};

pub const SSH_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
pub const SSH_EXEC_TIMEOUT: Duration = Duration::from_secs(15);
pub const SSH_UPLOAD_TIMEOUT: Duration = Duration::from_secs(30);

static SSH_UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum SshError {
    #[error("SSH target must not be empty")]
    EmptyTarget,

    #[error("SSH command to '{target}' timed out after {timeout_secs}s")]
    Timeout { target: String, timeout_secs: u64 },

    #[error("SSH connection/auth failed for '{target}': {detail}")]
    ConnectionFailed { target: String, detail: String },

    #[error("remote command on '{target}' failed ({status}): {detail}")]
    RemoteCommandFailed {
        target: String,
        status: String,
        detail: String,
    },
}

#[derive(Debug, Clone)]
pub struct SshTransport {
    name: String,
    ssh_target: String,
    tmux_bin: Option<String>,
    tmux_socket: Option<String>,
    control_dir: PathBuf,
    capture_cache: Arc<Mutex<ProbeCaptureCache>>,
}

impl SshTransport {
    pub fn new(
        name: impl Into<String>,
        ssh_target: impl Into<String>,
        tmux_bin: Option<String>,
        tmux_socket: Option<String>,
    ) -> Self {
        Self::with_control_dir(
            name,
            ssh_target,
            tmux_bin,
            tmux_socket,
            Self::default_control_dir(),
        )
    }

    pub fn with_control_dir(
        name: impl Into<String>,
        ssh_target: impl Into<String>,
        tmux_bin: Option<String>,
        tmux_socket: Option<String>,
        control_dir: PathBuf,
    ) -> Self {
        Self {
            name: name.into(),
            ssh_target: ssh_target.into(),
            tmux_bin,
            tmux_socket,
            control_dir,
            capture_cache: Arc::new(Mutex::new(ProbeCaptureCache::default())),
        }
    }

    pub fn default_control_dir() -> PathBuf {
        #[cfg(unix)]
        {
            PathBuf::from(format!("/tmp/atm-ssh-{}", current_uid()))
        }
        #[cfg(not(unix))]
        {
            std::env::temp_dir().join("atm-ssh")
        }
    }

    pub fn ssh_target(&self) -> &str {
        &self.ssh_target
    }

    pub fn control_dir(&self) -> &Path {
        &self.control_dir
    }

    pub fn build_ssh_args(&self) -> Vec<String> {
        let mut args = vec![
            "-T".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
        ];

        // Windows OpenSSH does not support Unix-domain ControlMaster multiplexing.
        #[cfg(unix)]
        {
            let control_path = format!("{}/%C", self.control_dir.display());
            args.extend([
                "-o".to_string(),
                "ControlMaster=auto".to_string(),
                "-o".to_string(),
                "ControlPersist=10m".to_string(),
                "-o".to_string(),
                format!("ControlPath={control_path}"),
            ]);
        }

        args.extend([
            "-o".to_string(),
            "ConnectTimeout=5".to_string(),
            "-o".to_string(),
            "ServerAliveInterval=15".to_string(),
            "-o".to_string(),
            "ServerAliveCountMax=3".to_string(),
            "--".to_string(),
            self.ssh_target.clone(),
        ]);
        args
    }

    pub fn build_tmux_remote_command(&self, args: &[&str]) -> String {
        let bin = self
            .tmux_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tmux");

        let mut parts = Vec::with_capacity(args.len() + 3);
        parts.push(shell_quote(bin));

        if let Some(sock) = self
            .tmux_socket
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sock.starts_with('/') {
                parts.push("-S".to_string());
            } else {
                parts.push("-L".to_string());
            }
            parts.push(shell_quote(sock));
        }

        for arg in args {
            parts.push(shell_quote(arg));
        }

        parts.join(" ")
    }

    /// Wraps [`Self::build_tmux_remote_command`] in a POSIX `sh -c` invocation
    /// that appends standard fallback bin directories (Homebrew, MacPorts, Nix,
    /// `~/.local/bin`) to `PATH` before `exec`ing `tmux`, preserving stdin and
    /// protecting against non-POSIX remote login shells.
    pub fn build_tmux_remote_shell_command(&self, args: &[&str]) -> String {
        let inner = format!(
            "PATH=\"${{PATH:-}}:{REMOTE_PATH_FALLBACK_DIRS}:${{HOME:-}}/.local/bin\" exec {}",
            self.build_tmux_remote_command(args)
        );
        format!("sh -c {}", shell_quote(&inner))
    }

    pub async fn exec_remote_shell(&self, script: &str) -> Result<String> {
        let wrapped = format!("{}{script}", remote_path_export_line());
        self.run_ssh_command(&["sh", "-s"], Some(wrapped.as_bytes()), SSH_EXEC_TIMEOUT)
            .await
    }

    async fn run_ssh_command(
        &self,
        remote_args: &[&str],
        stdin_data: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<String> {
        if self.ssh_target.trim().is_empty() {
            return Err(SshError::EmptyTarget.into());
        }

        ensure_control_dir(&self.control_dir)?;

        let ssh_args = self.build_ssh_args();
        let mut cmd = Command::new("ssh");
        cmd.args(&ssh_args)
            .args(remote_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if stdin_data.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn ssh for '{}'", self.ssh_target))?;

        let target = self.ssh_target.clone();
        let run_fut = async move {
            if let Some(bytes) = stdin_data {
                if let Some(mut stdin) = child.stdin.take() {
                    if let Err(err) = stdin.write_all(bytes).await {
                        if err.kind() != std::io::ErrorKind::BrokenPipe {
                            return Err(err).with_context(|| {
                                format!("failed to write stdin to ssh '{target}'")
                            });
                        }
                    }
                    let _ = stdin.shutdown().await;
                }
            }

            child
                .wait_with_output()
                .await
                .with_context(|| format!("failed to wait for ssh process for '{target}'"))
        };

        let output =
            tokio::time::timeout(timeout, run_fut)
                .await
                .map_err(|_| SshError::Timeout {
                    target: self.ssh_target.clone(),
                    timeout_secs: timeout.as_secs(),
                })??;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if output.status.success() {
            return Ok(stdout);
        }

        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };

        if is_ssh_connection_error(output.status.code(), &detail) {
            return Err(SshError::ConnectionFailed {
                target: self.ssh_target.clone(),
                detail,
            }
            .into());
        }

        Err(SshError::RemoteCommandFailed {
            target: self.ssh_target.clone(),
            status: output.status.to_string(),
            detail,
        }
        .into())
    }
}

#[async_trait]
impl HostTransport for SshTransport {
    fn host_name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        false
    }

    fn tmux_bin(&self) -> Option<&str> {
        self.tmux_bin.as_deref()
    }

    fn tmux_socket(&self) -> Option<&str> {
        self.tmux_socket.as_deref()
    }

    async fn probe(
        &self,
        capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        match deep_capture {
            Some((pane_id, lines)) => {
                self.probe_multi(capture_panes, &[pane_id.to_string()], lines)
                    .await
            }
            None => self.probe_multi(capture_panes, &[], 0).await,
        }
    }

    async fn probe_multi(
        &self,
        capture_panes: &[String],
        deep_panes: &[String],
        deep_lines: u32,
    ) -> Result<HostProbeResult> {
        let sentinel = generate_sentinel();
        let deep_capture_pane = deep_panes.first().map(String::as_str);
        let extra_deep_capture_panes = if deep_panes.len() > 1 {
            &deep_panes[1..]
        } else {
            &[]
        };
        let script = {
            let cache_guard = self.capture_cache.lock().ok();
            build_probe_script_with_cache(
                &sentinel,
                &ProbeOptions {
                    tmux_bin: self.tmux_bin.as_deref(),
                    tmux_socket: self.tmux_socket.as_deref(),
                    known_pane_ids: capture_panes,
                    deep_capture_pane,
                    extra_deep_capture_panes,
                    deep_capture_lines: deep_lines,
                },
                cache_guard.as_deref(),
            )
        };

        let stdout = match self
            .run_ssh_command(&["sh", "-s"], Some(script.as_bytes()), SSH_PROBE_TIMEOUT)
            .await
        {
            Ok(out) => out,
            Err(err) => {
                if let Ok(mut cache) = self.capture_cache.lock() {
                    cache.clear();
                }
                return Err(err);
            }
        };

        let mut cache_guard = self.capture_cache.lock().ok();
        parse_probe_output_with_cache(&self.name, &sentinel, &stdout, cache_guard.as_deref_mut())
    }

    async fn exec_tmux(&self, args: &[&str], stdin_data: Option<&[u8]>) -> Result<String> {
        let remote_cmd = self.build_tmux_remote_shell_command(args);
        self.run_ssh_command(&[&remote_cmd], stdin_data, SSH_EXEC_TIMEOUT)
            .await
    }

    async fn exec_shell(&self, script: &str) -> Result<String> {
        self.exec_remote_shell(script).await
    }

    async fn upload_file(&self, remote_path: &str, bytes: &[u8]) -> Result<()> {
        let (parent, _) = validate_upload_path(remote_path)?;
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = SSH_UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = format!("{parent}/.atm-upload-{pid}-{nanos}-{seq}.tmp");

        let remote_cmd = format!(
            "umask 077 && mkdir -p {parent_q} && tmp={tmp_q} && {{ cat > \"$tmp\" && mv -f \"$tmp\" {dest_q} || {{ rm -f \"$tmp\"; exit 1; }}; }}",
            parent_q = shell_quote(&parent),
            tmp_q = shell_quote(&tmp_path),
            dest_q = shell_quote(remote_path),
        );

        self.run_ssh_command(&[&remote_cmd], Some(bytes), SSH_UPLOAD_TIMEOUT)
            .await?;
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn current_uid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid` is an async-signal-safe POSIX syscall with no preconditions.
    unsafe { geteuid() }
}

fn ensure_control_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to create SSH control directory {}", dir.display())
                });
            }
        }

        let meta = fs::symlink_metadata(dir).with_context(|| {
            format!("failed to inspect SSH control directory {}", dir.display())
        })?;
        if meta.file_type().is_symlink() {
            anyhow::bail!(
                "refusing to use symlink as SSH control directory: {}",
                dir.display()
            );
        }
        if !meta.is_dir() {
            anyhow::bail!("SSH control path is not a directory: {}", dir.display());
        }
        let expected_uid = current_uid();
        if meta.uid() != expected_uid {
            anyhow::bail!(
                "SSH control directory {} is owned by uid {}, expected uid {}",
                dir.display(),
                meta.uid(),
                expected_uid
            );
        }
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!(
                    "failed to set 0700 permissions on SSH control directory {}",
                    dir.display()
                )
            })?;
        }
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create SSH control directory {}", dir.display()))?;
    }

    Ok(())
}

fn is_ssh_connection_error(exit_code: Option<i32>, stderr: &str) -> bool {
    if exit_code == Some(255) {
        return true;
    }

    let lower = stderr.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "permission denied",
        "host key verification failed",
        "could not resolve hostname",
        "connection timed out",
        "operation timed out",
        "connection refused",
        "no route to host",
        "network is unreachable",
        "connection closed by",
        "connection reset by",
        "too many authentication failures",
        "no such identity",
    ];

    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_ssh_args_enforces_non_interactive_isolated_control_master() {
        let transport = SshTransport::with_control_dir(
            "devbox",
            "alice@devbox.internal",
            None,
            None,
            PathBuf::from("/tmp/atm-ssh-501"),
        );

        let args = transport.build_ssh_args();

        assert_eq!(args[0], "-T");
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-o" && w[1] == "BatchMode=yes"));
        #[cfg(unix)]
        {
            assert!(args
                .windows(2)
                .any(|w| w[0] == "-o" && w[1] == "ControlMaster=auto"));
            assert!(args
                .windows(2)
                .any(|w| w[0] == "-o" && w[1] == "ControlPersist=10m"));
            assert!(args
                .windows(2)
                .any(|w| w[0] == "-o" && w[1] == "ControlPath=/tmp/atm-ssh-501/%C"));
        }
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-o" && w[1] == "ConnectTimeout=5"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-o" && w[1] == "ServerAliveInterval=15"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-o" && w[1] == "ServerAliveCountMax=3"));

        let len = args.len();
        assert_eq!(args[len - 2], "--");
        assert_eq!(args[len - 1], "alice@devbox.internal");

        // Expanded ControlPath (with 40-char %C) must stay under macOS 104-byte sun_path limit.
        let expanded_len = "/tmp/atm-ssh-501/".len() + 40;
        assert!(expanded_len < 104);
    }

    #[cfg(unix)]
    #[test]
    fn default_control_dir_is_short_and_under_tmp() {
        let dir = SshTransport::default_control_dir();
        let text = dir.to_string_lossy();
        assert!(text.starts_with("/tmp/atm-ssh-"));
        assert!(text.len() + 1 + 40 < 104);
    }

    #[test]
    fn build_tmux_remote_command_safely_quotes_special_characters() {
        let transport = SshTransport::with_control_dir(
            "devbox",
            "devbox",
            Some("/opt/homebrew/bin/tmux".to_string()),
            Some("work sock".to_string()),
            PathBuf::from("/tmp/atm-ssh-501"),
        );

        let cmd = transport.build_tmux_remote_command(&[
            "send-keys",
            "-t",
            "%1",
            "-l",
            "hello 'world' $(rm -rf /) `id` && echo $HOME",
        ]);

        assert_eq!(
            cmd,
            "'/opt/homebrew/bin/tmux' -L 'work sock' 'send-keys' '-t' '%1' '-l' 'hello '\\''world'\\'' $(rm -rf /) `id` && echo $HOME'"
        );
    }

    #[test]
    fn build_tmux_remote_command_uses_dash_s_for_socket_path() {
        let transport = SshTransport::with_control_dir(
            "devbox",
            "devbox",
            None,
            Some("/tmp/custom-tmux.sock".to_string()),
            PathBuf::from("/tmp/atm-ssh-501"),
        );

        let cmd = transport.build_tmux_remote_command(&["load-buffer", "-b", "atm", "-"]);
        assert_eq!(
            cmd,
            "'tmux' -S '/tmp/custom-tmux.sock' 'load-buffer' '-b' 'atm' '-'"
        );
    }

    #[test]
    fn classifies_ssh_connection_and_auth_errors() {
        assert!(is_ssh_connection_error(Some(255), ""));
        assert!(is_ssh_connection_error(
            Some(1),
            "Permission denied (publickey)."
        ));
        assert!(is_ssh_connection_error(
            Some(1),
            "ssh: Could not resolve hostname nope: nodename nor servname provided"
        ));
        assert!(!is_ssh_connection_error(Some(1), "can't find pane: %99"));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_control_dir_creates_0700_directory_and_rejects_symlinks_and_files() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("atm-ssh-test");
        ensure_control_dir(&dir).expect("create control dir");

        let mode = fs::metadata(&dir).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        let link = temp.path().join("atm-ssh-symlink");
        symlink(&dir, &link).expect("create symlink");
        let symlink_err = ensure_control_dir(&link).expect_err("must reject symlink");
        assert!(symlink_err.to_string().contains("symlink"));

        let file = temp.path().join("atm-ssh-file");
        fs::write(&file, b"not a dir").expect("write file");
        let file_err = ensure_control_dir(&file).expect_err("must reject regular file");
        assert!(file_err.to_string().contains("not a directory"));
    }

    #[cfg(unix)]
    #[test]
    fn build_tmux_remote_shell_command_adds_fallback_path_and_preserves_stdin_and_quoting() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command as StdCommand, Stdio as StdStdio};

        let temp = tempfile::tempdir().expect("tempdir");
        let local_bin = temp.path().join(".local/bin");
        fs::create_dir_all(&local_bin).expect("mkdir .local/bin");
        let fake_tmux = local_bin.join("atm-fake-tmux-bin");
        fs::write(
            &fake_tmux,
            "#!/bin/sh\nprintf 'PATH=%s\\n' \"$PATH\"\nfor a in \"$@\"; do printf 'ARG=%s\\n' \"$a\"; done\nprintf 'STDIN='\ncat\n",
        )
        .expect("write fake tmux");
        fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod tmux");

        let transport = SshTransport::with_control_dir(
            "remote-mac",
            "remote-mac",
            Some("atm-fake-tmux-bin".to_string()),
            None,
            temp.path().join("ctrl"),
        );

        let cmd = transport.build_tmux_remote_shell_command(&[
            "load-buffer",
            "-b",
            "atm",
            "hello 'world' $(echo INJECTED) `id` $HOME",
            "-",
        ]);
        assert!(cmd.contains("/opt/homebrew/bin"));
        assert!(cmd.contains("/usr/local/bin"));

        // Simulate macOS non-interactive sshd with minimal PATH=/usr/bin:/bin.
        let mut child = StdCommand::new("sh")
            .arg("-c")
            .arg(&cmd)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", temp.path())
            .stdin(StdStdio::piped())
            .stdout(StdStdio::piped())
            .stderr(StdStdio::piped())
            .spawn()
            .expect("spawn sh");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(b"raw prompt body")
            .expect("write stdin");
        let out = child.wait_with_output().expect("wait sh");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).expect("utf8");
        assert!(stdout.contains("PATH=/usr/bin:/bin:/opt/homebrew/bin:"));
        assert!(stdout.contains("ARG=load-buffer\n"));
        assert!(stdout.contains("ARG=hello 'world' $(echo INJECTED) `id` $HOME\n"));
        assert!(!stdout.contains("INJECTED\n"));
        assert!(stdout.ends_with("STDIN=raw prompt body"));
    }
}
