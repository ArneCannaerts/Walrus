<#
.SYNOPSIS
  Removes Walrus for the current user.

.DESCRIPTION
  Stops the host, removes the program files, the Start menu shortcut, the
  "Apps & features" entry and the start-with-Windows entry. Your settings,
  library and scenes are kept unless -RemoveData is given.

.PARAMETER RemoveData
  Also delete %APPDATA%\Walrus (settings, library) and %LOCALAPPDATA%\Walrus
  (logs, crash reports, caches).
.PARAMETER InstallDir
  Where Walrus is installed. Default: the folder of this script.
.PARAMETER NoRegistry
  Leave the registry alone (used by the tests of this script).
#>
[CmdletBinding()]
param(
    [switch]$RemoveData,
    [string]$InstallDir,
    [switch]$NoRegistry
)
$ErrorActionPreference = 'Stop'
if (-not $InstallDir) { $InstallDir = Split-Path -Parent $MyInvocation.MyCommand.Path }

$host_exe = Join-Path $InstallDir 'walrus-host.exe'
if (Test-Path $host_exe) {
    & $host_exe --quit | Out-Null
    for ($i = 0; $i -lt 50 -and (Get-Process walrus-host -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $host_exe }); $i++) {
        Start-Sleep -Milliseconds 100
    }
}
Get-Process walrus-studio, walrus-host -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$InstallDir\*" } | Stop-Process -Force

Remove-Item (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Walrus Studio.lnk') -ErrorAction SilentlyContinue
if (-not $NoRegistry) {
    Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Walrus' -Recurse -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Walrus' -ErrorAction SilentlyContinue
}

if ($RemoveData) {
    Remove-Item (Join-Path $env:APPDATA 'Walrus') -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item (Join-Path $env:LOCALAPPDATA 'Walrus') -Recurse -Force -ErrorAction SilentlyContinue
}

# This script lives in the folder it removes, so everything else goes first
# and a short-lived shell removes the rest once this process has ended.
Get-ChildItem $InstallDir -Force | Where-Object { $_.Name -ne 'uninstall.ps1' } | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
$self = Join-Path $InstallDir 'uninstall.ps1'
Start-Process cmd.exe -ArgumentList "/c ping 127.0.0.1 -n 3 >nul & del /f /q `"$self`" & rmdir `"$InstallDir`"" -WindowStyle Hidden
Write-Host 'Walrus is removed.' $(if ($RemoveData) { 'Settings and library were deleted too.' } else { 'Your settings, library and scenes were kept.' })
