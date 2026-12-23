use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use atm::cli::{Cli, Command};
use atm::config::Config;
use atm::model::{HostProbeResult, RawPane};
use atm::supervisor::{InitialHost, Supervisor};
use atm::transport::HostTransport;
use atm::web::{start_web_server, WebServerConfig};
use chrono::Utc;
use clap::Parser;

struct WebMockTransport {
    name: String,
    pane_command: String,
}

#[async_trait]
impl HostTransport for WebMockTransport {
    fn host_name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        self.name == "local"
    }

    async fn probe(
        &self,
        _capture_panes: &[String],
        _deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        Ok(HostProbeResult {
            host: self.name.clone(),
            tmux_version: None,
            panes: vec![RawPane {
                pane_id: "%1".to_string(),
                session_name: "work".to_string(),
                window_index: 0,
                window_name: "agent".to_string(),
                pane_index: 0,
                pane_pid: 4242,
                pane_current_command: self.pane_command.clone(),
                pane_title: "Claude Session".to_string(),
                pane_current_path: "/tmp".to_string(),
                hook_state: Some("done".to_string()),
                hook_agent: Some("claude".to_string()),
                hook_detail: Some("finished tests".to_string()),
                captured_ansi: Some("\x1b[32mAll tests passed\x1b[0m\n".to_string()),
                ..RawPane::default()
            }],
            unmanaged_agents: vec![],
            probed_at: Utc::now(),
        })
    }

    async fn exec_tmux(&self, args: &[&str], _stdin_data: Option<&[u8]>) -> Result<String> {
        // Pre-flight verification uses display-message -p -t %1 ...
        if args.first().copied() == Some("display-message") {
            return Ok(format!("{}\tClaude\t4242\t\tclaude", self.pane_command));
        }
        Ok(String::new())
    }

    async fn upload_file(&self, _remote_path: &str, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
}

fn send_raw_http(addr: std::net::SocketAddr, request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect test web server");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set read timeout");
    stream
        .write_all(request.as_bytes())
        .expect("write HTTP request");
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let raw = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

