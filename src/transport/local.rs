use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::model::HostProbeResult;
#[cfg(not(windows))]
use crate::transport::probe_script::{
    build_probe_script, generate_sentinel, parse_probe_output, ProbeOptions,
};
use crate::transport::{validate_upload_path, HostTransport};

pub const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
pub const LOCAL_EXEC_TIMEOUT: Duration = Duration::from_secs(10);

static LOCAL_UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct LocalTransport {
    host_name: String,
    tmux_bin: Option<String>,
    tmux_socket: Option<String>,
}

impl Default for LocalTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalTransport {
    pub fn new() -> Self {
        Self {
            host_name: "local".to_string(),
            tmux_bin: None,
            tmux_socket: None,
        }
    }

    pub fn with_options(
        host_name: impl Into<String>,
        tmux_bin: Option<String>,
        tmux_socket: Option<String>,
    ) -> Self {
        Self {
            host_name: host_name.into(),
            tmux_bin,
            tmux_socket,
        }
    }
}

#[async_trait]
impl HostTransport for LocalTransport {
    fn host_name(&self) -> &str {
        &self.host_name
    }

    fn is_local(&self) -> bool {
        true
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
        #[cfg(windows)]
        {
            let _ = (capture_panes, deep_panes, deep_lines);
            return Ok(HostProbeResult {
                host: self.host_name.clone(),
                tmux_version: None,
                panes: Vec::new(),
                unmanaged_agents: Vec::new(),
                probed_at: chrono::Utc::now(),
            });
        }

        #[cfg(not(windows))]
        {
            let sentinel = generate_sentinel();
            let deep_capture_pane = deep_panes.first().map(String::as_str);
            let extra_deep_capture_panes = if deep_panes.len() > 1 {
                &deep_panes[1..]
            } else {
                &[]
            };
            let script = build_probe_script(
                &sentinel,
                &ProbeOptions {
                    tmux_bin: self.tmux_bin.as_deref(),
                    tmux_socket: self.tmux_socket.as_deref(),
                    known_pane_ids: capture_panes,
                    deep_capture_pane,
                    extra_deep_capture_panes,
                    deep_capture_lines: deep_lines,
                },
            );

            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg(&script)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let child = cmd
                .spawn()
                .context("failed to execute local tmux probe script")?;

            let output = tokio::time::timeout(LOCAL_PROBE_TIMEOUT, child.wait_with_output())
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "local tmux probe script timed out after {}s",
                        LOCAL_PROBE_TIMEOUT.as_secs()
                    )
                })?
                .context("failed to wait for local tmux probe script")?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "local probe script exited with status {}: {}",
                    output.status,
                    stderr.trim()
                );
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            parse_probe_output(&self.host_name, &sentinel, &stdout)
        }
    }

    async fn exec_tmux(&self, args: &[&str], stdin_data: Option<&[u8]>) -> Result<String> {
        let bin = self
            .tmux_bin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tmux");

        let mut cmd = Command::new(bin);
        if let Some(sock) = self
            .tmux_socket
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sock.starts_with('/') {
                cmd.arg("-S").arg(sock);
            } else {
                cmd.arg("-L").arg(sock);
            }
        }
        cmd.args(args)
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
            .with_context(|| format!("failed to spawn local tmux command '{bin}'"))?;

        let run_fut = async move {
            if let Some(bytes) = stdin_data {
                if let Some(mut stdin) = child.stdin.take() {
                    if let Err(err) = stdin.write_all(bytes).await {
                        if err.kind() != std::io::ErrorKind::BrokenPipe {
                            return Err(err).context("failed to write stdin to local tmux command");
                        }
                    }
                    let _ = stdin.shutdown().await;
                }
            }

            child
                .wait_with_output()
                .await
                .context("failed to wait for local tmux command")
        };

        let output = tokio::time::timeout(LOCAL_EXEC_TIMEOUT, run_fut)
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "local tmux command {:?} timed out after {}s",
                    args,
                    LOCAL_EXEC_TIMEOUT.as_secs()
                )
            })??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "tmux command {:?} failed with status {}: {}",
                args,
                output.status,
                stderr.trim()
            );
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    async fn exec_shell(&self, script: &str) -> Result<String> {
        let mut cmd = Command::new("sh");
        cmd.arg("-s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .context("failed to spawn local POSIX shell 'sh'")?;

        let script_bytes = script.as_bytes().to_vec();
        let run_fut = async move {
            if let Some(mut stdin) = child.stdin.take() {
                if let Err(err) = stdin.write_all(&script_bytes).await {
                    if err.kind() != std::io::ErrorKind::BrokenPipe {
                        return Err(err).context("failed to write script to local shell");
                    }
                }
                let _ = stdin.shutdown().await;
            }
            child
                .wait_with_output()
                .await
                .context("failed to wait for local shell script")
        };

        let output = tokio::time::timeout(LOCAL_EXEC_TIMEOUT, run_fut)
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "local shell script timed out after {}s",
                    LOCAL_EXEC_TIMEOUT.as_secs()
                )
            })??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                stdout.trim().to_string()
            };
            bail!("local shell script failed ({}): {}", output.status, detail);
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    async fn upload_file(&self, remote_path: &str, bytes: &[u8]) -> Result<()> {
        let (parent, _) = validate_upload_path(remote_path)?;
        let dest_path = PathBuf::from(remote_path);
        let parent_dir = PathBuf::from(parent);
        let payload = bytes.to_vec();

        tokio::task::spawn_blocking(move || {
            write_file_atomically(&parent_dir, &dest_path, &payload)
        })
        .await
        .context("local upload task panicked")??;
        Ok(())
    }
}

