use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::watch;

use crate::actions::{
    base64_decode, rename_agent_pane, send_prompt_with_attachments, send_quick_key,
    verify_pane_is_agent, ActionError, ImageAttachment, QuickKey, MAX_COMPOSER_ATTACHMENTS,
    MAX_IMAGE_ATTACHMENT_BYTES,
};
use crate::config::Config;
use crate::git_diff::{conflicts_for_pane, fetch_git_diff, DiffScope};
use crate::github::{fetch_github_issues, pr_status_for_pane};
use crate::launch::{
    compute_sibling_worktree_path, execute_launch, inspect_dir_for_launch_for_agent,
    inspect_host_for_launch, list_subdirs_for_launch, validate_branch_name, GitLaunchAction,
    LaunchRequest, SessionStartMode, TmuxPlacement,
};
use crate::model::{AgentKind, PaneKey};
use crate::supervisor::SupervisorHandle;
use crate::ui::theme::ThemeName;
use crate::web::http::{parse_multipart, percent_decode, HttpRequest, HttpResponse};
use crate::web::security::{
    constant_time_eq, extract_request_token, validate_host_header, validate_origin_header,
    SESSION_COOKIE_NAME,
};

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_CSS: &str = include_str!("assets/app.css");
const APP_JS: &str = include_str!("assets/app.js");
pub const WEB_DEFAULT_THEME: &str = "workspace-light";

const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

pub struct WebAppState {
    pub supervisor: Arc<SupervisorHandle>,
    pub config: Arc<Config>,
    pub token: String,
    pub read_only: bool,
    pub bound_addr: SocketAddr,
    pub shutdown_rx: watch::Receiver<bool>,
    watched_registry: WatchedPanesRegistry,
}

impl WebAppState {
    pub fn new(
        supervisor: Arc<SupervisorHandle>,
        config: Arc<Config>,
        token: String,
        read_only: bool,
        bound_addr: SocketAddr,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Self {
        Self {
            supervisor,
            config,
            token,
            read_only,
            bound_addr,
            shutdown_rx,
            watched_registry: WatchedPanesRegistry::default(),
        }
    }

    fn set_client_watched(&self, client_id: String, panes: HashSet<PaneKey>) {
        let union = self.watched_registry.set(client_id, panes);
        self.supervisor.set_watched_panes(union);
    }

    fn remove_client_watched(&self, client_id: &str) {
        let union = self.watched_registry.remove(client_id);
        self.supervisor.set_watched_panes(union);
    }

    fn note_inspected_panes(&self, client_id: Option<&str>, panes: HashSet<PaneKey>) {
        let slot = normalize_client_id(client_id).unwrap_or_else(|| "default".to_string());
        let union = self.watched_registry.set(slot, panes);
        self.supervisor.set_watched_panes(union);
    }
}

#[derive(Default)]
struct WatchedPanesRegistry {
    next_id: AtomicU64,
    by_client: Mutex<HashMap<String, HashSet<PaneKey>>>,
}

impl WatchedPanesRegistry {
    fn alloc_client_id(&self) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        format!("sse-{id}")
    }

    fn set(&self, client_id: String, panes: HashSet<PaneKey>) -> HashSet<PaneKey> {
        let mut guard = self.by_client.lock().unwrap_or_else(|e| e.into_inner());
        if panes.is_empty() {
            guard.remove(&client_id);
        } else {
            guard.insert(client_id, panes);
        }
        Self::union(&guard)
    }

    fn remove(&self, client_id: &str) -> HashSet<PaneKey> {
        let mut guard = self.by_client.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(client_id);
        Self::union(&guard)
    }

    fn union(map: &HashMap<String, HashSet<PaneKey>>) -> HashSet<PaneKey> {
        let mut out = HashSet::new();
        for set in map.values() {
            out.extend(set.iter().cloned());
        }
        out
    }
}

