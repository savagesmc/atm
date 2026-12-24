# atm End-to-End Test Suite

This directory contains full-environment end-to-end tests for `atm`.
The suite drives the compiled `atm` binary inside a pseudo-terminal (`pty` on Unix, ConPTY via `pywinpty` on Windows) backed by `pyte`.
Simulated agent binaries run inside real `tmux` sessions across local and remote SSH targets.

## Architecture

- `sim/agent_sim.py`: Interactive coding-agent simulator for `claude`, `codex`, `opencode`, `pi`, `hermes`, `agy`, and `my-agent-cli`.
- `sim/install_shims.sh`: Links agent binary names to `agent_sim.py`.
- `harness/pty_driver.py`: Runs `atm` in a real PTY or Windows ConPTY, handles DSR cursor queries, sends keystrokes and bracketed paste, and resizes the terminal.
- `harness/tmux_env.py`: Manages isolated local (`TMUX_TMPDIR`) and remote SSH `tmux` servers and reads JSONL agent transcripts.
- `harness/ssh_control.py`: Manages interactive SSH clients for auto-detection and controls remote test `sshd` instances during fault injection.
- `docker/docker-compose.yml`: Runs a `controller` container alongside `remote-ubuntu` (Ubuntu 24.04) and `remote-fedora` (Fedora 41) SSH containers on an isolated bridge network.
- `docker/docker-compose.win-bridge.yml`: Exposes `remote-ubuntu` and `remote-fedora` SSH and control ports to a local Vagrant Windows VM.
- `docker/pkg-smoke.sh`: Builds `.deb` and `.rpm` packages in Docker and verifies clean installation on Ubuntu and Fedora.
- `vagrant/Vagrantfile`: Provisions a Windows VM (Parallels on Apple Silicon, VirtualBox/VMware/libvirt on x86_64) for local Windows E2E runs.
- `vagrant/packer/`: Packer build for a clean Windows 11 ARM64 Parallels box (`build-box.sh`).
- `vagrant/provision-windows.ps1`: Installs Rust, Python (`pytest`, `pyte`, `pywinpty`), Git, .NET SDK, WiX v5, and OpenSSH client inside Windows.
- `vagrant/msi-smoke.ps1`: Builds `packaging/windows/atm.wxs`, installs silently via `msiexec`, verifies `PATH` and `atm.exe`, and uninstalls cleanly.
- `vagrant/run-windows-e2e.ps1`: Runs Windows build, MSI smoke test, and `test_windows_e2e.py` in Vagrant or GitHub Actions.

## Running Tests

### Native Local Suite (macOS or Linux)

Run local CLI, TUI, hooks, launch wizard, and `$TMUX` jump tests against an isolated local `tmux` server:

```sh
./scripts/e2e.sh local
```

Pass extra `pytest` arguments after the mode name:

```sh
./scripts/e2e.sh local -k launch_wizard
```

### Multi-Host Docker Suite (Local + Ubuntu SSH + Fedora SSH)

Build and execute all local, multi-host SSH, hook, auto-detection, and fault-injection tests in Docker Compose:

```sh
./scripts/e2e.sh docker
```

Filter to specific tests or markers:

```sh
./scripts/e2e.sh docker -m fault
```

### Package Install Smoke Tests (.deb and .rpm)

Build Linux `.deb` and `.rpm` packages and verify installation and live agent detection in fresh Ubuntu and Fedora containers:

```sh
./scripts/e2e.sh packages
```

### Windows VM Suite via Vagrant (ConPTY + Windows OpenSSH + MSI)

Install Vagrant and the plugin for your hypervisor first:

```sh
# Apple Silicon macOS with Parallels Desktop:
brew install --cask vagrant
vagrant plugin install vagrant-parallels

# Linux x86_64 with KVM / libvirt:
# Install qemu-system-x86, libvirt-daemon-system, libvirt-clients, and vagrant.
vagrant plugin install vagrant-libvirt winrm winrm-fs winrm-elevated

# x86_64 hosts with VirtualBox:
brew install --cask vagrant virtualbox
```

The default Windows box is `parallels/windows-11-arm64` on arm64 and `gusztavvargadr/windows-11` on x86_64.
Set `ATM_WIN_BOX` to override the box name.
`ATM_WIN_BOX_SERVER_URL` defaults to `https://registry.vagrant.gusztavvargadr.me` for `gusztavvargadr/*` boxes and can be overridden for other registries.

#### Build the `parallels/windows-11-arm64` box (Apple Silicon)

