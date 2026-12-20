# Build packaging\windows\atm.wxs into an MSI, install silently, verify PATH
# and atm.exe execution, and uninstall cleanly.
param(
    [string]$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path,
    [string]$BinaryPath = "",
    [string]$WixArch = "",
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    $BinaryPath = Join-Path $RepoRoot "target\release\atm.exe"
}
if (-not (Test-Path $BinaryPath)) {
    throw "atm.exe not found at '$BinaryPath'. Build with `cargo build --release --locked` first."
}

if ([string]::IsNullOrWhiteSpace($WixArch)) {
    $WixArch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
}

$dotnetTools = Join-Path $env:USERPROFILE ".dotnet\tools"
if (Test-Path $dotnetTools) {
    $env:Path = "$dotnetTools;$env:Path"
}
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    Write-Host "==> Installing WiX toolset v5 CLI..."
    dotnet tool install --global wix --version 5.*
}

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("atm-msi-smoke-" + [System.Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$msiPath = Join-Path $tmpDir "atm-smoke.msi"
$installLog = Join-Path $tmpDir "install.log"
$uninstallLog = Join-Path $tmpDir "uninstall.log"

$installed = $false
try {
    Write-Host "==> Building MSI ($WixArch) from packaging\windows\atm.wxs..."
    Push-Location $RepoRoot
    try {
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            wix build packaging\windows\atm.wxs `
                -arch $WixArch `
                -d "Version=$Version" `
                -d "BinaryPath=$BinaryPath" `
                -d "ReadmePath=README.md" `
                -d "LicensePath=LICENSE" `
                -o $msiPath
            $wixExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevEap
        }
        if ($wixExit -ne 0) {
            throw "wix build failed with exit code $wixExit"
        }
    } finally {
        Pop-Location
    }

    if (-not (Test-Path $msiPath)) {
        throw "Expected MSI output at $msiPath"
    }

    Write-Host "==> Installing $msiPath silently via msiexec..."
    $instProc = Start-Process -FilePath "msiexec.exe" `
        -ArgumentList "/i `"$msiPath`" /qn /norestart /l*v `"$installLog`"" `
        -Wait -PassThru
    if ($instProc.ExitCode -ne 0) {
        if (Test-Path $installLog) {
            Get-Content $installLog -Tail 40 | Out-Host
        }
        throw "msiexec install failed with exit code $($instProc.ExitCode)"
    }
    $installed = $true

    $installDir = Join-Path $env:ProgramFiles "atm"
    $installedExe = Join-Path $installDir "atm.exe"
    if (-not (Test-Path $installedExe)) {
        throw "Expected installed binary at $installedExe"
    }
    foreach ($doc in @("README.md", "LICENSE")) {
        $docPath = Join-Path $installDir $doc
        if (-not (Test-Path $docPath)) {
            throw "Expected installed doc at $docPath"
        }
    }

    $machinePath = [Environment]::GetEnvironmentVariable("Path", "Machine")
    if ($machinePath -notlike "*$installDir*") {
        throw "Expected Machine PATH to contain '$installDir', got: $machinePath"
    }

    $verOut = & $installedExe --version
    if ($LASTEXITCODE -ne 0 -or $verOut -notmatch "atm") {
        throw "Installed atm.exe --version failed (rc=$LASTEXITCODE, out=$verOut)"
    }
    Write-Host "==> Installed MSI binary verified: $verOut"
} finally {
    if ($installed -and (Test-Path $msiPath)) {
        Write-Host "==> Uninstalling $msiPath silently..."
        $uninstProc = Start-Process -FilePath "msiexec.exe" `
            -ArgumentList "/x `"$msiPath`" /qn /norestart /l*v `"$uninstallLog`"" `
            -Wait -PassThru
        if ($uninstProc.ExitCode -ne 0) {
            if (Test-Path $uninstallLog) {
                Get-Content $uninstallLog -Tail 40 | Out-Host
            }
            throw "msiexec uninstall failed with exit code $($uninstProc.ExitCode)"
        }
        $installedExe = Join-Path (Join-Path $env:ProgramFiles "atm") "atm.exe"
        if (Test-Path $installedExe) {
            throw "atm.exe still present after MSI uninstall: $installedExe"
        }
        Write-Host "==> MSI uninstall verified clean."
    }
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmpDir
}