fn write_file_atomically(parent_dir: &Path, dest_path: &Path, bytes: &[u8]) -> Result<()> {
    ensure_secure_upload_dir(parent_dir)?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = LOCAL_UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent_dir.join(format!(".atm-upload-{pid}-{nanos}-{seq}.tmp"));

    let write_res = (|| -> Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write upload bytes to {}", tmp_path.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush upload file {}", tmp_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)).with_context(
                || format!("failed to set 0600 permissions on {}", tmp_path.display()),
            )?;
        }

        fs::rename(&tmp_path, dest_path).with_context(|| {
            format!(
                "failed to atomically move {} to {}",
                tmp_path.display(),
                dest_path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn ensure_secure_upload_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to create upload directory {}", dir.display())
                });
            }
        }

        let meta = fs::symlink_metadata(dir)
            .with_context(|| format!("failed to inspect upload directory {}", dir.display()))?;
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to use symlink as upload directory: {}",
                dir.display()
            );
        }
        if !meta.is_dir() {
            bail!("upload parent path is not a directory: {}", dir.display());
        }
        let expected_uid = crate::transport::ssh::current_uid();
        if meta.uid() != expected_uid {
            bail!(
                "upload directory {} is owned by uid {}, expected uid {}",
                dir.display(),
                meta.uid(),
                expected_uid
            );
        }
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!(
                    "failed to set 0700 permissions on upload directory {}",
                    dir.display()
                )
            })?;
        }
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create upload directory {}", dir.display()))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_upload_file_writes_atomically_with_secure_permissions_and_rejects_traversal() {
        let temp = tempfile::tempdir().expect("tempdir");
        let upload_dir = temp.path().join("atm-uploads");
        let dest = upload_dir.join("img-1.png");
        let transport = LocalTransport::new();

        transport
            .upload_file(dest.to_str().unwrap(), b"\x89PNG\r\n\x1a\npayload")
            .await
            .expect("upload succeeds");

        assert_eq!(
            fs::read(&dest).expect("read uploaded"),
            b"\x89PNG\r\n\x1a\npayload"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&upload_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = fs::metadata(&dest).expect("file meta").permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Rejects path traversal
        let bad = format!("{}/../escape.png", upload_dir.display());
        assert!(transport.upload_file(&bad, b"x").await.is_err());

        // Rejects symlink parent directory
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_dir = temp.path().join("link-uploads");
            symlink(&upload_dir, &link_dir).expect("symlink");
            let via_link = link_dir.join("img-2.png");
            assert!(transport
                .upload_file(via_link.to_str().unwrap(), b"x")
                .await
                .is_err());
        }
    }
}
