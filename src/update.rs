use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

pub const DEFAULT_RELEASE_REPO: &str = "savagesmc/atm";
pub const CURRENT_VERSION: &str = env!("ATM_VERSION");
pub const UPDATE_CHECK_TTL_SECS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = stripped.split('+').next().unwrap_or(stripped);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some((c, _)) => (c, None),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts
            .next()
            .ok_or_else(|| anyhow!("invalid version '{raw}': missing major"))?
            .parse::<u64>()
            .with_context(|| format!("invalid major version in '{raw}'"))?;
        let minor = parts
            .next()
            .ok_or_else(|| anyhow!("invalid version '{raw}': missing minor"))?
            .parse::<u64>()
            .with_context(|| format!("invalid minor version in '{raw}'"))?;
        let patch = parts
            .next()
            .ok_or_else(|| anyhow!("invalid version '{raw}': missing patch"))?
            .parse::<u64>()
            .with_context(|| format!("invalid patch version in '{raw}'"))?;
        if parts.next().is_some() {
            bail!("invalid version '{raw}': too many dot-separated components");
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pre {
            Some(pre) => write!(f, "{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ap), Some(bp)) => {
                let ord = match (ap.parse::<u64>(), bp.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => ap.cmp(bp),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckReport {
    pub current_version: String,
    pub latest_tag: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub managed_by_homebrew: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedUpdateCheck {
    pub checked_at_unix: u64,
    pub latest_tag: String,
    pub release_url: String,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateOptions {
    pub check_only: bool,
    pub target_version: Option<String>,
    pub force: bool,
    pub json: bool,
}

pub fn release_repo() -> String {
    std::env::var("ATM_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.contains('/'))
        .unwrap_or_else(|| DEFAULT_RELEASE_REPO.to_string())
}

pub fn update_check_disabled_by_env() -> bool {
    std::env::var("ATM_NO_UPDATE_CHECK")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub fn update_cache_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("atm").join("update-check.json");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache")
        .join("atm")
        .join("update-check.json")
}

/// Maps `(os, arch)` to the Rust target triple and archive extension built by
/// `.github/workflows/release.yml`.
pub fn release_asset_name_for_platform(tag: &str, os: &str, arch: &str) -> Option<String> {
    let (target, ext) = match (os, arch) {
        ("macos", "aarch64") => ("aarch64-apple-darwin", "tar.gz"),
        ("macos", "x86_64") => ("x86_64-apple-darwin", "tar.gz"),
        ("linux", "x86_64") => ("x86_64-unknown-linux-gnu", "tar.gz"),
        ("linux", "aarch64") => ("aarch64-unknown-linux-gnu", "tar.gz"),
        ("windows", "x86_64") => ("x86_64-pc-windows-msvc", "zip"),
        ("windows", "aarch64") => ("aarch64-pc-windows-msvc", "zip"),
        _ => return None,
    };
    Some(format!("atm-{tag}-{target}.{ext}"))
}

pub fn is_homebrew_managed_path(exe_path: &Path) -> bool {
    let normalized = exe_path.to_string_lossy().replace('\\', "/");
    normalized.contains("/Cellar/atm/")
        || normalized.contains("/opt/homebrew/")
        || normalized.contains("/home/linuxbrew/.linuxbrew/")
}

pub fn parse_release_json(json: &str) -> Result<ReleaseInfo> {
    serde_json::from_str::<ReleaseInfo>(json).context("failed to parse GitHub release JSON")
}

/// Parses standard `sha256sum` / `shasum -a 256` output (`<hex>  <filename>`).
pub fn parse_sha256sums(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = raw_name
            .trim_start_matches('*')
            .rsplit('/')
            .next()
            .unwrap_or(raw_name);
        map.insert(name.to_string(), hash.to_ascii_lowercase());
    }
    map
}

pub fn is_newer_tag(latest_tag: &str, current_version: &str) -> bool {
    match (SemVer::parse(latest_tag), SemVer::parse(current_version)) {
        (Ok(latest), Ok(current)) => latest > current,
        _ => false,
    }
}

pub fn read_cached_update(path: &Path, now_unix: u64, ttl_secs: u64) -> Option<CachedUpdateCheck> {
    let content = fs::read_to_string(path).ok()?;
    let cached: CachedUpdateCheck = serde_json::from_str(&content).ok()?;
    if now_unix.saturating_sub(cached.checked_at_unix) <= ttl_secs {
        Some(cached)
    } else {
        None
    }
}

pub fn write_cached_update(path: &Path, entry: &CachedUpdateCheck) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let payload = serde_json::to_string_pretty(entry)?;
    fs::write(path, payload)?;
    Ok(())
}

/// Lightweight background check for the TUI top bar. Respects the 24-hour cache
/// and silently returns `None` on network errors, offline hosts, or rate limits.
pub async fn check_for_update_tui() -> Option<String> {
    if update_check_disabled_by_env() {
        return None;
    }
    let cache_file = update_cache_path();
    let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();

    if let Some(cached) = read_cached_update(&cache_file, now_unix, UPDATE_CHECK_TTL_SECS) {
        return is_newer_tag(&cached.latest_tag, CURRENT_VERSION).then_some(cached.latest_tag);
    }

    let repo = release_repo();
    let release = fetch_release(&repo, None).await.ok()?;
    if release.draft || release.prerelease {
        return None;
    }

    let _ = write_cached_update(
        &cache_file,
        &CachedUpdateCheck {
            checked_at_unix: now_unix,
            latest_tag: release.tag_name.clone(),
            release_url: release.html_url,
        },
    );

    is_newer_tag(&release.tag_name, CURRENT_VERSION).then_some(release.tag_name)
}

pub async fn run_update_command(opts: &UpdateOptions) -> Result<()> {
    let repo = release_repo();
    let release = fetch_release(&repo, opts.target_version.as_deref()).await?;

    let current_ver = SemVer::parse(CURRENT_VERSION)?;
    let (latest_version_str, update_available) = match SemVer::parse(&release.tag_name) {
        Ok(latest_ver) => (latest_ver.to_string(), latest_ver > current_ver),
        Err(_) if opts.target_version.is_some() => (release.tag_name.clone(), true),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("release tag '{}' is not valid semver", release.tag_name)
            });
        }
    };

    let expected_asset = release_asset_name_for_platform(
        &release.tag_name,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let current_exe = std::env::current_exe().context("failed to determine current executable")?;
    let canonical_exe = fs::canonicalize(&current_exe).unwrap_or_else(|_| current_exe.clone());
    let managed_by_homebrew =
        is_homebrew_managed_path(&current_exe) || is_homebrew_managed_path(&canonical_exe);

    let report = UpdateCheckReport {
        current_version: current_ver.to_string(),
        latest_tag: release.tag_name.clone(),
        latest_version: latest_version_str,
        update_available,
        release_url: release.html_url.clone(),
        asset_name: expected_asset.clone(),
        managed_by_homebrew,
    };

    if opts.check_only {
        if opts.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else if update_available {
            println!(
                "Update available: v{} -> {}",
                report.current_version, report.latest_tag
            );
            println!("Release: {}", report.release_url);
            if managed_by_homebrew {
                println!("Install via Homebrew: brew upgrade atm");
            } else {
                println!("Install via CLI: atm update");
            }
        } else {
            println!(
                "atm v{} is up to date (latest: {}).",
                report.current_version, report.latest_tag
            );
        }
        return Ok(());
    }

    if !update_available && !opts.force && opts.target_version.is_none() {
        if opts.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "atm v{} is already up to date (latest: {}). Pass --force to reinstall.",
                report.current_version, report.latest_tag
            );
        }
        return Ok(());
    }

    if managed_by_homebrew && !opts.force {
        bail!(
            "atm is installed under Homebrew ({}). Run `brew upgrade atm` instead, or pass --force to override.",
            canonical_exe.display()
        );
    }

    let asset_name = expected_asset.ok_or_else(|| {
        anyhow!(
            "no prebuilt release archive for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .ok_or_else(|| {
            anyhow!(
                "release {} does not contain expected asset '{}'",
                release.tag_name,
                asset_name
            )
        })?;
    let checksums_asset = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or_else(|| {
            anyhow!(
                "release {} is missing SHA256SUMS.txt; refusing unverified binary download",
                release.tag_name
            )
        })?;

    println!("Downloading {} ({})...", asset.name, release.tag_name);
    let checksums_text = http_get_text(&checksums_asset.browser_download_url).await?;
    let checksums = parse_sha256sums(&checksums_text);
    let expected_sha = checksums.get(&asset.name).ok_or_else(|| {
        anyhow!(
            "SHA256SUMS.txt in release {} does not list '{}'",
            release.tag_name,
            asset.name
        )
    })?;

    let tmp_dir = create_temp_update_dir()?;
    let archive_path = tmp_dir.join(&asset.name);
    let download_result = http_download_file(&asset.browser_download_url, &archive_path).await;
    if let Err(err) = download_result {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }

    let archive_bytes = fs::read(&archive_path).with_context(|| {
        format!(
            "failed to read downloaded archive {}",
            archive_path.display()
        )
    })?;
    let actual_sha = sha256_hex(&archive_bytes);
    if actual_sha != *expected_sha {
        let _ = fs::remove_dir_all(&tmp_dir);
        bail!(
            "SHA-256 checksum mismatch for {} (expected {}, got {})",
            asset.name,
            expected_sha,
            actual_sha
        );
    }

    let extract_result = extract_and_install_binary(&archive_path, &tmp_dir, &current_exe).await;
    let _ = fs::remove_dir_all(&tmp_dir);
    extract_result?;

    if let Ok(now_unix) = SystemTime::now().duration_since(UNIX_EPOCH) {
        let _ = write_cached_update(
            &update_cache_path(),
            &CachedUpdateCheck {
                checked_at_unix: now_unix.as_secs(),
                latest_tag: release.tag_name.clone(),
                release_url: release.html_url.clone(),
            },
        );
    }

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Updated atm to {} at {}",
            release.tag_name,
            current_exe.display()
        );
    }
    Ok(())
}

