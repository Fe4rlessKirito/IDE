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
    [int]$IdleMb = 300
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
    for ($i = 1; $i -le 3; $i++) {
        $warmRuns += @(Launch-Measure -ConfigDir $warmDir)[-1]
    }
    $warmTimes = @()
    $warmMb = -1
    foreach ($run in $warmRuns) {
        if ($null -ne $run.Ms) { $warmTimes += [int]$run.Ms }
        if ($run.MB -gt $warmMb) { $warmMb = [int]$run.MB }
    }
    $warmTimes = @($warmTimes | Sort-Object)
    $warmMedian = if ($warmTimes.Count -gt 0) { [int]$warmTimes[[int]($warmTimes.Count / 2)] } else { $null }

    Write-Host ""
    Write-Host "Release gates (§3):"
    Write-Host ("  startup cold: {0} ms  (budget {1} ms)" -f $cold.Ms, $ColdMs)
    Write-Host ("  startup warm: {0} ms  (budget {1} ms)  runs: {2}" -f $warmMedian, $WarmMs, ($warmTimes -join ', '))
    Write-Host ("  idle memory:  {0} MB  (budget {1} MB)" -f $warmMb, $IdleMb)

    $failures = @()
    if ($null -eq $cold.Ms) { $failures += "cold startup time was not recorded" }
    elseif ($cold.Ms -gt $ColdMs) { $failures += "cold startup $($cold.Ms) ms > $ColdMs ms" }
    if ($null -eq $warmMedian) { $failures += "warm startup time was not recorded" }
    elseif ($warmMedian -gt $WarmMs) { $failures += "warm startup median $warmMedian ms > $WarmMs ms" }
    if ($warmMb -lt 0) { $failures += "process exited before the memory sample" }
    elseif ($warmMb -gt $IdleMb) { $failures += "idle memory $warmMb MB > $IdleMb MB" }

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
