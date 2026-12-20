use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SESSION_COOKIE_NAME: &str = "atm_session";

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(0);

/// Generates a 256-bit random session bearer token encoded as 64 lowercase hex characters.
pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    if !fill_os_random(&mut bytes) {
        fill_fallback_random(&mut bytes);
    }
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(unix)]
fn fill_os_random(buf: &mut [u8]) -> bool {
    use std::fs::File;
    use std::io::Read;
    let Ok(mut f) = File::open("/dev/urandom") else {
        return false;
    };
    f.read_exact(buf).is_ok()
}

#[cfg(not(unix))]
fn fill_os_random(_buf: &mut [u8]) -> bool {
    false
}

fn fill_fallback_random(buf: &mut [u8]) {
    for chunk in buf.chunks_mut(8) {
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_u64(TOKEN_SEQ.fetch_add(1, Ordering::Relaxed));
        let val = hasher.finish().to_le_bytes();
        for (dst, src) in chunk.iter_mut().zip(val.iter()) {
            *dst = *src;
        }
    }
}

/// Constant-time string comparison to avoid timing side-channels on bearer tokens.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Validates the HTTP `Host` header against the bound socket address to block DNS rebinding.
pub fn validate_host_header(host_header: Option<&str>, bound: SocketAddr) -> bool {
    let Some(raw) = host_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if raw
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
    {
        return false;
    }

    let (host, port) = split_host_and_port(raw);
    if host.is_empty() {
        return false;
    }
    if let Some(p) = port {
        if p != bound.port() {
            return false;
        }
    }

    let ip = bound.ip();
    if ip.is_loopback() {
        let lower = host.to_ascii_lowercase();
        let bound_str = ip.to_string();
        return matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1") || lower == bound_str;
    }

    if ip.is_unspecified() {
        return host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    }

    host.eq_ignore_ascii_case(&ip.to_string())
}

/// Validates the HTTP `Origin` header (when present) against the already-validated `Host`
/// header to block cross-origin CSRF requests from browser tabs.
pub fn validate_origin_header(origin_header: Option<&str>, host_header: Option<&str>) -> bool {
    let Some(origin) = origin_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let Some(host) = host_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .map(|s| s.trim_end_matches('/'));
    let Some(auth) = authority else {
        return false;
    };
    if auth.contains('/') || auth.contains('@') {
        return false;
    }
    auth.eq_ignore_ascii_case(host)
}

/// Extracts a bearer token from `Authorization: Bearer <token>` or `Cookie: atm_session=<token>`.
pub fn extract_request_token<'a>(
    auth_header: Option<&'a str>,
    cookie_header: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(auth) = auth_header.map(str::trim) {
        if let Some(rest) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let tok = rest.trim();
            if !tok.is_empty() {
                return Some(tok);
            }
        }
    }
    if let Some(cookies) = cookie_header {
        for part in cookies.split(';') {
            let trimmed = part.trim();
            if let Some((name, val)) = trimmed.split_once('=') {
                if name.trim() == SESSION_COOKIE_NAME {
                    let v = val.trim();
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

fn split_host_and_port(raw: &str) -> (&str, Option<u16>) {
    if let Some(rest) = raw.strip_prefix('[') {
        if let Some((inner, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
            return (inner, port);
        }
        return ("", None);
    }
    if let Some((host, port_str)) = raw.rsplit_once(':') {
        if let Ok(port) = port_str.parse::<u16>() {
            return (host, Some(port));
        }
    }
    (raw, None)
}