fn normalize_client_id(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Handles a single HTTP/1.1 connection (standard request/response or long-lived SSE stream).
pub fn handle_connection(
    mut stream: TcpStream,
    state: Arc<WebAppState>,
    rt: tokio::runtime::Handle,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let req = match crate::web::http::read_http_request(&mut stream) {
        Ok(r) => r,
        Err(_) => return,
    };

    // 1. DNS-rebinding defense: strictly validate Host header on every request.
    if !validate_host_header(req.header("host"), state.bound_addr) {
        let resp = HttpResponse::error(403, "Forbidden", "invalid Host header");
        let _ = resp.write_to(&mut stream);
        return;
    }

    // 2. Cross-origin CSRF defense: validate Origin header whenever present.
    if !validate_origin_header(req.header("origin"), req.header("host")) {
        let resp = HttpResponse::error(403, "Forbidden", "cross-origin request blocked");
        let _ = resp.write_to(&mut stream);
        return;
    }

    // 3. Static SPA routes & query-param token exchange.
    if req.method == "GET" {
        match req.path.as_str() {
            "/" => {
                if let Some(tok) = req.query_param("token") {
                    if constant_time_eq(tok, &state.token) {
                        let cookie = format!(
                            "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/",
                            state.token
                        );
                        let resp = HttpResponse::redirect("/").with_header("Set-Cookie", cookie);
                        let _ = resp.write_to(&mut stream);
                        return;
                    }
                    let resp = HttpResponse::error(401, "Unauthorized", "invalid token");
                    let _ = resp.write_to(&mut stream);
                    return;
                }
                let resp = HttpResponse::static_asset("text/html; charset=utf-8", INDEX_HTML);
                let _ = resp.write_to(&mut stream);
                return;
            }
            "/app.css" => {
                let resp = HttpResponse::static_asset("text/css; charset=utf-8", APP_CSS);
                let _ = resp.write_to(&mut stream);
                return;
            }
            "/app.js" => {
                let resp =
                    HttpResponse::static_asset("application/javascript; charset=utf-8", APP_JS);
                let _ = resp.write_to(&mut stream);
                return;
            }
            _ => {}
        }
    }

    // 4. Token-to-cookie login endpoint (unauthenticated entry point).
    if req.method == "POST" && req.path == "/api/v1/auth" {
        let resp = handle_auth(&req, &state);
        let _ = resp.write_to(&mut stream);
        return;
    }

    // 5. All `/api/v1/...` routes require valid Bearer token or session cookie.
    if !req.path.starts_with("/api/v1/") {
        let resp = HttpResponse::error(404, "Not Found", "route not found");
        let _ = resp.write_to(&mut stream);
        return;
    }

    let provided = extract_request_token(req.header("authorization"), req.header("cookie"));
    let authed = provided.is_some_and(|tok| constant_time_eq(tok, &state.token));
    if !authed {
        let resp = HttpResponse::error(401, "Unauthorized", "authentication required");
        let _ = resp.write_to(&mut stream);
        return;
    }

    // 6. Enforce `--read-only` on all non-GET/HEAD API routes.
    if state.read_only && req.method != "GET" && req.method != "HEAD" {
        let resp = HttpResponse::error(
            403,
            "Forbidden",
            "server is running in --read-only mode; mutations are disabled",
        );
        let _ = resp.write_to(&mut stream);
        return;
    }

    // 7. Live SSE event stream.
    if req.method == "GET" && req.path == "/api/v1/events" {
        handle_sse_stream(stream, &req, state, rt);
        return;
    }

    // 8. Standard JSON API routes.
    let resp = rt.block_on(route_api(&req, &state));
    let _ = resp.write_to(&mut stream);
}

#[derive(Deserialize)]
struct AuthRequest {
    token: String,
}

fn handle_auth(req: &HttpRequest, state: &WebAppState) -> HttpResponse {
    let Ok(payload) = serde_json::from_slice::<AuthRequest>(&req.body) else {
        return HttpResponse::error(400, "Bad Request", "invalid JSON payload");
    };
    if !constant_time_eq(payload.token.trim(), &state.token) {
        return HttpResponse::error(401, "Unauthorized", "invalid session token");
    }
    let cookie = format!(
        "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/",
        state.token
    );
    HttpResponse::ok_json(&serde_json::json!({
        "authenticated": true,
        "read_only": state.read_only,
    }))
    .with_header("Set-Cookie", cookie)
}

fn handle_sse_stream(
    mut stream: TcpStream,
    req: &HttpRequest,
    state: Arc<WebAppState>,
    rt: tokio::runtime::Handle,
) {
    let client_id = normalize_client_id(req.query_param("client_id"))
        .unwrap_or_else(|| state.watched_registry.alloc_client_id());
    let watched = parse_watch_param(req.query_param("watch"));
    if !watched.is_empty() {
        state.set_client_watched(client_id.clone(), watched);
    }

    let mut snapshot_rx = state.supervisor.snapshot_rx.clone();
    let mut events_rx = state.supervisor.subscribe_events();
    let mut shutdown_rx = state.shutdown_rx.clone();

    // Immediately push headers and initial snapshot together in one write so the client
    // hydrates without an extra packet round-trip.
    let initial = snapshot_rx.borrow_and_update().clone();
    let initial_json = serde_json::to_string(&initial).unwrap_or_else(|_| "{}".to_string());
    let first_chunk = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache\r\n\
         Connection: keep-alive\r\n\
         X-Accel-Buffering: no\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\r\n\
         event: snapshot\ndata: {initial_json}\n\n"
    );
    if stream.write_all(first_chunk.as_bytes()).is_err() || stream.flush().is_err() {
        state.remove_client_watched(&client_id);
        return;
    }

    if *shutdown_rx.borrow() {
        state.remove_client_watched(&client_id);
        return;
    }

    rt.block_on(async {
        let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        keepalive.tick().await;

        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                changed = snapshot_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let snap = snapshot_rx.borrow_and_update().clone();
                    if write_sse_event(&mut stream, "snapshot", &snap).is_err() {
                        break;
                    }
                }
                ev = events_rx.recv() => {
                    match ev {
                        Ok(sup_ev) => {
                            if write_sse_event(&mut stream, "event", &sup_ev).is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    if stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    state.remove_client_watched(&client_id);
}

fn write_sse_event<T: serde::Serialize>(
    stream: &mut TcpStream,
    event_name: &str,
    payload: &T,
) -> std::io::Result<()> {
    let json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let frame = format!("event: {event_name}\ndata: {json}\n\n");
    stream.write_all(frame.as_bytes())?;
    stream.flush()
}

fn parse_watch_param(raw: Option<&str>) -> HashSet<PaneKey> {
    let mut set = HashSet::new();
    let Some(val) = raw else {
        return set;
    };
    for item in val.split(',') {
        let trimmed = item.trim();
        if let Some((host, pane_id)) = trimmed.split_once(':') {
            let h = host.trim();
            let p = pane_id.trim();
            if !h.is_empty() && !p.is_empty() {
                set.insert(PaneKey::new(h, p));
            }
        }
    }
    set
}

async fn route_api(req: &HttpRequest, state: &WebAppState) -> HttpResponse {
    let segments: Vec<String> = req
        .path
        .trim_start_matches('/')
        .split('/')
        .map(percent_decode)
        .collect();
    let refs: Vec<&str> = segments.iter().map(String::as_str).collect();

    match (req.method.as_str(), refs.as_slice()) {
        ("GET", ["api", "v1", "snapshot"]) => HttpResponse::ok_json(&state.supervisor.snapshot()),
        ("GET", ["api", "v1", "config"]) => handle_get_config(state),
        ("POST", ["api", "v1", "refresh"]) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&serde_json::json!({ "ok": true }))
        }
        ("GET", ["api", "v1", "panes", host, pane_id]) => {
            handle_get_pane(req, state, host, pane_id)
        }
        ("GET", ["api", "v1", "panes", host, pane_id, "explain"]) => {
            handle_explain_pane(state, host, pane_id)
        }
        ("GET", ["api", "v1", "panes", host, pane_id, "diff"]) => {
            handle_pane_diff(req, state, host, pane_id).await
        }
        ("POST", ["api", "v1", "panes", host, pane_id, "ack"]) => {
            let key = PaneKey::new(*host, *pane_id);
            state.supervisor.acknowledge(&key);
            HttpResponse::ok_json(&serde_json::json!({ "ok": true }))
        }
        ("POST", ["api", "v1", "panes", host, pane_id, "prompt"]) => {
            handle_post_prompt(req, state, host, pane_id).await
        }
        ("POST", ["api", "v1", "panes", host, pane_id, "images"]) => {
            handle_post_images(req, state, host, pane_id).await
        }
        ("POST", ["api", "v1", "panes", host, pane_id, "keys"]) => {
            handle_post_keys(req, state, host, pane_id).await
        }
        ("PATCH", ["api", "v1", "panes", host, pane_id, "name"]) => {
            handle_patch_name(req, state, host, pane_id).await
        }
        ("GET", ["api", "v1", "launch", "hosts", host]) => {
            handle_launch_inspect_host(state, host).await
        }
        ("GET", ["api", "v1", "launch", "hosts", host, "dirs"]) => {
            handle_launch_list_dirs(req, state, host).await
        }
        ("GET", ["api", "v1", "launch", "hosts", host, "git"]) => {
            handle_launch_inspect_git(req, state, host).await
        }
        ("POST", ["api", "v1", "launch"]) => handle_launch_execute(req, state).await,
        _ => HttpResponse::error(404, "Not Found", "API endpoint not found"),
    }
}

fn handle_get_config(state: &WebAppState) -> HttpResponse {
    let snap = state.supervisor.snapshot();
    let mut themes: Vec<&str> = Vec::with_capacity(ThemeName::all().len() + 1);
    themes.push(WEB_DEFAULT_THEME);
    themes.extend(ThemeName::all().iter().map(|t| t.as_str()));
    HttpResponse::ok_json(&serde_json::json!({
        "version": env!("ATM_VERSION"),
        "read_only": state.read_only,
        "default_theme": WEB_DEFAULT_THEME,
        "tui_theme": state.config.theme.as_str(),
        "preview_colors": state.config.preview_colors.as_str(),
        "themes": themes,
        "hosts": snap.hosts,
    }))
}

fn handle_get_pane(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let key = PaneKey::new(host, pane_id);
    let mut watched = parse_watch_param(req.query_param("watch"));
    watched.insert(key.clone());
    state.note_inspected_panes(req.query_param("client_id"), watched);
    let snap = state.supervisor.snapshot();
    let Some(pane) = snap.panes.iter().find(|p| p.key == key) else {
        return HttpResponse::error(404, "Not Found", "pane not found");
    };
    let pr_status = pr_status_for_pane(&snap.pr_statuses, &key);
    let conflicts = conflicts_for_pane(&snap.worktree_conflicts, &key);
    HttpResponse::ok_json(&serde_json::json!({
        "pane": pane,
        "pr_status": pr_status,
        "worktree_conflicts": conflicts,
    }))
}

fn handle_explain_pane(state: &WebAppState, host: &str, pane_id: &str) -> HttpResponse {
    let key = PaneKey::new(host, pane_id);
    let snap = state.supervisor.snapshot();
    let Some(pane) = snap.panes.iter().find(|p| p.key == key) else {
        return HttpResponse::error(404, "Not Found", "pane not found");
    };
    HttpResponse::ok_json(&serde_json::json!({
        "key": pane.key,
        "agent": pane.agent,
        "state": pane.state,
        "source": pane.source,
        "reason": pane.reason,
        "tokens": pane.tokens,
        "session_name": pane.raw.session_name,
        "window_index": pane.raw.window_index,
        "pane_index": pane.raw.pane_index,
        "pane_current_command": pane.raw.pane_current_command,
        "pane_current_path": pane.raw.pane_current_path,
        "child_commands": pane.raw.child_commands,
        "agent_metadata": pane.raw.agent_metadata,
    }))
}

async fn handle_pane_diff(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let key = PaneKey::new(host, pane_id);
    let snap = state.supervisor.snapshot();
    let Some(pane) = snap.panes.iter().find(|p| p.key == key) else {
        return HttpResponse::error(404, "Not Found", "pane not found");
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };
    let scope = match req.query_param("scope") {
        Some("branch") => DiffScope::BranchVsBase,
        _ => DiffScope::WorkingTree,
    };
    match fetch_git_diff(transport.as_ref(), &pane.raw.pane_current_path, scope).await {
        Ok(report) => HttpResponse::ok_json(&report),
        Err(err) => HttpResponse::error(500, "Internal Server Error", &err.to_string()),
    }
}

#[derive(Deserialize)]
struct PromptPayload {
    #[serde(default)]
    text: String,
    #[serde(default)]
    images: Vec<InlineImagePayload>,
}

#[derive(Deserialize)]
struct InlineImagePayload {
    filename: String,
    #[serde(default)]
    extension: Option<String>,
    data_base64: String,
}

async fn handle_post_prompt(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let Ok(payload) = serde_json::from_slice::<PromptPayload>(&req.body) else {
        return HttpResponse::error(400, "Bad Request", "invalid JSON prompt payload");
    };
    if payload.images.len() > MAX_COMPOSER_ATTACHMENTS {
        return HttpResponse::error(400, "Bad Request", "too many image attachments");
    }
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };

    let mut attachments = Vec::with_capacity(payload.images.len());
    for img in payload.images {
        let bytes = match base64_decode(&img.data_base64) {
            Ok(b) => b,
            Err(err) => return HttpResponse::error(400, "Bad Request", &err.to_string()),
        };
        if bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
            return HttpResponse::error(400, "Bad Request", "image attachment exceeds size limit");
        }
        let ext = img
            .extension
            .as_deref()
            .or_else(|| img.filename.rsplit_once('.').map(|(_, e)| e))
            .unwrap_or("png")
            .to_ascii_lowercase();
        attachments.push(ImageAttachment {
            filename: img.filename,
            extension: ext,
            bytes,
            width: None,
            height: None,
        });
    }

    match send_prompt_with_attachments(
        transport.as_ref(),
        pane_id,
        &payload.text,
        &attachments,
        &state.config,
    )
    .await
    {
        Ok(agent) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&serde_json::json!({ "ok": true, "agent": agent }))
        }
        Err(err) => action_error_to_response(err),
    }
}

