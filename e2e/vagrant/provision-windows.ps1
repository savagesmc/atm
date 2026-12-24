# Idempotent Windows VM provisioner for atm E2E testing.
# Uses direct official HTTPS installers (no winget/Microsoft Store dependency) so it
# works reliably inside headless WinRM sessions on both ARM64 and x64 Windows 11.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$IsArm64 = ($env:PROCESSOR_ARCHITECTURE -eq "ARM64")

function Refresh-SessionPath {
    $machinePath = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $env:Path = "$machinePath;$userPath"
}

function Add-MachinePath {
    param([Parameter(Mandatory = $true)][string]$Dir)
    if (-not (Test-Path $Dir)) { return }
    $current = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $parts = @($current -split ';' | Where-Object { $_ -ne "" })
    if ($parts -notcontains $Dir) {
        [Environment]::SetEnvironmentVariable("Path", ($parts + $Dir) -join ';', "Machine")
    }
    Refresh-SessionPath
}

function Find-RealPython {
    Refresh-SessionPath
    # Avoid the Microsoft Store App Execution Alias stub under WindowsApps\python.exe.
    foreach ($cmd in (Get-Command python -All -ErrorAction SilentlyContinue)) {
        if ($cmd.Source -and ($cmd.Source -notlike "*\WindowsApps\*") -and (Test-Path $cmd.Source)) {
            return $cmd.Source
        }
    }
    $candidates = @(
        "C:\Program Files\Python312\python.exe",
        "C:\Program Files\Python313\python.exe",
        "C:\Program Files\Python311\python.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\Python\Python312\python.exe"),
        (Join-Path $env:LOCALAPPDATA "Programs\Python\Python313\python.exe")
    )
    foreach ($p in $candidates) {
        if (Test-Path $p) { return $p }
    }
    return $null
}

Write-Host "==> Provisioning Windows E2E environment ($env:PROCESSOR_ARCHITECTURE)..."

# 1. Git
Refresh-SessionPath
if (Get-Command git -ErrorAction SilentlyContinue) {
    Write-Host "==> git already installed."
} else {
    Write-Host "==> Installing Git for Windows..."
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/git-for-windows/git/releases/latest"
    $archPattern = if ($IsArm64) { "arm64\.exe$" } else { "64-bit\.exe$" }
    $asset = $release.assets | Where-Object { $_.name -match "^Git-.*-$archPattern" } | Select-Object -First 1
    if (-not $asset) {
        throw "Could not find Git for Windows installer asset matching $archPattern"
    }
    $gitExe = Join-Path $env:TEMP $asset.name
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $gitExe
    $proc = Start-Process -FilePath $gitExe -ArgumentList "/VERYSILENT /NORESTART /NOCANCEL /SP-" -Wait -PassThru
    if ($proc.ExitCode -ne 0) { throw "Git installer exited with code $($proc.ExitCode)" }
    Remove-Item -Force -ErrorAction SilentlyContinue $gitExe
    Add-MachinePath "C:\Program Files\Git\cmd"
}

# 2. Python 3.12 (direct python.org installer)
$pythonExe = Find-RealPython
if ($pythonExe) {
    Write-Host "==> python already installed at $pythonExe."
} else {
    $pyVer = "3.12.9"
    $pyArch = if ($IsArm64) { "arm64" } else { "amd64" }
    $pyUrl = "https://www.python.org/ftp/python/$pyVer/python-$pyVer-$pyArch.exe"
    $pyInstaller = Join-Path $env:TEMP "python-$pyVer-$pyArch.exe"
    Write-Host "==> Downloading Python $pyVer ($pyArch) from python.org..."
    Invoke-WebRequest -Uri $pyUrl -OutFile $pyInstaller
    Write-Host "==> Installing Python $pyVer silently..."
    $proc = Start-Process -FilePath $pyInstaller `
        -ArgumentList "/quiet InstallAllUsers=1 PrependPath=1 Include_test=0" `
        -Wait -PassThru
    if ($proc.ExitCode -ne 0) { throw "Python installer exited with code $($proc.ExitCode)" }
    Remove-Item -Force -ErrorAction SilentlyContinue $pyInstaller
    Add-MachinePath "C:\Program Files\Python312"
    Add-MachinePath "C:\Program Files\Python312\Scripts"
    $pythonExe = Find-RealPython
    if (-not $pythonExe) { throw "Python installed but python.exe could not be located." }
}

