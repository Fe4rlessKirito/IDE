# Stability soak for Rush IDE (a v1.0 gate).
#
# Repeats, until the time budget runs out:
#   1. the editor storage benchmark with the perf gate (`--check`), and
#   2. a headless GUI launch under a rotating `RUSH_DEMO*` flag, kept alive for a
#      few seconds,
# and asserts neither writes a crash dump (`<config>/crashes/crash-*.log`) and
# that the process stays alive for the whole window. Any failure (non-zero exit,
# early death, or a new crash dump) is counted and reported; the script exits
# non-zero if anything failed.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/soak.ps1                 # 30 minutes
#   powershell -ExecutionPolicy Bypass -File scripts/soak.ps1 -Minutes 1      # quick sanity
#
# `-Minutes` is the wall-clock budget; `-IterationSeconds` is how long each GUI
# launch is kept alive (default 6).

param(
    [double]$Minutes = 30,
    [int]$IterationSeconds = 6
)

# Native commands (cargo) write progress to stderr, which PowerShell reports as a
# non-terminating NativeCommandError under `Stop`; drive failures off exit codes.
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

# A private config dir so crash dumps are easy to count and never touch the
# user's real one.
$configDir = Join-Path $env:TEMP ("rush-soak-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $configDir | Out-Null
$crashes = Join-Path $configDir 'crashes'
$env:RUSH_CONFIG_DIR = $configDir

$failureLines = @()
$iterations = 0
$crashesFound = 0

function Get-CrashCount {
    if (-not (Test-Path $crashes)) { return 0 }
    @(Get-ChildItem $crashes -Filter 'crash-*.log' -ErrorAction SilentlyContinue).Count
}

try {
    Write-Host "Building release binaries (bench + GUI)…"
    cargo build --release -p ide-editor --example editor_bench 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "editor_bench build failed ($LASTEXITCODE)" }
    cargo build --release -p ide-gui 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "ide-gui build failed ($LASTEXITCODE)" }

    $bench = Join-Path $root 'target\release\examples\editor_bench.exe'
    $gui = Join-Path $root 'target\release\rush.exe'
    foreach ($exe in @($bench, $gui)) {
        if (-not (Test-Path $exe)) { throw "missing binary: $exe" }
    }

    # Rotating demo seeds: distinct surfaces each iteration.
    $flags = @(
        'RUSH_DEMO',
        'RUSH_DEMO_FILES',
        'RUSH_DEMO_MINIMAP',
        'RUSH_DEMO_PROBLEMS',
        'RUSH_DEMO_SETTINGS',
        'RUSH_DEMO_MODEL',
        'RUSH_DEMO_MANYTABS',
        'RUSH_DEMO_SEARCH',
        'RUSH_DEMO_HOME',
        'RUSH_DEMO_PLAN',
        'RUSH_DEMO_LARGE'
    )

    $deadline = (Get-Date).AddMinutes($Minutes)
    Write-Host ("Soaking for {0} minute(s); each GUI launch kept alive {1}s…" -f $Minutes, $IterationSeconds)

    while ((Get-Date) -lt $deadline) {
        $iterations++
        $flag = $flags[($iterations - 1) % $flags.Count]
        $before = Get-CrashCount

        # 1. Perf-gated editor benchmark.
        & $bench --check *> $null
        if ($LASTEXITCODE -ne 0) {
            $failureLines += "iteration ${iterations}: editor bench --check failed ($LASTEXITCODE)"
        }

        # 2. Headless GUI launch.
        Get-ChildItem Env: | Where-Object { $_.Name -like 'RUSH_DEMO*' } | Remove-Item -ErrorAction SilentlyContinue
        Set-Item -Path "Env:$flag" -Value '1'
        $p = Start-Process $gui -PassThru -RedirectStandardOutput (Join-Path $configDir 'soak.out') -RedirectStandardError (Join-Path $configDir 'soak.err')
        Start-Sleep -Seconds $IterationSeconds
        $p.Refresh()
        if ($p.HasExited) {
            $failureLines += "iteration ${iterations}: ${flag} exited early (code $($p.ExitCode))"
        }
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Get-Process rushd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

        $after = Get-CrashCount
        if ($after -gt $before) {
            $crashesFound += ($after - $before)
            $failureLines += "iteration ${iterations}: crash dump written (${flag})"
        }
    }
}
finally {
    Get-Process rush -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-Process rushd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-ChildItem Env: | Where-Object { $_.Name -like 'RUSH_DEMO*' } | Remove-Item -ErrorAction SilentlyContinue
    Remove-Item Env:RUSH_CONFIG_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $configDir -ErrorAction SilentlyContinue
    Pop-Location
}

Write-Host ""
Write-Host ("Soak done: {0} iterations, {1} crash dump(s)." -f $iterations, $crashesFound)
if ($failureLines.Count -gt 0) {
    Write-Host "FAILURES:"
    $failureLines | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "SOAK OK"
exit 0
