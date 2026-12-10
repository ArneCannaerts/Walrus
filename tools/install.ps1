<#
.SYNOPSIS
  Installs Walrus for the current user. No administrator rights needed.

.DESCRIPTION
  Copies walrus-host.exe and walrus-studio.exe (and this script's sibling,
  uninstall.ps1) to %LOCALAPPDATA%\Programs\Walrus, adds a Start menu shortcut
  for the studio, registers the program under "Apps & features" and, if asked,
  starts the host when you sign in. Run it again to update: settings, library
  and scenes are never touched.

.PARAMETER InstallDir
  Where to install. Default: %LOCALAPPDATA%\Programs\Walrus.
.PARAMETER Autostart
  Start the host when you sign in.
.PARAMETER NoShortcuts
  Do not create the Start menu shortcut.
.PARAMETER NoRegistry
  Do not register under "Apps & features" (used by the tests of this script).
.PARAMETER SourceDir
  Where the files to install are. Default: the folder of this script.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\Walrus'),
    [switch]$Autostart,
    [switch]$NoShortcuts,
    [switch]$NoRegistry,
    [string]$SourceDir
)
$ErrorActionPreference = 'Stop'
if (-not $SourceDir) { $SourceDir = Split-Path -Parent $MyInvocation.MyCommand.Path }

$files = 'walrus-host.exe', 'walrus-studio.exe', 'uninstall.ps1'
foreach ($f in $files) {
    if (-not (Test-Path (Join-Path $SourceDir $f))) { throw "$f was not found in $SourceDir" }
}
$versionFile = Join-Path $SourceDir 'version.txt'
$version = if (Test-Path $versionFile) { (Get-Content $versionFile -Raw).Trim() } else { '0.0.0' }

# A running host keeps its exe locked; ask it to quit and wait for it.
$installedHost = Join-Path $InstallDir 'walrus-host.exe'
if (Test-Path $installedHost) {
    & $installedHost --quit | Out-Null
    for ($i = 0; $i -lt 50 -and (Get-Process walrus-host -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installedHost }); $i++) {
        Start-Sleep -Milliseconds 100
    }
}
Get-Process walrus-studio -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $InstallDir 'walrus-studio.exe') } | ForEach-Object {
    throw 'Walrus Studio is open. Close it and run the installer again.'
}

New-Item -ItemType Directory -Force $InstallDir | Out-Null
foreach ($f in $files) { Copy-Item (Join-Path $SourceDir $f) (Join-Path $InstallDir $f) -Force }
foreach ($f in 'README.md', 'LICENSE-MIT', 'LICENSE-APACHE') {
    if (Test-Path (Join-Path $SourceDir $f)) { Copy-Item (Join-Path $SourceDir $f) $InstallDir -Force }
}
Set-Content -Path (Join-Path $InstallDir 'version.txt') -Value $version -Encoding ascii

if (-not $NoShortcuts) {
    $menu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut((Join-Path $menu 'Walrus Studio.lnk'))
    $link.TargetPath = Join-Path $InstallDir 'walrus-studio.exe'
    $link.WorkingDirectory = $InstallDir
    $link.Description = 'Make and manage live wallpapers'
    $link.Save()
}

if (-not $NoRegistry) {
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Walrus'
    New-Item -Path $key -Force | Out-Null
    $uninstall = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$(Join-Path $InstallDir 'uninstall.ps1')`""
    $values = @{
        DisplayName     = 'Walrus'
        DisplayVersion  = $version
        Publisher       = 'Walrus'
        InstallLocation = $InstallDir
        DisplayIcon     = (Join-Path $InstallDir 'walrus-studio.exe')
        UninstallString = $uninstall
    }
    foreach ($name in $values.Keys) { Set-ItemProperty -Path $key -Name $name -Value $values[$name] }
    Set-ItemProperty -Path $key -Name NoModify -Value 1 -Type DWord
    Set-ItemProperty -Path $key -Name NoRepair -Value 1 -Type DWord
}

if ($Autostart) {
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    Set-ItemProperty -Path $run -Name 'Walrus' -Value "`"$installedHost`""
}

Write-Host "Walrus $version is installed in $InstallDir"
Write-Host 'Open "Walrus Studio" from the Start menu. The host (the part that shows the wallpaper) is started from there.'
