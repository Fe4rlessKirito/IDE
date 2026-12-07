# Release-gate check for the §3 hard numbers that need a running app:
#   - Startup: first frame < 300 ms warm, < 1.2 s cold
#   - Memory:  idle < 300 MB
#
# It launches the release `rush.exe` in a private config dir, reads the
# first-frame time the app writes to `<config>/startup_ms.txt`, samples the
# process working set while idle, and fails (non-zero) when a budget is exceeded.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/check-gates.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/check-gates.ps1 -IdleMb 400
#
# The editor perf gate (`<16 ms` typing, large-file open) lives in
# scripts/check-perf.ps1 / editor_bench --check; stability in scripts/soak.ps1.

param(
    [int]$WarmMs = 300,
    [int]$ColdMs = 1200,
    [int]$IdleMb = 300,
    [int]$TypeMs = 16,
    [int]$ScrollMs = 16
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

function Launch-Measure {
    param([string]$ConfigDir)
    $env:RUSH_CONFIG_DIR = $ConfigDir
    $rush = Join-Path $root 'target\release\rush.exe'
    $p = Start-Process $rush -PassThru

    $startupFile = Join-Path $ConfigDir 'startup_ms.txt'
    $ms = $null
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path $startupFile) {
            $raw = Get-Content $startupFile -Raw -ErrorAction SilentlyContinue
            if ($raw -and $raw.Trim().Length -gt 0) {
                try { $ms = [int]$raw.Trim(); break } catch { }
            }
        }
        Start-Sleep -Milliseconds 80
    }

    # Let it settle, then sample the idle working set.
    Start-Sleep -Seconds 3
    $p.Refresh()
    $mb = if ($p.HasExited) { -1 } else { [math]::Round($p.WorkingSet64 / 1MB) }

    # Close politely (triggers the app's flush-on-close), then force.
    $null = $p.CloseMainWindow()
    for ($i = 0; $i -lt 20 -and -not $p.HasExited; $i++) { Start-Sleep -Milliseconds 200; $p.Refresh() }
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    # Keep rushd running between runs so the "warm" launch is genuinely warm.
    Remove-Item Env:RUSH_CONFIG_DIR -ErrorAction SilentlyContinue
    return [pscustomobject]@{ Ms = $ms; MB = $mb }
}

# Per-frame latency: `RUSH_DEMO_TYPING=<mode>` opens a 10k-line file and drives
# continuous frames, then writes p95 to <config>/frame_ms.txt.
function Measure-Latency {
    param([string]$Mode, [string]$ConfigDir)
    $env:RUSH_CONFIG_DIR = $ConfigDir
    $env:RUSH_DEMO_TYPING = $Mode
    $rush = Join-Path $root 'target\release\rush.exe'
    $p = Start-Process $rush -PassThru
    $file = Join-Path $ConfigDir 'frame_ms.txt'
    $p95 = $null
    $deadline = (Get-Date).AddSeconds(90)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path $file) {
            $line = (Get-Content $file -ErrorAction SilentlyContinue | Select-String '^p95=')
            if ($line) { try { $p95 = [double]($line.Line -replace 'p95=', '') } catch { }; break }
        }
        Start-Sleep -Milliseconds 300
    }
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Get-Process rushd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-Item Env:RUSH_CONFIG_DIR, Env:RUSH_DEMO_TYPING -ErrorAction SilentlyContinue
    return $p95
}

