<#
.SYNOPSIS
  Builds the release programs and makes dist\Walrus-<version>-windows-x64.zip.

.DESCRIPTION
  The zip holds walrus-host.exe, walrus-studio.exe, install.ps1, uninstall.ps1,
  an "Install Walrus.cmd" that runs the installer without changing the
  PowerShell execution policy for the machine, the README and the licences.
  Unzip and double-click "Install Walrus.cmd". Needs Rust (cargo).

.PARAMETER NoBuild
  Use the programs already in target\release.
#>
[CmdletBinding()]
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    if (-not $NoBuild) {
        cargo build --release -p walrus-host -p walrus-studio
        if ($LASTEXITCODE -ne 0) { throw 'the build failed' }
    }
    $version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    $name = "Walrus-$version-windows-x64"
    $stage = Join-Path $root "dist\$name"
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $stage | Out-Null
    foreach ($f in 'walrus-host.exe', 'walrus-studio.exe') {
        Copy-Item (Join-Path $root "target\release\$f") $stage
    }
    foreach ($f in 'install.ps1', 'uninstall.ps1') { Copy-Item (Join-Path $PSScriptRoot $f) $stage }
    foreach ($f in 'README.md', 'LICENSE-MIT', 'LICENSE-APACHE') {
        if (Test-Path (Join-Path $root $f)) { Copy-Item (Join-Path $root $f) $stage }
    }
    Set-Content -Path (Join-Path $stage 'version.txt') -Value $version -Encoding ascii
    Set-Content -Path (Join-Path $stage 'Install Walrus.cmd') -Encoding ascii -Value @'
@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
pause
'@
    $zip = Join-Path $root "dist\$name.zip"
    Remove-Item $zip -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    Set-Content -Path "$zip.sha256" -Value "$hash  $name.zip" -Encoding ascii
    Write-Host "$zip"
    Write-Host "sha256 $hash"
}
finally { Pop-Location }
