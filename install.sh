#!/bin/sh
# Installer for Agentic Tmux Manager (atm)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
# Environment overrides:
#   ATM_VERSION     Release tag to install (default: latest, e.g. v0.2.0)
#   ATM_INSTALL_DIR Destination directory (default: ~/.local/bin, or /usr/local/bin for root)
#   ATM_REPO        GitHub repository (default: savagesmc/atm)

set -eu

REPO="${ATM_REPO:-savagesmc/atm}"
VERSION="${ATM_VERSION:-latest}"

if [ -n "${ATM_INSTALL_DIR:-}" ]; then
    INSTALL_DIR="$ATM_INSTALL_DIR"
elif [ "$(id -u)" -eq 0 ]; then
    INSTALL_DIR="/usr/local/bin"
else
    INSTALL_DIR="${HOME}/.local/bin"
fi

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        printf 'error: required command not found: %s\n' "$1" >&2
        exit 1
    fi
}

fetch_to_stdout() {
    url="$1"
    if command -v curl >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 --fail --silent --show-error --location "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO- --https-only "$url"
    else
        printf 'error: either curl or wget is required\n' >&2
        exit 1
    fi
}

download_file() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 --fail --silent --show-error --location --output "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" --https-only "$url"
    else
        printf 'error: either curl or wget is required\n' >&2
        exit 1
    fi
}

compute_sha256() {
    file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        printf 'error: sha256sum or shasum is required for checksum verification\n' >&2
        exit 1
    fi
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Darwin)
            case "$arch" in
                arm64|aarch64) printf 'aarch64-apple-darwin' ;;
                x86_64) printf 'x86_64-apple-darwin' ;;
                *)
                    printf 'error: unsupported macOS architecture: %s\n' "$arch" >&2
                    exit 1
                    ;;
            esac
            ;;
        Linux)
            case "$arch" in
                x86_64|amd64) printf 'x86_64-unknown-linux-gnu' ;;
                aarch64|arm64) printf 'aarch64-unknown-linux-gnu' ;;
                *)
                    printf 'error: unsupported Linux architecture: %s\n' "$arch" >&2
                    exit 1
                    ;;
            esac
            ;;
        *)
            printf 'error: unsupported operating system: %s (use Windows MSI/zip from GitHub Releases)\n' "$os" >&2
            exit 1
            ;;
    esac
}

resolve_tag() {
    if [ "$VERSION" != "latest" ]; then
        case "$VERSION" in
            [0-9]*) printf 'v%s' "$VERSION" ;;
            *) printf '%s' "$VERSION" ;;
        esac
        return
    fi

    api_url="https://api.github.com/repos/${REPO}/releases/latest"
    tag="$(fetch_to_stdout "$api_url" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    if [ -z "$tag" ]; then
        printf 'error: failed to resolve latest release tag from %s\n' "$api_url" >&2
        exit 1
    fi
    printf '%s' "$tag"
}

main() {
    need_cmd tar
    need_cmd mktemp

    target="$(detect_target)"
    tag="$(resolve_tag)"
    archive="atm-${tag}-${target}.tar.gz"
    base_url="https://github.com/${REPO}/releases/download/${tag}"

    tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/atm-install.XXXXXX")"
    trap 'rm -rf "$tmp_dir"' EXIT INT TERM

    printf 'Installing atm %s (%s)...\n' "$tag" "$target"
    download_file "${base_url}/SHA256SUMS.txt" "${tmp_dir}/SHA256SUMS.txt"
    download_file "${base_url}/${archive}" "${tmp_dir}/${archive}"

    expected_sha="$(awk -v name="$archive" '$2 == name || $2 == "*" name {print $1; exit}' "${tmp_dir}/SHA256SUMS.txt")"
    if [ -z "$expected_sha" ]; then
        printf 'error: checksum for %s not found in SHA256SUMS.txt\n' "$archive" >&2
        exit 1
    fi

    actual_sha="$(compute_sha256 "${tmp_dir}/${archive}")"
    if [ "$actual_sha" != "$expected_sha" ]; then
        printf 'error: SHA-256 checksum mismatch for %s\n  expected: %s\n  actual:   %s\n' "$archive" "$expected_sha" "$actual_sha" >&2
        exit 1
    fi

    tar -xzf "${tmp_dir}/${archive}" -C "${tmp_dir}"
    bin_src="${tmp_dir}/atm-${tag}-${target}/atm"
    if [ ! -f "$bin_src" ]; then
        printf 'error: expected binary not found in archive: %s\n' "$bin_src" >&2
        exit 1
    fi

    mkdir -p "$INSTALL_DIR"
    staged="${INSTALL_DIR}/.atm.tmp.$$"
    cp "$bin_src" "$staged"
    chmod 755 "$staged"
    mv "$staged" "${INSTALL_DIR}/atm"

    printf 'Installed atm %s to %s/atm\n' "$tag" "$INSTALL_DIR"

    case ":${PATH:-}:" in
        *":${INSTALL_DIR}:"*) ;;
        *)
            printf '\nNote: %s is not in your PATH. Add it with:\n' "$INSTALL_DIR"
            printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
            ;;
    esac
}

main "$@"