/// Validates and normalizes a user-supplied release tag.
///
/// Numeric semver inputs (for example `0.2.0`) gain a `v` prefix (`v0.2.0`),
/// while named prerelease tags (for example `staging`) are preserved verbatim.
pub fn normalize_release_tag(raw: &str) -> Result<String> {
    let clean = raw.trim();
    if clean.is_empty()
        || clean
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
    {
        bail!("invalid release version tag: '{raw}'");
    }
    if clean.starts_with(|c: char| c.is_ascii_digit()) {
        Ok(format!("v{clean}"))
    } else {
        Ok(clean.to_string())
    }
}

async fn fetch_release(repo: &str, tag: Option<&str>) -> Result<ReleaseInfo> {
    let url = match tag {
        Some(raw) => {
            let normalized = normalize_release_tag(raw)?;
            format!("https://api.github.com/repos/{repo}/releases/tags/{normalized}")
        }
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };
    let text = http_get_text(&url).await?;
    parse_release_json(&text)
}

async fn http_get_text(url: &str) -> Result<String> {
    validate_https_url(url)?;
    let mut cmd = build_curl_command(url);
    let output = cmd
        .output()
        .await
        .context("failed to invoke curl for release check")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("HTTP request to {url} failed: {stderr}");
    }
    String::from_utf8(output.stdout).context("non-UTF-8 response from GitHub API")
}

