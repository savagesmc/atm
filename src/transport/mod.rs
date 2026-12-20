pub mod local;
pub mod probe_script;
pub mod ssh;
pub mod ssh_detect;

use std::path::{Component, Path};

use anyhow::{bail, Result};
use async_trait::async_trait;

use crate::model::HostProbeResult;

#[async_trait]
pub trait HostTransport: Send + Sync {
    fn host_name(&self) -> &str;
    fn is_local(&self) -> bool;
    fn tmux_bin(&self) -> Option<&str> {
        None
    }
    fn tmux_socket(&self) -> Option<&str> {
        None
    }
    async fn probe(
        &self,
        capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult>;
    async fn probe_multi(
        &self,
        capture_panes: &[String],
        deep_panes: &[String],
        deep_lines: u32,
    ) -> Result<HostProbeResult> {
        let first = deep_panes.first().map(|id| (id.as_str(), deep_lines));
        self.probe(capture_panes, first).await
    }
    async fn exec_tmux(&self, args: &[&str], stdin_data: Option<&[u8]>) -> Result<String>;
    async fn exec_shell(&self, _script: &str) -> Result<String> {
        bail!(
            "shell execution is not supported by transport '{}'",
            self.host_name()
        )
    }
    async fn upload_file(&self, remote_path: &str, bytes: &[u8]) -> Result<()>;
}

/// Validates an upload destination path and extracts `(parent_dir, file_name)`.
///
/// Rejects relative paths, parent traversal (`..`), control characters, and root-level files.
pub(crate) fn validate_upload_path(remote_path: &str) -> Result<(String, String)> {
    if remote_path.is_empty() || remote_path.chars().any(char::is_control) {
        bail!("upload path must be non-empty and free of control characters");
    }
    let path = Path::new(remote_path);
    if !remote_path.starts_with('/') && !path.is_absolute() {
        bail!("upload path must be absolute: '{remote_path}'");
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            bail!("upload path must not contain '..': '{remote_path}'");
        }
    }

    let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
        bail!("upload path must include a valid file name: '{remote_path}'");
    };
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        bail!("upload path has an invalid file name: '{remote_path}'");
    }

    let Some(parent_path) = path.parent() else {
        bail!("upload path must have a parent directory: '{remote_path}'");
    };
    let Some(parent) = parent_path.to_str() else {
        bail!("upload path must have a valid UTF-8 parent directory: '{remote_path}'");
    };
    if parent.is_empty() || parent == "/" || parent_path.parent().is_none() {
        bail!("upload path must be inside a subdirectory, not root: '{remote_path}'");
    }

    Ok((parent.to_string(), file_name.to_string()))
}
