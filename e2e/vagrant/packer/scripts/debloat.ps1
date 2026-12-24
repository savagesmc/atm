# Remove consumer apps and background services that a headless dev/test VM does not need.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

# Store apps to keep. winget (DesktopAppInstaller) and its framework packages stay so
# the box can still install software. Everything else provisioned is removed.
$keepAppxPattern = '^Microsoft\.(DesktopAppInstaller|WindowsStore|StorePurchaseApp|WindowsTerminal|SecHealthUI|' +
    'ApplicationCompatibilityEnhancements|' +
    'VCLibs|UI\.Xaml|NET\.Native|WindowsAppRuntime|Windows\.Photos|WindowsNotepad|Paint|WindowsCalculator|' +
    'HEIFImageExtension|VP9VideoExtensions|WebpImageExtension|WebMediaExtensions|AV1VideoExtension|RawImageExtension)'

function Remove-ProvisionedApps {
    $targets = Get-AppxProvisionedPackage -Online | Where-Object { $_.DisplayName -notmatch $keepAppxPattern }
    foreach ($pkg in $targets) {
        Write-Host "    removing provisioned $($pkg.DisplayName)"
        try {
            Remove-AppxProvisionedPackage -Online -PackageName $pkg.PackageName -AllUsers | Out-Null
        } catch {
            Write-Warning "    could not remove provisioned $($pkg.DisplayName): $($_.Exception.Message)"
        }
    }
}

function Remove-InstalledApps {
    $targets = Get-AppxPackage -AllUsers |
        Where-Object { -not $_.NonRemovable -and $_.SignatureKind -eq "Store" -and $_.Name -notmatch $keepAppxPattern }
    foreach ($pkg in $targets) {
        Write-Host "    removing installed $($pkg.Name)"
        try {
            Remove-AppxPackage -Package $pkg.PackageFullName -AllUsers
        } catch {
            Write-Warning "    could not remove $($pkg.Name): $($_.Exception.Message)"
        }
    }
}

function Set-RegistryDword {
    param([string]$Path, [string]$Name, [int]$Value)
    if (-not (Test-Path $Path)) { New-Item -Path $Path -Force | Out-Null }
    New-ItemProperty -Path $Path -Name $Name -Value $Value -PropertyType DWord -Force | Out-Null
}

Write-Host "==> Removing bundled Store apps..."
Remove-ProvisionedApps
Remove-InstalledApps

Write-Host "==> Removing OneDrive..."
Get-Process OneDrive -ErrorAction SilentlyContinue | Stop-Process -Force
$oneDriveSetup = Get-ChildItem "C:\Windows\System32\OneDriveSetup.exe", "C:\Windows\SysWOW64\OneDriveSetup.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($oneDriveSetup) {
    Start-Process -FilePath $oneDriveSetup.FullName -ArgumentList "/uninstall" -Wait
}
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\OneDrive" "DisableFileSyncNGSC" 1

Write-Host "==> Disabling consumer features, Copilot, widgets, and tips..."
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent" "DisableWindowsConsumerFeatures" 1
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent" "DisableSoftLanding" 1
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsCopilot" "TurnOffWindowsCopilot" 1
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Dsh" "AllowNewsAndInterests" 0
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\DataCollection" "AllowTelemetry" 1

Write-Host "==> Preventing automatic Windows Update reboots during test runs..."
# AUOptions 2 = notify before download. Run Windows Update manually when the box is rebuilt.
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU" "AUOptions" 2
Set-RegistryDword "HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU" "NoAutoRebootWithLoggedOnUsers" 1

Write-Host "==> Disabling hibernation and search indexing..."
& powercfg.exe /hibernate off
& powercfg.exe /change standby-timeout-ac 0
& powercfg.exe /change monitor-timeout-ac 0
Stop-Service -Name WSearch -Force -ErrorAction SilentlyContinue
Set-Service -Name WSearch -StartupType Disabled

Write-Host "==> Excluding build and workspace paths from Defender real-time scanning..."
foreach ($path in @(
    "C:\workspace",
    "C:\atm-e2e-venv",
    (Join-Path $env:USERPROFILE ".cargo"),
    (Join-Path $env:USERPROFILE ".rustup"),
    (Join-Path $env:USERPROFILE ".nuget"),
    (Join-Path $env:USERPROFILE ".dotnet")
)) {
    Add-MpPreference -ExclusionPath $path
}
foreach ($process in @("cargo.exe", "rustc.exe", "link.exe", "cl.exe", "dotnet.exe", "msbuild.exe")) {
    Add-MpPreference -ExclusionProcess $process
}

Write-Host "==> Debloat complete."
