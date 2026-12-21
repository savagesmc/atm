use std::path::Path;
use std::time::Instant;

use clap::Parser;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tempfile::tempdir;

use atm::cli::{Cli, Command};
use atm::ui::app::AppState;
use atm::ui::render;
use atm::update::{
    is_homebrew_managed_path, is_newer_tag, normalize_release_tag, parse_release_json,
    parse_sha256sums, read_cached_update, release_asset_name_for_platform, sha256_hex,
    write_cached_update, CachedUpdateCheck, SemVer, CURRENT_VERSION,
};

#[test]
fn semver_parsing_and_comparison_handles_v_prefix_and_prereleases() {
    let v010 = SemVer::parse("0.1.0").expect("0.1.0");
    let v020_rc1 = SemVer::parse("v0.2.0-rc.1").expect("v0.2.0-rc.1");
    let v020_rc2 = SemVer::parse("v0.2.0-rc.2").expect("v0.2.0-rc.2");
    let v020 = SemVer::parse("v0.2.0").expect("v0.2.0");
    let v100 = SemVer::parse("v1.0.0+build.123").expect("v1.0.0+build.123");

    assert!(v010 < v020_rc1);
    assert!(v020_rc1 < v020_rc2);
    assert!(v020_rc2 < v020);
    assert!(v020 < v100);
    assert!(is_newer_tag("v0.2.0", "0.1.0"));
    assert!(!is_newer_tag("v0.1.0", "0.1.0"));
    assert!(!is_newer_tag("v0.0.9", "0.1.0"));
    assert!(SemVer::parse("not-a-version").is_err());
}

