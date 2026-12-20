use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

use anyhow::{bail, Result};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub content_type: &'static str,
    pub extra_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn ok_json<T: serde::Serialize>(val: &T) -> Self {
        match serde_json::to_vec(val) {
            Ok(body) => Self {
                status: 200,
                reason: "OK",
                content_type: "application/json; charset=utf-8",
                extra_headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
                body,
            },
            Err(err) => Self::error(500, "Internal Server Error", &err.to_string()),
        }
    }

    pub fn static_asset(content_type: &'static str, body: &'static str) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type,
            extra_headers: vec![("Cache-Control".to_string(), "no-cache".to_string())],
            body: body.as_bytes().to_vec(),
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            reason: "Found",
            content_type: "text/plain; charset=utf-8",
            extra_headers: vec![("Location".to_string(), location.to_string())],
            body: Vec::new(),
        }
    }

    pub fn error(status: u16, reason: &'static str, message: &str) -> Self {
        let payload = serde_json::json!({ "error": message });
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            extra_headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body: serde_json::to_vec(&payload).unwrap_or_default(),
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    pub fn write_to(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             X-Content-Type-Options: nosniff\r\n\
             X-Frame-Options: DENY\r\n\
             Referrer-Policy: no-referrer\r\n",
            self.status,
            self.reason,
            self.content_type,
            self.body.len()
        );
        for (k, v) in &self.extra_headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

pub fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let n = reader.read_line(&mut req_line)?;
    if n == 0 {
        bail!("empty HTTP request");
    }
    if req_line.len() > MAX_HEADER_BYTES {
        bail!("request line exceeds maximum length");
    }

    let mut parts = req_line.trim_end_matches(['\r', '\n']).split_whitespace();
    let method = parts
        .next()
        .map(str::to_ascii_uppercase)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing HTTP method"))?;
    let raw_target = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing HTTP target"))?;

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };

    let mut headers = HashMap::new();
    let mut total_header_bytes = req_line.len();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        total_header_bytes += read;
        if total_header_bytes > MAX_HEADER_BYTES {
            bail!("HTTP headers exceed maximum size");
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        bail!("request body exceeds maximum allowed size");
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    let query = raw_query.map(parse_query_string).unwrap_or_default();

    Ok(HttpRequest {
        method,
        path: raw_path.to_string(),
        query,
        headers,
        body,
    })
}

pub fn parse_query_string(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        };
        if !k.is_empty() {
            map.insert(k, v);
        }
    }
    map
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct MultipartPart {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
}

/// Parses a `multipart/form-data` payload given the `Content-Type` header and raw body bytes.
pub fn parse_multipart(content_type: &str, body: &[u8]) -> Result<Vec<MultipartPart>> {
    let boundary = content_type
        .split(';')
        .find_map(|seg| {
            let trimmed = seg.trim();
            trimmed
                .strip_prefix("boundary=")
                .map(|b| b.trim().trim_matches('"'))
        })
        .filter(|b| !b.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing multipart boundary"))?;

    let delimiter = format!("--{boundary}");
    let delim_bytes = delimiter.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0;

    while let Some(rel) = find_bytes(&body[pos..], delim_bytes) {
        let start = pos + rel + delim_bytes.len();
        if body[start..].starts_with(b"--") {
            break;
        }
        let part_start = if body[start..].starts_with(b"\r\n") {
            start + 2
        } else if body[start..].starts_with(b"\n") {
            start + 1
        } else {
            start
        };
        let Some(next_rel) = find_bytes(&body[part_start..], delim_bytes) else {
            break;
        };
        let mut part_end = part_start + next_rel;
        if part_end >= 2 && &body[part_end - 2..part_end] == b"\r\n" {
            part_end -= 2;
        } else if part_end >= 1 && body[part_end - 1] == b'\n' {
            part_end -= 1;
        }

        let raw_part = &body[part_start..part_end];
        if let Some(sep) = find_bytes(raw_part, b"\r\n\r\n") {
            let hdr_str = String::from_utf8_lossy(&raw_part[..sep]);
            let data = raw_part[sep + 4..].to_vec();
            let mut name = String::new();
            let mut filename = None;
            let mut part_ct = None;
            for line in hdr_str.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let kl = k.trim().to_ascii_lowercase();
                    if kl == "content-disposition" {
                        for item in v.split(';') {
                            let item = item.trim();
                            if let Some(n) = item.strip_prefix("name=") {
                                name = n.trim().trim_matches('"').to_string();
                            } else if let Some(f) = item.strip_prefix("filename=") {
                                filename = Some(f.trim().trim_matches('"').to_string());
                            }
                        }
                    } else if kl == "content-type" {
                        part_ct = Some(v.trim().to_string());
                    }
                }
            }
            if !name.is_empty() {
                parts.push(MultipartPart {
                    name,
                    filename,
                    content_type: part_ct,
                    data,
                });
            }
        }

        pos = part_start + next_rel;
    }

    Ok(parts)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
