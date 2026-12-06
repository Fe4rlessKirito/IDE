# Runs the editor storage benchmark with the perf gate enabled.
# Fails (non-zero exit) when a budget in examples/editor_bench.rs is exceeded.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/check-perf.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo run --release -p ide-editor --example editor_bench -- --check
} finally {
    Pop-Location
}