#[test]
fn cli_parses_serve_and_web_subcommands() {
    let cli_serve = Cli::try_parse_from([
        "atm",
        "serve",
        "--bind",
        "127.0.0.1",
        "--port",
        "8080",
        "--read-only",
        "--token",
        "test-secret-token",
        "--host",
        "devbox",
    ])
    .expect("parse atm serve");
    match cli_serve.command {
        Some(Command::Serve {
            bind,
            port,
            read_only,
            token,
            hosts,
        }) => {
            assert_eq!(bind, IpAddr::V4(Ipv4Addr::LOCALHOST));
            assert_eq!(port, 8080);
            assert!(read_only);
            assert_eq!(token.as_deref(), Some("test-secret-token"));
            assert_eq!(hosts, vec!["devbox"]);
        }
        other => panic!("expected Serve, got {other:?}"),
    }

    let cli_web =
        Cli::try_parse_from(["atm", "web", "--port", "9090", "--no-open"]).expect("parse atm web");
    match cli_web.command {
        Some(Command::Web {
            bind,
            port,
            read_only,
            no_open,
            ..
        }) => {
            assert_eq!(bind, IpAddr::V4(Ipv4Addr::LOCALHOST));
            assert_eq!(port, 9090);
            assert!(!read_only);
            assert!(no_open);
        }
        other => panic!("expected Web, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_server_enforces_security_serves_spa_and_api_and_sse() {
    let config = Arc::new(Config {
        auto_detect_ssh: false,
        ..Config::default()
    });
    let transport = Arc::new(WebMockTransport {
        name: "local".to_string(),
        pane_command: "claude".to_string(),
    });
    let mut supervisor = Supervisor::spawn_with_transports(
        (*config).clone(),
        vec![InitialHost {
            transport,
            ssh_target: None,
            auto_detected: false,
            poll_interval: Duration::from_secs(60),
        }],
    );

    // Wait for initial pane snapshot.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !supervisor.snapshot().panes.is_empty() {
                break;
            }
            let _ = supervisor.snapshot_rx.changed().await;
        }
    })
    .await
    .expect("initial pane snapshot");

    let supervisor = Arc::new(supervisor);
    let server = start_web_server(
        Arc::clone(&supervisor),
        Arc::clone(&config),
        WebServerConfig {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            read_only: false,
            token: Some("unit-test-secret-token-123456".to_string()),
            open_browser: false,
        },
    )
    .await
    .expect("start web server");

    let addr = server.addr;
    let host_hdr = format!("127.0.0.1:{}", addr.port());
    let token = server.token.clone();

    // 1. Embedded SPA assets served cleanly with light workspace default and workspace landmarks.
    let (status, head, body) = send_raw_http(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(status, 200);
    assert!(head.to_ascii_lowercase().contains("text/html"));
    assert!(body.contains(r#"data-theme="workspace-light""#));
    assert!(body.contains("attention-list"));
    assert!(body.contains("target-list"));
    assert!(body.contains("session-list"));
    assert!(body.contains("colors-btn"));

    let (css_status, _, css_body) = send_raw_http(
        addr,
        &format!("GET /app.css HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(css_status, 200);
    assert!(css_body.contains(r#"[data-theme="workspace-light"]"#));
    assert!(css_body.contains("--bg"));
    assert!(css_body.contains("--term-surface"));
    assert!(css_body.contains(".term-bg"));

    let (js_status, _, js_body) = send_raw_http(
        addr,
        &format!("GET /app.js HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(js_status, 200);
    assert!(js_body.contains("EventSource"));
    assert!(js_body.contains("detectDominantCanvasBg"));

    // 2. Unauthenticated API call rejected (401).
    let (unauth_status, _, _) = send_raw_http(
        addr,
        &format!("GET /api/v1/snapshot HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(unauth_status, 401);

    // 3. DNS-rebinding Host header rejected (403).
    let (rebind_status, _, _) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/snapshot HTTP/1.1\r\nHost: evil.example:{}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n",
            addr.port()
        ),
    );
    assert_eq!(rebind_status, 403);

    // 4. Cross-origin CSRF rejected (403).
    let (csrf_status, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/refresh HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(csrf_status, 403);

    // 5. Token exchange via query param sets HttpOnly SameSite=Strict cookie & redirects.
    let (redir_status, redir_head, _) = send_raw_http(
        addr,
        &format!("GET /?token={token} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(redir_status, 302);
    assert!(redir_head.contains("HttpOnly"));
    assert!(redir_head.contains("SameSite=Strict"));
    assert!(redir_head.contains("atm_session="));

    // 6. Authenticated snapshot, config, pane detail, explain, refresh, ack work via cookie.
    let (snap_status, _, snap_body) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/snapshot HTTP/1.1\r\nHost: {host_hdr}\r\nCookie: atm_session={token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(snap_status, 200);
    let snap_json: serde_json::Value = serde_json::from_str(&snap_body).expect("snapshot json");
    assert_eq!(snap_json["panes"].as_array().unwrap().len(), 1);
    assert_eq!(snap_json["panes"][0]["key"]["pane_id"], "%1");

    let (cfg_status, _, cfg_body) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/config HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(cfg_status, 200);
    let cfg_json: serde_json::Value = serde_json::from_str(&cfg_body).expect("config json");
    let themes = cfg_json["themes"].as_array().unwrap();
    assert_eq!(cfg_json["default_theme"], "workspace-light");
    assert_eq!(cfg_json["preview_colors"], "adapt");
    assert_eq!(themes.len(), 8);
    assert_eq!(themes[0], "workspace-light");
    for dark_theme in [
        "terminal",
        "midnight",
        "tokyo-night",
        "catppuccin-mocha",
        "gruvbox-dark",
        "nord",
        "rose-pine",
    ] {
        assert!(
            themes.iter().any(|t| t == dark_theme),
            "missing preserved theme {dark_theme}"
        );
    }
    assert_eq!(cfg_json["read_only"], false);

    let (pane_status, _, pane_body) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/panes/local/%251 HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(pane_status, 200);
    assert!(pane_body.contains("All tests passed"));

    let (explain_status, _, explain_body) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/panes/local/%251/explain HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(explain_status, 200);
    assert!(explain_body.contains("claude"));

    let (ack_status, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/panes/local/%251/ack HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(ack_status, 200);

    // 6b. POST /api/v1/auth exchanges valid token for cookie and rejects wrong token.
    let auth_body = format!(r#"{{"token":"{token}"}}"#);
    let (auth_ok_st, auth_ok_head, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/auth HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{auth_body}",
            auth_body.len()
        ),
    );
    assert_eq!(auth_ok_st, 200);
    assert!(auth_ok_head.contains("HttpOnly"));

    let bad_auth = r#"{"token":"wrong-token"}"#;
    let (auth_bad_st, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/auth HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_auth}",
            bad_auth.len()
        ),
    );
    assert_eq!(auth_bad_st, 401);

    // 6c. Mutating endpoints (prompt, keys, rename) succeed for verified agent pane.
    let prompt_body = r#"{"text":"run unit tests"}"#;
    let (prompt_st, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/panes/local/%251/prompt HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{prompt_body}",
            prompt_body.len()
        ),
    );
    assert_eq!(prompt_st, 200);

    let key_body = r#"{"key":"enter"}"#;
    let (key_st, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/panes/local/%251/keys HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{key_body}",
            key_body.len()
        ),
    );
    assert_eq!(key_st, 200);

    let rename_body = r#"{"name":"api-refactor"}"#;
    let (rename_st, _, _) = send_raw_http(
        addr,
        &format!(
            "PATCH /api/v1/panes/local/%251/name HTTP/1.1\r\nHost: {host_hdr}\r\nOrigin: http://{host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{rename_body}",
            rename_body.len()
        ),
    );
    assert_eq!(rename_st, 200);

    // 7. SSE stream delivers initial snapshot event.
    let mut sse_stream = TcpStream::connect(addr).expect("connect SSE");
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("SSE timeout");
    sse_stream
        .write_all(
            format!(
                "GET /api/v1/events HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("write SSE request");
    let mut sse_text = String::new();
    let mut sse_chunk = [0u8; 4096];
    for _ in 0..4 {
        let n = sse_stream.read(&mut sse_chunk).expect("read SSE chunk");
        if n == 0 {
            break;
        }
        sse_text.push_str(&String::from_utf8_lossy(&sse_chunk[..n]));
        if sse_text.contains("event: snapshot") {
            break;
        }
    }
    assert!(
        sse_text.contains("200 OK"),
        "unexpected SSE status: {sse_text}"
    );
    assert!(sse_text.to_ascii_lowercase().contains("text/event-stream"));
    assert!(
        sse_text.contains("event: snapshot"),
        "SSE missing snapshot: {sse_text}"
    );
    drop(sse_stream);

    server.shutdown();
    supervisor.shutdown();
    tokio::time::sleep(Duration::from_millis(30)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_server_read_only_mode_blocks_all_mutations() {
    let config = Arc::new(Config {
        auto_detect_ssh: false,
        ..Config::default()
    });
    let transport = Arc::new(WebMockTransport {
        name: "local".to_string(),
        pane_command: "claude".to_string(),
    });
    let supervisor = Arc::new(Supervisor::spawn_with_transports(
        (*config).clone(),
        vec![InitialHost {
            transport,
            ssh_target: None,
            auto_detected: false,
            poll_interval: Duration::from_secs(60),
        }],
    ));

    let server = start_web_server(
        Arc::clone(&supervisor),
        Arc::clone(&config),
        WebServerConfig {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            read_only: true,
            token: Some("readonly-token-123456".to_string()),
            open_browser: false,
        },
    )
    .await
    .expect("start read-only web server");

    let addr = server.addr;
    let host_hdr = format!("127.0.0.1:{}", addr.port());
    let token = &server.token;

    // Reads succeed
    let (get_status, _, _) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/snapshot HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(get_status, 200);

    // Mutations blocked with 403
    for (method, path, body) in [
        ("POST", "/api/v1/refresh", ""),
        ("POST", "/api/v1/panes/local/%251/ack", ""),
        (
            "POST",
            "/api/v1/panes/local/%251/prompt",
            r#"{"text":"hi"}"#,
        ),
        (
            "POST",
            "/api/v1/panes/local/%251/keys",
            r#"{"key":"enter"}"#,
        ),
        ("PATCH", "/api/v1/panes/local/%251/name", r#"{"name":"x"}"#),
        ("POST", "/api/v1/launch", r#"{}"#),
    ] {
        let (st, _, _) = send_raw_http(
            addr,
            &format!(
                "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 403, "{method} {path} should be 403 in --read-only mode");
    }

    server.shutdown();
    supervisor.shutdown();
    tokio::time::sleep(Duration::from_millis(30)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_server_blocks_bare_shell_mutations_with_409_and_accepts_multipart_images() {
    let config = Arc::new(Config {
        auto_detect_ssh: false,
        ..Config::default()
    });
    let shell_transport = Arc::new(WebMockTransport {
        name: "shellbox".to_string(),
        pane_command: "bash".to_string(),
    });
    let agent_transport = Arc::new(WebMockTransport {
        name: "local".to_string(),
        pane_command: "claude".to_string(),
    });
    let supervisor = Arc::new(Supervisor::spawn_with_transports(
        (*config).clone(),
        vec![
            InitialHost {
                transport: agent_transport,
                ssh_target: None,
                auto_detected: false,
                poll_interval: Duration::from_secs(60),
            },
            InitialHost {
                transport: shell_transport,
                ssh_target: Some("shellbox".to_string()),
                auto_detected: false,
                poll_interval: Duration::from_secs(60),
            },
        ],
    ));

    let server = start_web_server(
        Arc::clone(&supervisor),
        Arc::clone(&config),
        WebServerConfig {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            read_only: false,
            token: Some("multipart-shell-test-token".to_string()),
            open_browser: false,
        },
    )
    .await
    .expect("start server");

    let addr = server.addr;
    let host_hdr = format!("127.0.0.1:{}", addr.port());
    let token = &server.token;

    // Bare shell pane rejected with 409 Conflict by pre-flight verification.
    let body = r#"{"text":"rm -rf /"}"#;
    let (shell_st, _, _) = send_raw_http(
        addr,
        &format!(
            "POST /api/v1/panes/shellbox/%251/prompt HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(shell_st, 409);

    // Multipart image upload succeeds on verified agent pane.
    let boundary = "----AtmTestBoundary77";
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-data";
    let mut mp_body = Vec::new();
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nCheck screenshot\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(png_bytes);
    mp_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let mut stream = TcpStream::connect(addr).expect("connect multipart");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let head = format!(
        "POST /api/v1/panes/local/%251/images HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        mp_body.len()
    );
    stream.write_all(head.as_bytes()).expect("write head");
    stream.write_all(&mp_body).expect("write multipart");
    let mut resp_buf = Vec::new();
    let _ = stream.read_to_end(&mut resp_buf);
    let resp_str = String::from_utf8_lossy(&resp_buf);
    assert!(
        resp_str.starts_with("HTTP/1.1 200 OK"),
        "unexpected multipart resp: {resp_str}"
    );

    server.shutdown();
    supervisor.shutdown();
    tokio::time::sleep(Duration::from_millis(30)).await;
}

struct MultiPaneDeepWatchTransport {
    name: String,
    deep_batches: std::sync::Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl HostTransport for MultiPaneDeepWatchTransport {
    fn host_name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        true
    }

    async fn probe(
        &self,
        _capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        let batch = deep_capture
            .map(|(id, _)| vec![id.to_string()])
            .unwrap_or_default();
        self.deep_batches.lock().unwrap().push(batch);
        Ok(self.make_result())
    }

    async fn probe_multi(
        &self,
        _capture_panes: &[String],
        deep_panes: &[String],
        _deep_lines: u32,
    ) -> Result<HostProbeResult> {
        self.deep_batches.lock().unwrap().push(deep_panes.to_vec());
        Ok(self.make_result())
    }

    async fn exec_tmux(&self, _args: &[&str], _stdin_data: Option<&[u8]>) -> Result<String> {
        Ok(String::new())
    }

    async fn upload_file(&self, _remote_path: &str, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
}

impl MultiPaneDeepWatchTransport {
    fn make_result(&self) -> HostProbeResult {
        HostProbeResult {
            host: self.name.clone(),
            tmux_version: None,
            panes: vec![
                RawPane {
                    pane_id: "%1".to_string(),
                    session_name: "work".to_string(),
                    pane_current_command: "opencode".to_string(),
                    pane_alternate_on: true,
                    hook_state: Some("working".to_string()),
                    hook_agent: Some("opencode".to_string()),
                    ..RawPane::default()
                },
                RawPane {
                    pane_id: "%5".to_string(),
                    session_name: "work".to_string(),
                    pane_current_command: "opencode".to_string(),
                    pane_alternate_on: true,
                    hook_state: Some("waiting".to_string()),
                    hook_agent: Some("opencode".to_string()),
                    ..RawPane::default()
                },
            ],
            unmanaged_agents: vec![],
            probed_at: Utc::now(),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_watch_update_with_client_id_replaces_stale_sse_watched_pane() {
    let config = Arc::new(Config {
        auto_detect_ssh: false,
        ..Config::default()
    });
    let transport = Arc::new(MultiPaneDeepWatchTransport {
        name: "local".to_string(),
        deep_batches: std::sync::Mutex::new(Vec::new()),
    });
    let mut supervisor = Supervisor::spawn_with_transports(
        (*config).clone(),
        vec![InitialHost {
            transport: Arc::clone(&transport) as Arc<dyn HostTransport>,
            ssh_target: None,
            auto_detected: false,
            poll_interval: Duration::from_secs(60),
        }],
    );

    // Wait for initial probe so both panes exist in snapshot.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if supervisor.snapshot().panes.len() == 2 {
                break;
            }
            let _ = supervisor.snapshot_rx.changed().await;
        }
    })
    .await
    .expect("initial snapshot");

    let supervisor = Arc::new(supervisor);
    let server = start_web_server(
        Arc::clone(&supervisor),
        Arc::clone(&config),
        WebServerConfig {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            read_only: false,
            token: Some("watch-client-id-test-token".to_string()),
            open_browser: false,
        },
    )
    .await
    .expect("start server");

    let addr = server.addr;
    let host_hdr = format!("127.0.0.1:{}", addr.port());
    let token = &server.token;

    // Open SSE stream watching local:%1 with client_id=tab-1.
    let mut sse = TcpStream::connect(addr).expect("connect sse");
    sse.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("sse timeout");
    sse.write_all(
        format!(
            "GET /api/v1/events?client_id=tab-1&watch=local:%251 HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
        .as_bytes(),
    )
    .expect("write sse req");
    let mut buf = [0u8; 4096];
    let n = sse.read(&mut buf).expect("read initial sse");
    assert!(String::from_utf8_lossy(&buf[..n]).contains("event: snapshot"));

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if transport
                .deep_batches
                .lock()
                .unwrap()
                .iter()
                .any(|b| b == &vec!["%1".to_string()])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("SSE watch should trigger deep capture for %1");

    // Switch tab-1 to local:%5 without closing the SSE stream.
    let (st, _, _) = send_raw_http(
        addr,
        &format!(
            "GET /api/v1/panes/local/%255?client_id=tab-1&watch=local:%255 HTTP/1.1\r\nHost: {host_hdr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(st, 200);

    // Host worker must wake and probe ONLY ["%5"] (not stale ["%1", "%5"]).
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if transport
                .deep_batches
                .lock()
                .unwrap()
                .iter()
                .any(|b| b == &vec!["%5".to_string()])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("switching pane with same client_id must replace stale watched pane with %5 only");

    drop(sse);
    server.shutdown();
    supervisor.shutdown();
    tokio::time::sleep(Duration::from_millis(30)).await;
}
