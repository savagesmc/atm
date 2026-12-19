use std::process::Command;
use std::time::Duration;

use chrono::Utc;
use tempfile::TempDir;

use atm::config::Config;
use atm::detector::detect_pane;
use atm::model::{AgentKind, DetectionSource};
use atm::transport::local::LocalTransport;
use atm::transport::HostTransport;

struct IsolatedTmuxServer {
    _temp_dir: TempDir,
    socket_path: String,
}

impl IsolatedTmuxServer {
    fn start() -> Option<Self> {
        let check = Command::new("tmux").arg("-V").output().ok()?;
        if !check.status.success() {
            return None;
        }

        let temp_dir = TempDir::new().ok()?;
        let socket_path = temp_dir
            .path()
            .join("atm.sock")
            .to_string_lossy()
            .into_owned();

        let status = Command::new("tmux")
            .args([
                "-S",
                &socket_path,
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                "atm_it",
                "-n",
                "agent",
                "sh -c 'printf \"\\033[32mATM_INTEGRATION_READY\\033[0m\\n\"; sleep 10'",
            ])
            .status()
            .ok()?;

        if !status.success() {
            return None;
        }

        let server = Self {
            _temp_dir: temp_dir,
            socket_path,
        };

        // Verify a separate client can connect to the Unix socket (restricted sandboxes
        // may allow `new-session -d` via socketpair while blocking `connect()` with EPERM).
        let ping = Command::new("tmux")
            .args(["-S", &server.socket_path, "display-message", "-p", "#{pid}"])
            .output()
            .ok()?;
        if !ping.status.success() {
            return None;
        }

        Some(server)
    }

    fn run(&self, args: &[&str]) -> String {
        let output = Command::new("tmux")
            .arg("-S")
            .arg(&self.socket_path)
            .args(args)
            .output()
            .expect("tmux command failed");
        assert!(
            output.status.success(),
            "tmux {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for IsolatedTmuxServer {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-S", &self.socket_path, "kill-server"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[tokio::test]
async fn probes_isolated_local_tmux_server_and_parses_hooks_and_ansi() {
    let Some(server) = IsolatedTmuxServer::start() else {
        eprintln!("tmux not available in environment; skipping live tmux integration test");
        return;
    };

    // Allow shell inside pane a brief moment to emit ANSI output.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let pane_id = server
        .run(&["list-panes", "-a", "-F", "#{pane_id}"])
        .trim()
        .to_string();
    assert!(pane_id.starts_with('%'), "expected pane id, got {pane_id}");

    let now_ts = Utc::now().timestamp();
    server.run(&["set-option", "-p", "-t", &pane_id, "@atm_agent", "claude"]);
    server.run(&["set-option", "-p", "-t", &pane_id, "@atm_state", "working"]);
    server.run(&[
        "set-option",
        "-p",
        "-t",
        &pane_id,
        "@atm_ts",
        &now_ts.to_string(),
    ]);
    server.run(&[
        "set-option",
        "-p",
        "-t",
        &pane_id,
        "@atm_detail",
        "running tests",
    ]);

    let transport =
        LocalTransport::with_options("local-test", None, Some(server.socket_path.clone()));
    let probe = transport
        .probe(std::slice::from_ref(&pane_id), None)
        .await
        .expect("probe should succeed");

    assert_eq!(probe.host, "local-test");
    assert!(probe.tmux_version.is_some());
    assert_eq!(probe.panes.len(), 1);

    let pane = &probe.panes[0];
    assert_eq!(pane.session_name, "atm_it");
    assert_eq!(pane.pane_id, pane_id);
    assert_eq!(pane.hook_agent.as_deref(), Some("claude"));
    assert_eq!(pane.hook_state.as_deref(), Some("working"));
    assert_eq!(pane.hook_ts, Some(now_ts));
    assert_eq!(pane.hook_detail.as_deref(), Some("running tests"));

    let captured = pane
        .captured_ansi
        .as_deref()
        .expect("ANSI capture should be populated");
    assert!(
        captured.contains("ATM_INTEGRATION_READY"),
        "expected captured pane output to contain marker, got: {captured:?}"
    );
    assert!(
        captured.contains("\x1b["),
        "expected ANSI escape sequences to be preserved in capture"
    );

    let det = detect_pane(pane, &Config::default(), Utc::now()).expect("agent detected");
    assert_eq!(det.agent, AgentKind::Claude);
    assert_eq!(det.source, DetectionSource::HookOption);
    assert!(det.state.is_working());
    assert_eq!(det.state.detail(), Some("running tests"));

    // Verify exec_tmux works against the isolated server.
    let version_out = transport
        .exec_tmux(&["-V"], None)
        .await
        .expect("exec_tmux -V should succeed");
    assert!(version_out.trim().starts_with("tmux"));
}
