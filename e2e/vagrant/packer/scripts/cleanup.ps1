# Shrink the image before export: drop superseded components, caches, and temp files,
# then TRIM free space so prl_disk_tool compaction can release it on the host.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

function Invoke-Checked {
    param([string]$FilePath, [string[]]$ArgumentList)
    & $FilePath @ArgumentList
    if ($LASTEXITCODE -ne 0) { throw "$FilePath $($ArgumentList -join ' ') failed with exit code $LASTEXITCODE" }
}

function Clear-Directory {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return }
    # Packer keeps its own packer-* helper scripts in the temp directories during the build.
    Get-ChildItem -LiteralPath $Path -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -notlike "packer-*" } |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "==> Removing superseded Windows components (DISM /ResetBase)..."
Invoke-Checked "dism.exe" @("/Online", "/Cleanup-Image", "/StartComponentCleanup", "/ResetBase", "/NoRestart")

Write-Host "==> Clearing Windows Update download cache..."
Stop-Service -Name wuauserv, bits -Force -ErrorAction SilentlyContinue
Clear-Directory "C:\Windows\SoftwareDistribution\Download"
Start-Service -Name wuauserv, bits -ErrorAction SilentlyContinue

Write-Host "==> Clearing temp files, logs, and package caches..."
foreach ($dir in @(
    "C:\Windows\Temp",
    $env:TEMP,
    "C:\Windows\Logs\CBS",
    "C:\Windows\LiveKernelReports",
    (Join-Path $env:LOCALAPPDATA "pip\Cache"),
    (Join-Path $env:USERPROFILE ".cargo\registry\cache"),
    (Join-Path $env:USERPROFILE ".nuget\packages")
)) {
    Clear-Directory $dir
}
Clear-RecycleBin -Force -ErrorAction SilentlyContinue

Write-Host "==> Sending TRIM for free space on C:..."
Optimize-Volume -DriveLetter C -ReTrim

Write-Host "==> Cleanup complete."
Get-PSDrive C | ForEach-Object { "{0:N1} GB used, {1:N1} GB free" -f ($_.Used / 1GB), ($_.Free / 1GB) }