async fn handle_post_images(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let Some(ct) = req.header("content-type") else {
        return HttpResponse::error(400, "Bad Request", "missing Content-Type header");
    };
    let parts = match parse_multipart(ct, &req.body) {
        Ok(p) => p,
        Err(err) => return HttpResponse::error(400, "Bad Request", &err.to_string()),
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };

    let mut prompt_text = String::new();
    let mut attachments = Vec::new();
    for part in parts {
        if part.name == "prompt" || part.name == "text" {
            prompt_text = String::from_utf8_lossy(&part.data).into_owned();
            continue;
        }
        if part.data.is_empty() {
            continue;
        }
        if attachments.len() >= MAX_COMPOSER_ATTACHMENTS {
            return HttpResponse::error(400, "Bad Request", "too many image attachments");
        }
        if part.data.len() > MAX_IMAGE_ATTACHMENT_BYTES {
            return HttpResponse::error(400, "Bad Request", "image exceeds maximum size");
        }
        let filename = part
            .filename
            .clone()
            .filter(|f| !f.trim().is_empty())
            .unwrap_or_else(|| "upload.png".to_string());
        let ext = ext_from_part(&filename, part.content_type.as_deref());
        attachments.push(ImageAttachment {
            filename,
            extension: ext,
            bytes: part.data,
            width: None,
            height: None,
        });
    }

    if attachments.is_empty() {
        return HttpResponse::error(400, "Bad Request", "no image file provided");
    }

    match send_prompt_with_attachments(
        transport.as_ref(),
        pane_id,
        &prompt_text,
        &attachments,
        &state.config,
    )
    .await
    {
        Ok(agent) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&serde_json::json!({
                "ok": true,
                "agent": agent,
                "count": attachments.len(),
            }))
        }
        Err(err) => action_error_to_response(err),
    }
}

