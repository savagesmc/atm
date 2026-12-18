pub mod local;
pub mod probe_script;
pub mod ssh;
pub mod ssh_detect;

use anyhow::Result;
use async_trait::async_trait;

use crate::model::HostProbeResult;

#[async_trait]
pub trait HostTransport: Send + Sync {
    fn host_name(&self) -> &str;
    fn is_local(&self) -> bool;
    async fn probe(
        &self,
        capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult>;
    async fn exec_tmux(&self, args: &[&str], stdin_data: Option<&[u8]>) -> Result<String>;
}
