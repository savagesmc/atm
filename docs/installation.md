# Installation & Downloads

Prebuilt binaries, native installers, and SHA-256 checksums for every tagged release are published on the **[GitHub Releases (Downloads) page](https://github.com/savagesmc/atm/releases)**.

- Latest formal release: [github.com/savagesmc/atm/releases/latest](https://github.com/savagesmc/atm/releases/latest)
- Rolling `staging` pre-release: [github.com/savagesmc/atm/releases/tag/staging](https://github.com/savagesmc/atm/releases/tag/staging)
- All versions and tags: [github.com/savagesmc/atm/releases](https://github.com/savagesmc/atm/releases)

## Prebuilt Packages by Platform

| Platform | Architecture | Packages on GitHub Releases |
|----------|--------------|-----------------------------|
| macOS | Apple Silicon (`arm64`) & Intel (`amd64`) | `atm-<tag>-universal-macos.pkg`, `atm-<tag>-aarch64-apple-darwin.tar.gz`, `atm-<tag>-x86_64-apple-darwin.tar.gz` |
| Linux (Debian / Ubuntu) | `amd64`, `arm64` | `atm-<tag>-amd64-linux.deb`, `atm-<tag>-arm64-linux.deb` |
| Linux (Fedora / RHEL) | `x86_64`, `aarch64` | `atm-<tag>-x86_64-linux.rpm`, `atm-<tag>-aarch64-linux.rpm` |
| Linux (Generic) | `amd64`, `arm64` | `atm-<tag>-x86_64-unknown-linux-gnu.tar.gz`, `atm-<tag>-aarch64-unknown-linux-gnu.tar.gz` |
| Windows | `amd64`, `arm64` | `atm-<tag>-amd64-windows.msi`, `atm-<tag>-arm64-windows.msi`, `atm-<tag>-<target>.zip` |
| Verification | All | `SHA256SUMS.txt` |

## Shell Installer (macOS and Linux)

Install the latest formal release with automatic SHA-256 checksum verification:

```sh
curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
```

Install the rolling `staging` pre-release (rebuilt automatically after CI passes on `staging`):

```sh
curl -fsSL https://github.com/savagesmc/atm/releases/download/staging/install.sh | ATM_VERSION=staging sh
```

Override the target version or destination directory with environment variables passed to `sh`:

```sh
curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh \
  | ATM_VERSION=v0.1.0 ATM_INSTALL_DIR="$HOME/.local/bin" sh
```

## Homebrew (macOS and Linux)

```sh
brew tap savagesmc/tap
brew install atm
```

Upgrade an existing Homebrew installation:

```sh
brew upgrade atm
```

## Native OS Installers

- **macOS `.pkg`**: Download `atm-<tag>-universal-macos.pkg` and open it (or run `sudo installer -pkg atm-<tag>-universal-macos.pkg -target /`). Installs `/usr/local/bin/atm`.
- **Debian / Ubuntu `.deb`**:
  ```sh
  sudo apt install ./atm-<tag>-amd64-linux.deb
  ```
- **Fedora / RHEL `.rpm`**:
  ```sh
  sudo dnf install ./atm-<tag>-x86_64-linux.rpm
  ```
- **Windows `.msi`**: Download `atm-<tag>-amd64-windows.msi` (or `arm64`) and run the installer. Adds `atm.exe` to `PATH`.

## Build from Source (Cargo)

Requires Rust `1.88.0` or newer:

```sh
git clone https://github.com/savagesmc/atm.git
cd atm
cargo install --path . --locked
```

## Runtime Requirements

- `tmux` installed locally and on monitored remote hosts.
- OpenSSH (`ssh`) configured for non-interactive key or agent authentication (`BatchMode=yes`) for remote SSH hosts.
- Optional clipboard tools: `pbcopy`/`pbpaste` and `osascript` (macOS), or `wl-copy`/`wl-paste`, `xclip`, or `xsel` (Linux). Clipboard copy falls back to OSC 52 automatically.
- Optional desktop notifier for `backend = "auto"`: `osascript` (macOS) or `notify-send` (Linux).

## Checking for Updates and Self-Updating

Check GitHub Releases or update an installed binary in place (verified against `SHA256SUMS.txt`):

```sh
atm update --check
atm update
atm update --version staging
atm update --version v0.1.0
```

Homebrew-managed installations print `brew upgrade atm` unless `--force` is passed.

The TUI runs a non-blocking, 24-hour cached background check (`~/.cache/atm/update-check.json`) and displays a subtle `update vX.Y.Z (atm update)` indicator in the top bar when a newer release exists. Disable update checks by setting `check_for_updates = false` in `~/.config/atm/config.toml` or exporting `ATM_NO_UPDATE_CHECK=1`.