fn ext_from_part(filename: &str, content_type: Option<&str>) -> String {
    if let Some((_, ext)) = filename.rsplit_once('.') {
        let lower = ext.to_ascii_lowercase();
        if matches!(lower.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
            return lower;
        }
    }
    match content_type.unwrap_or("").to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg".to_string(),
        "image/webp" => "webp".to_string(),
        "image/gif" => "gif".to_string(),
        _ => "png".to_string(),
    }
}

#[derive(Deserialize)]
struct QuickKeyPayload {
    key: String,
}

async fn handle_post_keys(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let Ok(payload) = serde_json::from_slice::<QuickKeyPayload>(&req.body) else {
        return HttpResponse::error(400, "Bad Request", "invalid JSON key payload");
    };
    let Some(quick_key) = parse_quick_key(&payload.key) else {
        return HttpResponse::error(400, "Bad Request", "unsupported quick key");
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };

    match send_quick_key(transport.as_ref(), pane_id, quick_key, &state.config).await {
        Ok(agent) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&serde_json::json!({ "ok": true, "agent": agent }))
        }
        Err(err) => action_error_to_response(err),
    }
}

fn parse_quick_key(raw: &str) -> Option<QuickKey> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "up" => Some(QuickKey::Up),
        "down" => Some(QuickKey::Down),
        "left" => Some(QuickKey::Left),
        "right" => Some(QuickKey::Right),
        "tab" => Some(QuickKey::Tab),
        "backtab" => Some(QuickKey::BackTab),
        "space" => Some(QuickKey::Space),
        "backspace" => Some(QuickKey::Backspace),
        "yes" | "y" => Some(QuickKey::Yes),
        "no" | "n" => Some(QuickKey::No),
        "enter" => Some(QuickKey::Enter),
        "escape" | "esc" => Some(QuickKey::Escape),
        "interrupt" | "ctrl+c" => Some(QuickKey::Interrupt),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if (b'1'..=b'9').contains(&b) {
                Some(QuickKey::Choice(b - b'0'))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Deserialize)]
