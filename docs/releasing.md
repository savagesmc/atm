# Releasing & Demo Recording

## How Downloads & GitHub Releases Work

The [Release workflow](../.github/workflows/release.yml) triggers automatically when a `v*` tag is pushed (for example `v0.1.0-alpha.1` or `v0.1.0`). It builds and attaches all release assets to the **[GitHub Releases page](https://github.com/savagesmc/atm/releases)**:

- macOS: universal `.pkg` installer, plus `aarch64` and `x86_64` `.tar.gz` archives
- Linux: `amd64` and `arm64` `.deb`, `.rpm`, and `.tar.gz` packages
- Windows: `amd64` and `arm64` `.msi` installers and `.zip` archives
- Verification and distribution files: `SHA256SUMS.txt`, `install.sh`, and `atm.rb`

Pre-release tags containing a hyphen (such as `v0.1.0-alpha.1`) publish all packages to GitHub Releases and skip pushing to the Homebrew tap. Stable tags (such as `v0.1.0`) also update `Formula/atm.rb` in `savagesmc/homebrew-tap` when `HOMEBREW_TAP_TOKEN` is configured.

## Cutting a Release

1. Ensure `staging` passes CI and E2E checks.
2. Bump `version` in `Cargo.toml` (and refresh `Cargo.lock` with `cargo check`) if needed.
3. Open a Pull Request from `staging` into `main` and merge it once required checks pass.
4. Create and push an annotated tag on `main`:

```sh
git checkout main
git pull --ff-only origin main
git tag -a v0.1.0 -m "Release v0.1.0"
git push origin v0.1.0
```

5. Monitor the **Release** workflow in GitHub Actions. Once the `publish` job finishes, the downloads appear automatically at `https://github.com/savagesmc/atm/releases/latest`.

## Recording the README Demo

`scripts/record-demo.sh` drives `atm` against isolated simulated agents (`e2e/sim/agent_sim.py`) inside a temporary git repository and renders crisp media files into `docs/assets/`.

### Local Isolated Mode (macOS / Linux)

Runs against an isolated `tmux` server (`TMUX_TMPDIR=/tmp/atmd-*`) without touching your running `tmux` sessions:

```sh
./scripts/record-demo.sh local
```

Requirements: `tmux`, `ffmpeg`, `python3` (with `uv`, or a venv containing `pyte` and `pillow`), and a built `atm` binary (`cargo build --release`).

### Containerized Multi-Host Mode (Docker Compose)

Runs inside the isolated 3-host Docker Compose network (`controller` + `remote-ubuntu` + `remote-fedora`) so the demo showcases live local and remote SSH sessions together:

```sh
./scripts/record-demo.sh docker
```

Requirements: Docker Engine / Docker Desktop with Compose v2.

### Outputs

- `docs/assets/demo.gif` — palette-optimized animated TUI GIF embedded in `README.md`
- `docs/assets/usage.gif` — palette-optimized animated web workspace GIF embedded in `README.md` (recorded with `./scripts/record-web-demo.sh`)
- `docs/assets/demo.mp4` — optional H.264 MP4 video (pass `--mp4`)
- `docs/assets/demo.cast` — optional asciinema v2 recording (pass `--cast`)
