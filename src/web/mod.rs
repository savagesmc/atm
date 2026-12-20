pub mod api;
pub mod http;
pub mod security;

use std::net::{IpAddr, SocketAddr, TcpListener};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::sync::watch;

use crate::config::Config;
use crate::supervisor::{Supervisor, SupervisorHandle};
use crate::web::api::{handle_connection, WebAppState};
use crate::web::security::generate_session_token;

pub const DEFAULT_WEB_PORT: u16 = 7878;

#[derive(Debug, Clone)]
pub struct WebServerConfig {
    pub bind: IpAddr,
    pub port: u16,
    pub read_only: bool,
    pub token: Option<String>,
    pub open_browser: bool,
}

pub struct RunningWebServer {
    pub addr: SocketAddr,
    pub token: String,
    shutdown_tx: watch::Sender<bool>,
}

impl RunningWebServer {
    pub fn url_with_token(&self) -> String {
        let host = match self.addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
            IpAddr::V4(ip) => ip.to_string(),
        };
        format!("http://{host}:{}/?token={}", self.addr.port(), self.token)
    }

    pub fn base_url(&self) -> String {
        let host = match self.addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
            IpAddr::V4(ip) => ip.to_string(),
        };
        format!("http://{host}:{}/", self.addr.port())
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

pub async fn start_web_server(
    supervisor: Arc<SupervisorHandle>,
    config: Arc<Config>,
    web_cfg: WebServerConfig,
) -> Result<RunningWebServer> {
    let token = match web_cfg.token {
        Some(raw) => {
            let trimmed = raw.trim().to_string();
            if trimmed.len() < 12 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
                bail!("--token must be at least 12 non-whitespace characters");
            }
            trimmed
        }
        None => generate_session_token(),
    };

    let bind_addr = SocketAddr::new(web_cfg.bind, web_cfg.port);
    let listener = TcpListener::bind(bind_addr)
        .with_context(|| format!("failed to bind atm web server on {bind_addr}"))?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = Arc::new(WebAppState::new(
        supervisor,
        config,
        token.clone(),
        web_cfg.read_only,
        addr,
        shutdown_rx.clone(),
    ));

    let rt = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("atm-web-accept".to_string())
        .spawn(move || accept_loop(listener, state, shutdown_rx, rt))
        .context("failed to spawn atm web accept thread")?;

    Ok(RunningWebServer {
        addr,
        token,
        shutdown_tx,
    })
}

fn accept_loop(
    listener: TcpListener,
    state: Arc<WebAppState>,
    shutdown_rx: watch::Receiver<bool>,
    rt: tokio::runtime::Handle,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                let conn_state = Arc::clone(&state);
                let conn_rt = rt.clone();
                rt.spawn_blocking(move || {
                    handle_connection(stream, conn_state, conn_rt);
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                if *shutdown_rx.borrow() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

/// Runs `atm serve` or `atm web` until Ctrl+C / SIGTERM.
pub async fn run_web_command(
    config: Config,
    extra_hosts: Vec<String>,
    web_cfg: WebServerConfig,
) -> Result<()> {
    if !web_cfg.bind.is_loopback() {
        eprintln!(
            "warning: binding atm server to non-loopback address {}; bearer token authentication is enforced.",
            web_cfg.bind
        );
    }

    let supervisor = Arc::new(Supervisor::spawn(config.clone(), extra_hosts));
    let server =
        start_web_server(Arc::clone(&supervisor), Arc::new(config), web_cfg.clone()).await?;

    let mode_label = if web_cfg.read_only {
        "read-only"
    } else {
        "read-write"
    };
    println!(
        "atm web/API server listening on {} ({mode_label})",
        server.base_url()
    );
    println!("Open URL: {}", server.url_with_token());
    println!("Bearer token: {}", server.token);
    println!("Press Ctrl+C to stop.");

    if web_cfg.open_browser {
        let _ = open_system_browser(&server.url_with_token());
    }

    wait_for_shutdown_signal().await;
    server.shutdown();
    supervisor.shutdown();
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn open_system_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Ok(())
    }
}