struct RenamePayload {
    name: String,
}

async fn handle_patch_name(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
    pane_id: &str,
) -> HttpResponse {
    let Ok(payload) = serde_json::from_slice::<RenamePayload>(&req.body) else {
        return HttpResponse::error(400, "Bad Request", "invalid JSON rename payload");
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };
    if let Err(err) = verify_pane_is_agent(transport.as_ref(), pane_id, &state.config).await {
        return action_error_to_response(err);
    }
    match rename_agent_pane(transport.as_ref(), pane_id, &payload.name).await {
        Ok(name) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&serde_json::json!({ "ok": true, "name": name }))
        }
        Err(err) => action_error_to_response(err),
    }
}

async fn handle_launch_inspect_host(state: &WebAppState, host: &str) -> HttpResponse {
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };
    let snap = state.supervisor.snapshot();
    let known_dirs: Vec<String> = snap
        .panes
        .iter()
        .filter(|p| p.key.host == host)
        .map(|p| p.raw.pane_current_path.clone())
        .collect();
    match inspect_host_for_launch(transport.as_ref(), &known_dirs, &state.config.custom_agents)
        .await
    {
        Ok(info) => HttpResponse::ok_json(&info),
        Err(err) => HttpResponse::error(500, "Internal Server Error", &err.to_string()),
    }
}