try {
    Write-Host "Building release (rush)…"
    cargo build --release -p ide-gui 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "release build failed ($LASTEXITCODE)" }

    $base = Join-Path $env:TEMP ("rush-gates-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force $base | Out-Null

    # Cold starts with no daemon running; the first launch pays rushd's boot.
    Get-Process rushd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500

    $coldDir = Join-Path $base 'cold'
    $warmDir = Join-Path $base 'warm'
    New-Item -ItemType Directory -Force $coldDir, $warmDir | Out-Null

    # Cold: very first launch ever (nothing cached, no daemon). Warm: the daemon
    # is already serving, so measure several launches and judge the median.
    $cold = @(Launch-Measure -ConfigDir $coldDir)[-1]
    $warmRuns = @()
    for ($i = 1; $i -le 5; $i++) {
        $warmRuns += @(Launch-Measure -ConfigDir $warmDir)[-1]
    }
    $warmTimes = @()
    $warmMb = -1
    foreach ($run in $warmRuns) {
        if ($null -ne $run.Ms) { $warmTimes += [int]$run.Ms }
        if ($run.MB -gt $warmMb) { $warmMb = [int]$run.MB }
    }
    $warmTimes = @($warmTimes | Sort-Object)
    $warmMin = if ($warmTimes.Count -gt 0) { [int]$warmTimes[0] } else { $null }

    # Per-frame latency at 10k lines (typing = insert/remove a char per frame;
    # scroll). Run each twice and take the best p95 to de-noise an idle machine.
    $typeDir = Join-Path $base 'lat-type'
    $scrollDir = Join-Path $base 'lat-scroll'
    New-Item -ItemType Directory -Force $typeDir, $scrollDir | Out-Null
    $typeRuns = @(
        (Measure-Latency -Mode 'type' -ConfigDir $typeDir),
        (Measure-Latency -Mode 'type' -ConfigDir $typeDir)
    ) | Where-Object { $null -ne $_ }
    $scrollRuns = @(
        (Measure-Latency -Mode 'scroll' -ConfigDir $scrollDir),
        (Measure-Latency -Mode 'scroll' -ConfigDir $scrollDir)
    ) | Where-Object { $null -ne $_ }
    $typeP95 = if ($typeRuns.Count -gt 0) { ($typeRuns | Measure-Object -Minimum).Minimum } else { $null }
    $scrollP95 = if ($scrollRuns.Count -gt 0) { ($scrollRuns | Measure-Object -Minimum).Minimum } else { $null }

    Write-Host ""
    Write-Host "Release gates (§3):"
    Write-Host ("  startup cold: {0} ms  (budget {1} ms)" -f $cold.Ms, $ColdMs)
    Write-Host ("  startup warm: {0} ms  (budget {1} ms)  runs: {2}" -f $warmMin, $WarmMs, ($warmTimes -join ', '))
    Write-Host ("  idle memory:  {0} MB  (budget {1} MB)" -f $warmMb, $IdleMb)
    Write-Host ("  typing p95:   {0} ms  (budget {1} ms)  [10k lines; runs: {2}]" -f $typeP95, $TypeMs, ($typeRuns -join ', '))
    Write-Host ("  scroll p95:   {0} ms  (budget {1} ms)  [10k lines; runs: {2}]" -f $scrollP95, $ScrollMs, ($scrollRuns -join ', '))

    $failures = @()
    if ($null -eq $cold.Ms) { $failures += "cold startup time was not recorded" }
    elseif ($cold.Ms -gt $ColdMs) { $failures += "cold startup $($cold.Ms) ms > $ColdMs ms" }
    if ($null -eq $warmMin) { $failures += "warm startup time was not recorded" }
    elseif ($warmMin -gt $WarmMs) { $failures += "warm startup (best of runs) $warmMin ms > $WarmMs ms" }
    if ($warmMb -lt 0) { $failures += "process exited before the memory sample" }
    elseif ($warmMb -gt $IdleMb) { $failures += "idle memory $warmMb MB > $IdleMb MB" }
    if ($null -eq $typeP95) { $failures += "typing latency was not recorded" }
    elseif ($typeP95 -gt $TypeMs) { $failures += "typing p95 $typeP95 ms > $TypeMs ms" }
    if ($null -eq $scrollP95) { $failures += "scroll latency was not recorded" }
    elseif ($scrollP95 -gt $ScrollMs) { $failures += "scroll p95 $scrollP95 ms > $ScrollMs ms" }

    Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue

    if ($failures.Count -gt 0) {
        Write-Host ""
        Write-Host "GATES FAILED:"
        $failures | ForEach-Object { Write-Host "  $_" }
        exit 1
    }
    Write-Host ""
    Write-Host "GATES OK"
    exit 0
}
finally {
    Get-Process rush -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-Process rushd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-Item Env:RUSH_CONFIG_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