async fn http_download_file(url: &str, dest: &Path) -> Result<()> {
    validate_https_url(url)?;
    let mut cmd = build_curl_command(url);
    cmd.arg("--output").arg(dest);
    let output = cmd
        .output()
        .await
        .context("failed to invoke curl to download release archive")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("failed to download {url}: {stderr}");
    }
    Ok(())
}

fn validate_https_url(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        bail!("refusing non-HTTPS update URL: {url}");
    }
    Ok(())
}

fn build_curl_command(url: &str) -> Command {
    let mut cmd = Command::new("curl");
    cmd.args([
        "--proto",
        "=https",
        "--tlsv1.2",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-time",
        "20",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        &format!("User-Agent: atm/{CURRENT_VERSION}"),
    ]);
    if let Some(token) = std::env::var("GITHUB_TOKEN")
        .ok()
        .or_else(|| std::env::var("GH_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        cmd.arg("-H").arg(format!("Authorization: Bearer {token}"));
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn create_temp_update_dir() -> Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("atm-update-{}-{ts}", std::process::id()));
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create temporary update dir {}", dir.display()))?;
    Ok(dir)
}

async fn extract_and_install_binary(
    archive_path: &Path,
    tmp_dir: &Path,
    target_exe: &Path,
) -> Result<()> {
    let extract_dir = tmp_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;

    let archive_name = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if archive_name.ends_with(".tar.gz") {
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(archive_path)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .await
            .context("failed to execute tar")?;
        if !status.success() {
            bail!("tar extraction failed for {}", archive_path.display());
        }
    } else if archive_name.ends_with(".zip") {
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                    archive_path.display(),
                    extract_dir.display()
                ),
            ])
            .status()
            .await
            .context("failed to execute PowerShell Expand-Archive")?;
        if !status.success() {
            bail!("zip extraction failed for {}", archive_path.display());
        }
    } else {
        bail!("unsupported archive format: {archive_name}");
    }

    let bin_name = if cfg!(windows) { "atm.exe" } else { "atm" };
    let extracted_bin = find_file_recursive(&extract_dir, bin_name).ok_or_else(|| {
        anyhow!(
            "extracted archive did not contain expected binary '{}'",
            bin_name
        )
    })?;

    replace_executable(&extracted_bin, target_exe)
}

