<#
Measures the running cost of walrus-host with one scene: memory, threads,
processor time and how many frames it draws, over a period.

  powershell -ExecutionPolicy Bypass -File tools\measure-host.ps1 -Scene C:\path\scene.json [-Seconds 60] [-Exe path\to\walrus-host.exe]

The host draws only while the displays are on and the session is unlocked, so
run this at a desktop in use. Windows covering the wallpaper pause animation;
the script passes --ignore-occlusion so the cost is the worst case (nothing
covering the wallpaper). Settings are written to a temporary file; your own
settings are not touched. If a host is already running, quit it first.
#>
param(
    [Parameter(Mandatory)][string]$Scene,
    [int]$Seconds = 60,
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\walrus-host.exe')
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$Scene = (Resolve-Path $Scene).Path
$cfg = Join-Path $env:TEMP 'walrus-measure.toml'
"format_version = 1`n[wallpaper]`nscene = '$Scene'" | Set-Content -Encoding utf8 $cfg

$log = Join-Path $env:LOCALAPPDATA 'Walrus\logs\host.log'
$p = Start-Process $Exe -ArgumentList @('--config', $cfg, '--log-level', 'info,walrus_host=trace', '--ignore-occlusion') -PassThru -WindowStyle Hidden
try {
    Start-Sleep 10   # fonts, first frame
    $p.Refresh(); $cpu0 = $p.TotalProcessorTime.TotalSeconds
    $drawn0 = (Select-String -Path $log -Pattern ' drew ' -ErrorAction SilentlyContinue | Measure-Object).Count
    Start-Sleep $Seconds
    $p.Refresh(); $cpu1 = $p.TotalProcessorTime.TotalSeconds
    $drawn1 = (Select-String -Path $log -Pattern ' drew ' -ErrorAction SilentlyContinue | Measure-Object).Count
    $cpu = $cpu1 - $cpu0
    $frames = $drawn1 - $drawn0
    [pscustomobject]@{
        WorkingSetMB = [math]::Round($p.WorkingSet64 / 1MB, 1)
        PrivateMB    = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
        Threads      = $p.Threads.Count
        CpuSeconds   = [math]::Round($cpu, 3)
        CpuPercentOfOneCore = [math]::Round(100 * $cpu / $Seconds, 3)
        FramesDrawn  = $frames
        FramesPerSecond = [math]::Round($frames / $Seconds, 2)
    } | Format-List
    if ($frames -eq 0 -and $cpu -lt 0.001) {
        Write-Warning 'Nothing was drawn. Are the displays on and the session unlocked? Check host.log for "power event: DisplayOff".'
    }
} finally {
    & $Exe --quit | Out-Null
}