# 3. .NET 8 SDK (direct Microsoft dotnet-install.ps1)
Refresh-SessionPath
if (Get-Command dotnet -ErrorAction SilentlyContinue) {
    Write-Host "==> dotnet already installed."
} else {
    Write-Host "==> Installing .NET 8 SDK via dotnet-install.ps1..."
    $dotnetScript = Join-Path $env:TEMP "dotnet-install.ps1"
    Invoke-WebRequest -Uri "https://dot.net/v1/dotnet-install.ps1" -OutFile $dotnetScript
    $dotnetArch = if ($IsArm64) { "arm64" } else { "x64" }
    $dotnetDir = "C:\Program Files\dotnet"
    & powershell -NoProfile -ExecutionPolicy Bypass -File $dotnetScript `
        -Channel 8.0 -Architecture $dotnetArch -InstallDir $dotnetDir
    if ($LASTEXITCODE -ne 0) { throw "dotnet-install.ps1 failed with exit code $LASTEXITCODE" }
    Remove-Item -Force -ErrorAction SilentlyContinue $dotnetScript
    Add-MachinePath $dotnetDir
}

# 4. Visual Studio C++ Build Tools (MSVC linker required by rustc *-pc-windows-msvc)
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$hasMsvc = $false
if (Test-Path $vswhere) {
    $vcInstall = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
    $vcArm64 = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath 2>$null
    if (($IsArm64 -and $vcArm64) -or (-not $IsArm64 -and $vcInstall)) {
        $hasMsvc = $true
    }
}
if ($hasMsvc) {
    Write-Host "==> Visual Studio C++ Build Tools already installed."
} else {
    Write-Host "==> Installing Visual Studio C++ Build Tools (first-time setup; may take a few minutes)..."
    $vsInstaller = Join-Path $env:TEMP "vs_BuildTools.exe"
    Invoke-WebRequest -Uri "https://aka.ms/vs/17/release/vs_BuildTools.exe" -OutFile $vsInstaller
    $vsArgs = @(
        "--quiet", "--wait", "--norestart", "--nocache",
        "--add", "Microsoft.VisualStudio.Workload.VCTools",
        "--includeRecommended"
    )
    if ($IsArm64) {
        $vsArgs += @("--add", "Microsoft.VisualStudio.Component.VC.Tools.ARM64")
    }
    $proc = Start-Process -FilePath $vsInstaller -ArgumentList ($vsArgs -join " ") -Wait -PassThru
    Remove-Item -Force -ErrorAction SilentlyContinue $vsInstaller
    # Exit code 3010 = success (reboot recommended but linker is immediately usable).
    if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
        throw "vs_BuildTools.exe failed with exit code $($proc.ExitCode)"
    }
}

# 5. Rust toolchain via rustup-init.exe
Refresh-SessionPath
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) {
    $env:Path = "$cargoBin;$env:Path"
}
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host "==> cargo already installed."
} else {
    Write-Host "==> Installing Rust toolchain via rustup..."
    $rustupUrl = if ($IsArm64) {
        "https://static.rust-lang.org/rustup/dist/aarch64-pc-windows-msvc/rustup-init.exe"
    } else {
        "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe"
    }
    $rustupExe = Join-Path $env:TEMP "rustup-init.exe"
    Invoke-WebRequest -Uri $rustupUrl -OutFile $rustupExe
    & $rustupExe -y --default-toolchain stable --profile minimal
    if ($LASTEXITCODE -ne 0) { throw "rustup-init failed with exit code $LASTEXITCODE" }
    Remove-Item -Force -ErrorAction SilentlyContinue $rustupExe
    $env:Path = "$cargoBin;$env:Path"
}

# 6. WiX v5 CLI for MSI smoke testing
$dotnetTools = Join-Path $env:USERPROFILE ".dotnet\tools"
if (Test-Path $dotnetTools) {
    $env:Path = "$dotnetTools;$env:Path"
}
if (Get-Command wix -ErrorAction SilentlyContinue) {
    Write-Host "==> wix CLI already installed."
} else {
    Write-Host "==> Installing WiX toolset CLI v5..."
    dotnet tool install --global wix --version 5.*
    if ($LASTEXITCODE -ne 0) { throw "dotnet tool install wix failed with exit code $LASTEXITCODE" }
    $env:Path = "$dotnetTools;$env:Path"
}

# 7. Dedicated Python E2E venv (pytest + pyte + pywinpty)
$venvDir = "C:\atm-e2e-venv"
if (-not (Test-Path (Join-Path $venvDir "Scripts\python.exe"))) {
    Write-Host "==> Creating Python E2E venv at $venvDir..."
    & $pythonExe -m venv $venvDir
    if ($LASTEXITCODE -ne 0) { throw "python -m venv failed" }
}
$venvPython = Join-Path $venvDir "Scripts\python.exe"
# pip.exe cannot replace itself on Windows; upgrade it through python -m pip.
& $venvPython -m pip install --upgrade pip
if ($LASTEXITCODE -ne 0) { throw "pip self-upgrade in $venvDir failed" }
& $venvPython -m pip install --upgrade "pytest>=8.3,<10" "pyte>=0.8.2,<1" "pywinpty>=2.0.14,<4"
if ($LASTEXITCODE -ne 0) {
    throw "pip install for Windows E2E dependencies failed"
}

# 8. Confirm Windows OpenSSH Client
if (-not (Get-Command ssh.exe -ErrorAction SilentlyContinue)) {
    Write-Host "==> Installing Windows OpenSSH Client capability..."
    Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0 | Out-Null
}

# 9. Raise WinRM shell memory and process quotas so parallel Cargo/MSVC builds
# and pytest ConPTY runs do not hit the default Windows WinRM Job Object caps
# (typically 800-1024 MB RAM / 25 processes). Trigger a brief detached WinRM
# restart when a value changes so subsequent WinRM shells pick it up immediately.
Write-Host "==> Checking WinRM shell memory and process quotas..."
$winrmChanged = $false
foreach ($quota in @(
    @{ Path = "WSMan:\localhost\Shell\MaxMemoryPerShellMB"; MinValue = 16384 },
    @{ Path = "WSMan:\localhost\Shell\MaxProcessesPerShell"; MinValue = 256 },
    @{ Path = "WSMan:\localhost\Plugin\Microsoft.PowerShell\Quotas\MaxMemoryPerShellMB"; MinValue = 16384 },
    @{ Path = "WSMan:\localhost\Plugin\Microsoft.PowerShell\Quotas\MaxProcessesPerShell"; MinValue = 256 }
)) {
    if (Test-Path $quota.Path) {
        $current = 0
        try {
            $current = [long](Get-Item -Path $quota.Path).Value
        } catch {
            $current = 0
        }
        if ($current -gt 0 -and $current -lt $quota.MinValue) {
            Write-Host "    Raising $($quota.Path): $current -> $($quota.MinValue)"
            Set-Item -Path $quota.Path -Value $quota.MinValue -ErrorAction SilentlyContinue
            $winrmChanged = $true
        }
    }
}
if ($winrmChanged) {
    Write-Host "==> Scheduling detached WinRM restart to activate updated quotas..."
    Start-Process -FilePath "powershell.exe" -WindowStyle Hidden `
        -ArgumentList "-NoProfile -Command `"Start-Sleep -Seconds 2; Restart-Service WinRM -Force`""
}

Write-Host "==> Windows E2E provisioning complete."