#[test]
fn sha256_hex_matches_known_nist_test_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn parse_release_json_sha256sums_and_platform_assets() {
    let json = r#"{
        "tag_name": "v0.2.0",
        "html_url": "https://github.com/savagesmc/atm/releases/tag/v0.2.0",
        "prerelease": false,
        "draft": false,
        "assets": [
            {
                "name": "atm-v0.2.0-aarch64-apple-darwin.tar.gz",
                "browser_download_url": "https://github.com/savagesmc/atm/releases/download/v0.2.0/atm-v0.2.0-aarch64-apple-darwin.tar.gz"
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": "https://github.com/savagesmc/atm/releases/download/v0.2.0/SHA256SUMS.txt"
            }
        ]
    }"#;
    let release = parse_release_json(json).expect("release json");
    assert_eq!(release.tag_name, "v0.2.0");
    assert_eq!(release.assets.len(), 2);

    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "macos", "aarch64").as_deref(),
        Some("atm-v0.2.0-aarch64-apple-darwin.tar.gz")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "macos", "x86_64").as_deref(),
        Some("atm-v0.2.0-x86_64-apple-darwin.tar.gz")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "linux", "x86_64").as_deref(),
        Some("atm-v0.2.0-x86_64-unknown-linux-gnu.tar.gz")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "linux", "aarch64").as_deref(),
        Some("atm-v0.2.0-aarch64-unknown-linux-gnu.tar.gz")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "windows", "x86_64").as_deref(),
        Some("atm-v0.2.0-x86_64-pc-windows-msvc.zip")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "windows", "aarch64").as_deref(),
        Some("atm-v0.2.0-aarch64-pc-windows-msvc.zip")
    );
    assert_eq!(
        release_asset_name_for_platform("v0.2.0", "freebsd", "x86_64"),
        None
    );

    let sums = parse_sha256sums(
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  atm-v0.2.0-aarch64-apple-darwin.tar.gz\n\
         BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB *dist/atm-v0.2.0-x86_64-unknown-linux-gnu.tar.gz\n\
         not-a-valid-line\n",
    );
    assert_eq!(
        sums.get("atm-v0.2.0-aarch64-apple-darwin.tar.gz")
            .map(String::as_str),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(
        sums.get("atm-v0.2.0-x86_64-unknown-linux-gnu.tar.gz")
            .map(String::as_str),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert_eq!(sums.len(), 2);
}

#[test]
fn update_cache_round_trip_and_ttl_and_homebrew_detection() {
    let dir = tempdir().expect("tempdir");
    let cache = dir.path().join("update-check.json");
    let entry = CachedUpdateCheck {
        checked_at_unix: 1_700_000_000,
        latest_tag: "v0.2.0".to_string(),
        release_url: "https://github.com/savagesmc/atm/releases/tag/v0.2.0".to_string(),
    };
    write_cached_update(&cache, &entry).expect("write cache");

    assert_eq!(
        read_cached_update(&cache, 1_700_010_000, 86_400).map(|c| c.latest_tag),
        Some("v0.2.0".to_string())
    );
    assert!(read_cached_update(&cache, 1_700_100_000, 86_400).is_none());

    assert!(is_homebrew_managed_path(Path::new(
        "/opt/homebrew/Cellar/atm/0.1.0/bin/atm"
    )));
    assert!(is_homebrew_managed_path(Path::new(
        "/usr/local/Cellar/atm/0.1.0/bin/atm"
    )));
    assert!(is_homebrew_managed_path(Path::new(
        "/home/linuxbrew/.linuxbrew/bin/atm"
    )));
    assert!(!is_homebrew_managed_path(Path::new(
        "/Users/demo/.cargo/bin/atm"
    )));
    assert!(!is_homebrew_managed_path(Path::new(
        "/Users/demo/.local/bin/atm"
    )));
}

#[test]
fn cli_parses_update_subcommand_flags() {
    let parsed = Cli::try_parse_from([
        "atm",
        "update",
        "--check",
        "--version",
        "v0.2.0",
        "--force",
        "--json",
    ])
    .expect("parse atm update");

    match parsed.command {
        Some(Command::Update {
            check,
            version,
            force,
            json,
        }) => {
            assert!(check);
            assert_eq!(version.as_deref(), Some("v0.2.0"));
            assert!(force);
            assert!(json);
        }
        other => panic!("expected Command::Update, got {other:?}"),
    }
}

#[test]
fn tui_top_bar_displays_subtle_update_badge_when_available() {
    let mut app = AppState::new();
    app.available_update = Some("v0.2.0".to_string());

    let backend = TestBackend::new(110, 20);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("draw top bar with update badge");

    let buf = terminal.backend().buffer();
    let mut row0 = String::new();
    for x in 0..buf.area.width {
        row0.push_str(buf[(x, 0)].symbol());
    }
    assert!(
        row0.contains("update v0.2.0 (atm update)"),
        "expected update badge in row 0, got: {row0:?}"
    );
}

#[cfg(unix)]
#[test]
fn install_sh_and_homebrew_formula_generator_syntax_and_output() {
    use std::process::Command as StdCommand;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let install_sh = root.join("install.sh");
    let formula_gen = root.join("packaging/homebrew/generate-formula.sh");

    assert!(StdCommand::new("sh")
        .arg("-n")
        .arg(&install_sh)
        .status()
        .expect("sh -n install.sh")
        .success());
    assert!(StdCommand::new("sh")
        .arg("-n")
        .arg(&formula_gen)
        .status()
        .expect("sh -n generate-formula.sh")
        .success());

    let tmp = tempdir().expect("tempdir");
    let sums_path = tmp.path().join("SHA256SUMS.txt");
    let out_rb = tmp.path().join("atm.rb");
    std::fs::write(
        &sums_path,
        concat!(
            "1111111111111111111111111111111111111111111111111111111111111111  atm-v0.2.0-aarch64-apple-darwin.tar.gz\n",
            "2222222222222222222222222222222222222222222222222222222222222222  atm-v0.2.0-x86_64-apple-darwin.tar.gz\n",
            "3333333333333333333333333333333333333333333333333333333333333333  atm-v0.2.0-aarch64-unknown-linux-gnu.tar.gz\n",
            "4444444444444444444444444444444444444444444444444444444444444444  atm-v0.2.0-x86_64-unknown-linux-gnu.tar.gz\n"
        ),
    )
    .expect("write synthetic checksums");

    let status = StdCommand::new("sh")
        .arg(&formula_gen)
        .arg("v0.2.0")
        .arg(&sums_path)
        .arg(&out_rb)
        .arg("savagesmc/atm")
        .status()
        .expect("run generate-formula.sh");
    assert!(status.success());

    let formula = std::fs::read_to_string(&out_rb).expect("read generated formula");
    assert!(formula.contains("class Atm < Formula"));
    assert!(formula.contains("version \"0.2.0\""));
    assert!(formula.contains("atm-v0.2.0-aarch64-apple-darwin.tar.gz"));
    assert!(formula.contains("1111111111111111111111111111111111111111111111111111111111111111"));
    assert!(formula.contains("atm-v0.2.0-x86_64-apple-darwin.tar.gz"));
    assert!(formula.contains("2222222222222222222222222222222222222222222222222222222222222222"));
    assert!(formula.contains("atm-v0.2.0-aarch64-unknown-linux-gnu.tar.gz"));
    assert!(formula.contains("3333333333333333333333333333333333333333333333333333333333333333"));
    assert!(formula.contains("atm-v0.2.0-x86_64-unknown-linux-gnu.tar.gz"));
    assert!(formula.contains("4444444444444444444444444444444444444444444444444444444444444444"));
    assert!(formula.contains("bin.install \"atm\""));
}

#[test]
fn staging_prerelease_tag_normalization_and_semver_ordering() {
    assert_eq!(
        normalize_release_tag("staging").expect("staging"),
        "staging"
    );
    assert_eq!(normalize_release_tag("0.2.0").expect("0.2.0"), "v0.2.0");
    assert_eq!(normalize_release_tag("v0.2.0").expect("v0.2.0"), "v0.2.0");
    assert_eq!(
        normalize_release_tag("0.1.1-staging.12").expect("0.1.1-staging.12"),
        "v0.1.1-staging.12"
    );
    assert!(normalize_release_tag("").is_err());
    assert!(normalize_release_tag("../bad").is_err());

    let formal_prev = SemVer::parse("0.1.0").expect("0.1.0");
    let staging_1 = SemVer::parse("0.1.1-staging.1+abc1234").expect("staging.1");
    let staging_25 = SemVer::parse("0.1.1-staging.25+def5678").expect("staging.25");
    let formal_next_patch = SemVer::parse("0.1.1").expect("0.1.1");
    let formal_next_minor = SemVer::parse("0.2.0").expect("0.2.0");

    assert!(formal_prev < staging_1);
    assert!(staging_1 < staging_25);
    assert!(staging_25 < formal_next_patch);
    assert!(formal_next_patch < formal_next_minor);
    assert!(!is_newer_tag("v0.1.0", "0.1.1-staging.25+def5678"));
    assert!(is_newer_tag("v0.1.1", "0.1.1-staging.25+def5678"));
    assert!(is_newer_tag("v0.2.0", "0.1.1-staging.25+def5678"));

    assert!(SemVer::parse(CURRENT_VERSION).is_ok());

    assert_eq!(
        release_asset_name_for_platform("staging", "linux", "x86_64").as_deref(),
        Some("atm-staging-x86_64-unknown-linux-gnu.tar.gz")
    );
}

#[cfg(unix)]
#[test]
fn install_sh_resolves_named_and_numeric_version_tags() {
    use std::process::Command as StdCommand;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let install_sh = root.join("install.sh");
    let script = std::fs::read_to_string(&install_sh).expect("read install.sh");

    // Extract resolve_tag() and test it directly in POSIX sh.
    let probe = format!(
        "{}\n\
         VERSION=staging; printf 'staging=%s\\n' \"$(resolve_tag)\"\n\
         VERSION=0.2.0; printf 'numeric=%s\\n' \"$(resolve_tag)\"\n\
         VERSION=v0.2.0; printf 'prefixed=%s\\n' \"$(resolve_tag)\"\n",
        script.replace("\nmain \"$@\"", "\n# main skipped")
    );
    let out = StdCommand::new("sh")
        .arg("-c")
        .arg(&probe)
        .output()
        .expect("run resolve_tag probe");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("staging=staging\n"), "got: {stdout}");
    assert!(stdout.contains("numeric=v0.2.0\n"), "got: {stdout}");
    assert!(stdout.contains("prefixed=v0.2.0\n"), "got: {stdout}");
}
