# Unified Windows E2E runner executed inside a Vagrant Windows VM or GitHub Actions windows-latest.
param(
    [string]$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path,
    [string]$BridgeHost = "",
    [string]$KeyFile = "",
    [int]$UbuntuPort = 2221,
    [int]$FedoraPort = 2222,
    [int]$FedoraCtrlPort = 2223,
    [switch]$SkipBuild,
    [switch]$SkipMsi,
    [string[]]$PytestArgs = @()
)

$ErrorActionPreference = "Stop"

# Windows PowerShell 5.1 treats native-command stderr output (such as Cargo progress
# lines) as terminating errors when ErrorActionPreference=Stop. Run native tools with
# ErrorActionPreference=Continue and enforce $LASTEXITCODE explicitly.
function Invoke-Native {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$ArgumentList = @()
    )
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & $FilePath @ArgumentList
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
    if ($code -ne 0) {
        throw "Command '$FilePath $($ArgumentList -join ' ')' failed with exit code $code"
    }
}

# Ensure Cargo, .NET tools, and E2E Python venv are on PATH.
foreach ($dir in @(
    (Join-Path $env:USERPROFILE ".cargo\bin"),
    (Join-Path $env:USERPROFILE ".dotnet\tools"),
    "C:\atm-e2e-venv\Scripts"
)) {
    if (Test-Path $dir) {
        $env:Path = "$dir;$env:Path"
    }
}

# Configure Windows OpenSSH client when bridged remote Linux containers are provided.
if (-not [string]::IsNullOrWhiteSpace($BridgeHost)) {
    if ([string]::IsNullOrWhiteSpace($KeyFile) -or -not (Test-Path $KeyFile)) {
        throw "BridgeHost '$BridgeHost' requires an existing -KeyFile."
    }

    $sshDir = Join-Path $env:USERPROFILE ".ssh"
    New-Item -ItemType Directory -Force -Path $sshDir | Out-Null

    $localKey = Join-Path $sshDir "atm_e2e_ed25519"
    if (Test-Path $localKey) {
        Invoke-Native "icacls.exe" @($localKey, "/grant:r", "$($env:USERNAME):(F)") | Out-Null
        Remove-Item -Force $localKey
    }
    Copy-Item -Force $KeyFile $localKey

    # Windows OpenSSH rejects private keys with inherited group/world ACLs (owner-only Full Control = 0600).
    Invoke-Native "icacls.exe" @($localKey, "/inheritance:r", "/grant:r", "$($env:USERNAME):(F)") | Out-Null

    $sshConfigPath = Join-Path $sshDir "config"
    $keyPosix = $localKey -replace "\\", "/"
    $sshConfig = @"
Host remote-ubuntu
  HostName $BridgeHost
  Port $UbuntuPort
  User testuser
  IdentityFile "$keyPosix"
  IdentitiesOnly yes
  StrictHostKeyChecking no
  UserKnownHostsFile NUL
  LogLevel ERROR

Host remote-fedora
  HostName $BridgeHost
  Port $FedoraPort
  User testuser
  IdentityFile "$keyPosix"
  IdentitiesOnly yes
  StrictHostKeyChecking no
  UserKnownHostsFile NUL
  LogLevel ERROR
"@
    Set-Content -Path $sshConfigPath -Value $sshConfig -Encoding Ascii

    $env:ATM_E2E_REMOTE_ENABLED = "1"
    $env:ATM_E2E_UBUNTU_HOST = "remote-ubuntu"
    $env:ATM_E2E_FEDORA_HOST = "remote-fedora"
    $env:ATM_E2E_FEDORA_CTRL_HOST = $BridgeHost
    $env:ATM_E2E_FEDORA_CTRL_PORT = "$FedoraCtrlPort"
    $env:ATM_E2E_FEDORA_SSH_PORT = "$FedoraPort"
}

Push-Location $RepoRoot
try {
    if (-not $SkipBuild) {
        Write-Host "==> Building Windows release binary (atm.exe)..."
        Invoke-Native "cargo" @("build", "--release", "--locked")
    }

    $atmExe = Join-Path $RepoRoot "target\release\atm.exe"
    if (-not (Test-Path $atmExe)) {
        $atmExe = Join-Path $RepoRoot "target\debug\atm.exe"
    }
    if (-not (Test-Path $atmExe)) {
        throw "Could not find built atm.exe under target\release or target\debug."
    }
    $env:ATM_BIN = $atmExe

    if (-not $SkipMsi) {
        & (Join-Path $PSScriptRoot "msi-smoke.ps1") -RepoRoot $RepoRoot -BinaryPath $atmExe
    }

    Write-Host "==> Running Windows ConPTY & SSH E2E pytest suite..."
    $pytestBin = if (Test-Path "C:\atm-e2e-venv\Scripts\pytest.exe") {
        "C:\atm-e2e-venv\Scripts\pytest.exe"
    } else {
        "pytest"
    }

    $pytestInvocation = @((Join-Path $RepoRoot "e2e\tests\test_windows_e2e.py")) + $PytestArgs
    Invoke-Native $pytestBin $pytestInvocation
} finally {
    Pop-Location
}