async fn handle_launch_list_dirs(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
) -> HttpResponse {
    let Some(path) = req.query_param("path") else {
        return HttpResponse::error(400, "Bad Request", "missing 'path' query parameter");
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };
    match list_subdirs_for_launch(transport.as_ref(), path).await {
        Ok(listing) => HttpResponse::ok_json(&listing),
        Err(err) => HttpResponse::error(500, "Internal Server Error", &err.to_string()),
    }
}

async fn handle_launch_inspect_git(
    req: &HttpRequest,
    state: &WebAppState,
    host: &str,
) -> HttpResponse {
    let Some(path) = req.query_param("path") else {
        return HttpResponse::error(400, "Bad Request", "missing 'path' query parameter");
    };
    let Some(transport) = state.supervisor.transport_for(host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };
    let agent = req.query_param("agent").and_then(parse_agent_kind);
    match inspect_dir_for_launch_for_agent(transport.as_ref(), path, agent.as_ref()).await {
        Ok(dir_info) => {
            let github_issues = if dir_info.is_git_repo {
                let repo_dir = dir_info.repo_root.as_deref().unwrap_or(&dir_info.abs_path);
                tokio::time::timeout(
                    Duration::from_secs(5),
                    fetch_github_issues(transport.as_ref(), repo_dir, 20),
                )
                .await
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            HttpResponse::ok_json(&serde_json::json!({
                "dir_info": dir_info,
                "github_issues": github_issues,
            }))
        }
        Err(err) => HttpResponse::error(400, "Bad Request", &err.to_string()),
    }
}

fn parse_agent_kind(raw: &str) -> Option<AgentKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "opencode" => Some(AgentKind::OpenCode),
        "pi" => Some(AgentKind::Pi),
        "hermes" => Some(AgentKind::Hermes),
        "agy" | "antigravity" => Some(AgentKind::Agy),
        "gemini" => Some(AgentKind::Gemini),
        "aider" => Some(AgentKind::Aider),
        "amazon-q" | "amazonq" => Some(AgentKind::AmazonQ),
        other if !other.is_empty() => Some(AgentKind::Custom(other.to_string())),
        _ => None,
    }
}

