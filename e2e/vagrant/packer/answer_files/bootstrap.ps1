# First-logon bootstrap for the Packer build. Runs once from Autounattend.xml.
# It installs Parallels Tools (the guest network driver) and enables WinRM for Packer
# and Vagrant. It must not reboot: Packer starts provisioning as soon as WinRM answers.
$ErrorActionPreference = "Stop"
Start-Transcript -Path "C:\Windows\Temp\packer-bootstrap.log" -Append

# Remote sessions for a local administrator get a filtered token without this value.
New-ItemProperty -Path "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" `
    -Name "LocalAccountTokenFilterPolicy" -Value 1 -PropertyType DWord -Force | Out-Null

# The vagrant password must not expire inside a long-lived box.
Set-LocalUser -Name "vagrant" -PasswordNeverExpires $true

$ptAgent = Get-PSDrive -PSProvider FileSystem |
    ForEach-Object { Join-Path $_.Root "PTAgent.exe" } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $ptAgent) { throw "PTAgent.exe not found. Attach the Parallels Tools ISO (parallels_tools_mode = attach)." }
Write-Host "==> Installing Parallels Tools from $ptAgent..."
Start-Process -FilePath $ptAgent -ArgumentList "/install_silent" -Wait

# WSMan refuses service changes while any connection is Public. The Parallels NIC
# appears only after Parallels Tools installs its driver, so wait for it first.
Write-Host "==> Waiting for the network connection profile..."
$deadline = (Get-Date).AddMinutes(5)
while (-not (Get-NetConnectionProfile -ErrorAction SilentlyContinue)) {
    if ((Get-Date) -gt $deadline) { throw "No network connection profile appeared within 5 minutes." }
    Start-Sleep -Seconds 5
}
Get-NetConnectionProfile | Set-NetConnectionProfile -NetworkCategory Private

Write-Host "==> Enabling WinRM over HTTP with Basic and Negotiate auth..."
Enable-PSRemoting -SkipNetworkProfileCheck -Force
Set-Item -Path WSMan:\localhost\Service\AllowUnencrypted -Value $true
Set-Item -Path WSMan:\localhost\Service\Auth\Basic -Value $true
Set-Item -Path WSMan:\localhost\MaxTimeoutms -Value 1800000
Set-Service -Name WinRM -StartupType Automatic

# Open 5985 on every network profile; the guest NIC can come up as Public.
Get-NetFirewallRule -Name "WINRM-HTTP-In-TCP*" -ErrorAction SilentlyContinue | Remove-NetFirewallRule
New-NetFirewallRule -Name "WINRM-HTTP-In-TCP-Any" -DisplayName "WinRM HTTP (Packer/Vagrant)" `
    -Enabled True -Direction Inbound -Protocol TCP -LocalPort 5985 -Action Allow -Profile Any | Out-Null

Stop-Transcript