`vagrant/packer/build-box.sh` builds the box from a clean Microsoft ISO with Packer.
The box contains a local `vagrant` account (password `vagrant`), WinRM, and the toolchain from `provision-windows.ps1`: Git, Python 3.12, .NET 8 SDK, WiX v5, MSVC Build Tools with the Windows SDK, and Rust.
Bundled consumer apps, OneDrive, Copilot, widgets, search indexing, and hibernation are removed or disabled.
Parallels host integration (shared folders, shared profile, clipboard) is off.
Windows Update does not reboot the VM automatically.

1. Download the Windows 11 ARM64 ISO from <https://www.microsoft.com/software-download/windows11arm64>.
2. Destroy the existing E2E VM (`cd e2e/vagrant && vagrant destroy -f`). It is a linked clone of the box that the build replaces.
3. Build and register the box (about 20 to 40 minutes):

   ```sh
   brew install packer
   ./e2e/vagrant/packer/build-box.sh ~/Downloads/Win11_ARM64.iso
   ```

4. Delete `e2e/vagrant/packer/output/` after `vagrant box add` completes.

The box installs Windows 11 Pro with the Microsoft generic installation key and is not activated.
An unactivated box builds and runs tests normally.
To activate it with your own key, run this in an elevated prompt inside the VM:

```powershell
slmgr /ipk XXXXX-XXXXX-XXXXX-XXXXX-XXXXX
slmgr /ato
```

A retail key is valid on one installation at a time.
Each `vagrant destroy` and `vagrant up` creates a VM with new hardware IDs, so the activation can stop after a rebuild.

Start bridged Linux SSH containers and run the full Windows ConPTY, MSI, and remote SSH suite inside the VM:

```sh
ATM_WIN_BOX=<your-windows-box> ./scripts/e2e.sh windows
```

Override defaults with environment variables when needed:

- `ATM_VAGRANT_PROVIDER`: Hypervisor override (`parallels`, `libvirt`, `virtualbox`, `vmware_desktop`).
- `ATM_SSH_BRIDGE_HOST`: Host IP reachable from the Windows guest (`10.211.55.2` for Parallels, `192.168.121.1` or the active `vagrant-libvirt` gateway for libvirt, `10.0.2.2` for VirtualBox).
- `ATM_VAGRANT_COMM`: Vagrant communicator (`winrm` default, or `ssh`).
- `ATM_WIN_VM_NAME`: Hypervisor VM name (`atm-e2e-windows` default). Use a different name with `VAGRANT_DOTFILE_PATH` to run a second box next to the default one.
- `ATM_LIBVIRT_STORAGE_POOL`: Libvirt storage pool name for VM disk volumes (uses libvirt `default` when unset).
- `ATM_LIBVIRT_NET`: Libvirt management subnet CIDR (uses `192.168.121.0/24` when unset).
- `ATM_WIN_UBUNTU_PORT` / `ATM_WIN_FEDORA_PORT` / `ATM_WIN_FEDORA_CTRL_PORT`: Host bridge ports (defaults `2221`, `2222`, `2223`).

### Full Unix + Docker Matrix

Run local, Docker multi-host, and Linux package suites sequentially:

```sh
./scripts/e2e.sh all
```

## Test Markers

- `local`: Runs natively on macOS or Linux with `tmux`.
- `docker`: Requires the Docker Compose multi-host environment (`ATM_E2E_DOCKER=1`).
- `ssh`: Tests OpenSSH transport, remote uploads, remote launch, and remote hooks.
- `fault`: Stops and restarts remote `sshd` to verify `[offline]` state detection and recovery.
- `windows`: Runs natively on Windows (Vagrant Windows VM or `windows-latest` CI).
- `web`: Runs Playwright desktop and mobile UI tests against the embedded `atm serve` workspace.

## CI Automation

The GitHub Actions workflow `.github/workflows/e2e.yml` executes five jobs:

1. `docker-e2e` on `ubuntu-latest` (`./scripts/e2e.sh docker`).
2. `package-smoke` on `ubuntu-latest` (`./scripts/e2e.sh packages`).
3. `macos-local-e2e` on `macos-latest` (`./scripts/e2e.sh local`).
4. `windows-e2e` on `windows-latest` (`.\e2e\vagrant\run-windows-e2e.ps1` for ConPTY TUI, CLI, hooks, and WiX MSI smoke tests).
5. `web-ui-e2e` on `ubuntu-latest` (`pytest e2e/tests/test_web_ui.py` for desktop and mobile web workspace checks).