#[derive(Deserialize)]
struct WebLaunchPayload {
    host: String,
    agent: String,
    launch_command: String,
    base_dir: String,
    #[serde(default)]
    repo_root: Option<String>,
    #[serde(default)]
    repo_parent: Option<String>,
    #[serde(default)]
    repo_name: Option<String>,
    #[serde(default)]
    git_mode: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    tmux_mode: Option<String>,
    session_name: String,
    #[serde(default)]
    session_mode: Option<SessionStartMode>,
}

async fn handle_launch_execute(req: &HttpRequest, state: &WebAppState) -> HttpResponse {
    let Ok(payload) = serde_json::from_slice::<WebLaunchPayload>(&req.body) else {
        return HttpResponse::error(400, "Bad Request", "invalid JSON launch payload");
    };
    let Some(agent) = parse_agent_kind(&payload.agent) else {
        return HttpResponse::error(400, "Bad Request", "invalid agent identifier");
    };
    let Some(transport) = state.supervisor.transport_for(&payload.host) else {
        return HttpResponse::error(404, "Not Found", "host transport unavailable");
    };

    let git_action = match payload.git_mode.as_deref().unwrap_or("use_as_is") {
        "create_worktree" => {
            let branch = match validate_branch_name(payload.branch.as_deref().unwrap_or("")) {
                Ok(b) => b,
                Err(err) => return HttpResponse::error(400, "Bad Request", &err.to_string()),
            };
            let parent = payload
                .repo_parent
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("/tmp");
            let repo = payload
                .repo_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("repo");
            let worktree_path = compute_sibling_worktree_path(parent, repo, &branch);
            GitLaunchAction::CreateWorktree {
                branch,
                worktree_path,
            }
        }
        "create_branch" => {
            let branch = match validate_branch_name(payload.branch.as_deref().unwrap_or("")) {
                Ok(b) => b,
                Err(err) => return HttpResponse::error(400, "Bad Request", &err.to_string()),
            };
            GitLaunchAction::CreateBranch { branch }
        }
        _ => GitLaunchAction::UseAsIs,
    };

    let tmux_placement = match payload.tmux_mode.as_deref().unwrap_or("new_session") {
        "new_window" => TmuxPlacement::NewWindowInSession {
            session_name: payload.session_name.clone(),
        },
        _ => TmuxPlacement::NewSession {
            session_name: payload.session_name.clone(),
        },
    };

    let launch_req = LaunchRequest {
        host: payload.host.clone(),
        agent,
        launch_command: payload.launch_command,
        base_dir: payload.base_dir,
        repo_root: payload.repo_root,
        git_action,
        tmux_placement,
        session_mode: payload.session_mode.unwrap_or_default(),
        initial_size: None,
    };

    match execute_launch(transport.as_ref(), &launch_req).await {
        Ok(res) => {
            state.supervisor.refresh_now();
            HttpResponse::ok_json(&res)
        }
        Err(err) => HttpResponse::error(400, "Bad Request", &err.to_string()),
    }
}

fn action_error_to_response(err: ActionError) -> HttpResponse {
    match err {
        ActionError::EmptyPrompt | ActionError::InvalidImage(_) | ActionError::InvalidChoice(_) => {
            HttpResponse::error(400, "Bad Request", &err.to_string())
        }
        ActionError::PaneNotFound { .. } => HttpResponse::error(404, "Not Found", &err.to_string()),
        ActionError::AgentExitedToShell { .. }
        | ActionError::SessionContainsNonAgentPanes { .. } => {
            HttpResponse::error(409, "Conflict", &err.to_string())
        }
        other => HttpResponse::error(500, "Internal Server Error", &other.to_string()),
    }
}
