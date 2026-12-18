use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::model::HostProbeResult;
use crate::transport::probe_script::{
    build_probe_script, generate_sentinel, parse_probe_output, ProbeOptions,
};
use crate::transport::HostTransport;

pub const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
pub const LOCAL_EXEC_TIMEOUT: Duration = Duration::from_secs(10);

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

    async fn probe(
        &self,
        capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        let sentinel = generate_sentinel();
        let (deep_capture_pane, deep_capture_lines) = match deep_capture {
            Some((pane_id, lines)) => (Some(pane_id), lines),
            None => (None, 0),
        };
        let script = build_probe_script(
            &sentinel,
            &ProbeOptions {
                tmux_bin: self.tmux_bin.as_deref(),
                tmux_socket: self.tmux_socket.as_deref(),
                known_pane_ids: capture_panes,
                deep_capture_pane,
                deep_capture_lines,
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
}