fn find_file_recursive(root: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|s| s.to_str()) == Some(target_name) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, target_name) {
                return Some(found);
            }
        }
    }
    None
}

fn replace_executable(new_bin: &Path, target_exe: &Path) -> Result<()> {
    let parent = target_exe
        .parent()
        .ok_or_else(|| anyhow!("invalid executable path {}", target_exe.display()))?;
    let staged = parent.join(format!(".atm-update-{}.tmp", std::process::id()));
    fs::copy(new_bin, &staged).with_context(|| {
        format!(
            "failed to stage updated binary at {} (check write permissions on {})",
            staged.display(),
            parent.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }

    #[cfg(windows)]
    {
        let backup = parent.join(format!(".atm-old-{}.exe", std::process::id()));
        let _ = fs::remove_file(&backup);
        if target_exe.exists() {
            fs::rename(target_exe, &backup).with_context(|| {
                format!(
                    "failed to move running executable {} aside",
                    target_exe.display()
                )
            })?;
        }
        if let Err(err) = fs::rename(&staged, target_exe) {
            let _ = fs::rename(&backup, target_exe);
            let _ = fs::remove_file(&staged);
            return Err(err.into());
        }
        let _ = fs::remove_file(&backup);
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(&staged, target_exe) {
            let _ = fs::remove_file(&staged);
            return Err(err).with_context(|| {
                format!(
                    "failed to replace executable at {} (check permissions)",
                    target_exe.display()
                )
            });
        }
        Ok(())
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-char hex.
/// Avoids external TLS/crypto dependencies and cross-platform checksum CLI differences.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}
