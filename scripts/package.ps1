# Builds the release binaries and packages them into dist/.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts/package.ps1

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host "Building release binaries..."
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    $cargo = Get-Content "Cargo.toml" -Raw
    $version = ([regex]'"(\d+\.\d+\.\d+)"').Match($cargo).Groups[1].Value
    if (-not $version) { $version = "0.0.0" }

    $out = Join-Path $root "dist\rush-ide-$version"
    if (Test-Path $out) { Remove-Item $out -Recurse -Force }
    New-Item -ItemType Directory -Path $out | Out-Null

    Copy-Item "target\release\rush.exe" $out
    Copy-Item "target\release\rushd.exe" $out
    Copy-Item "README.md" $out
    Copy-Item "LICENSE" $out
    Copy-Item "examples\config.example.json" $out
    if (Test-Path "examples\skills") {
        Copy-Item "examples\skills" $out -Recurse
    }

    $zip = Join-Path $root "dist\rush-ide-$version-windows-x64.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    Compress-Archive -Path (Join-Path $out "*") -DestinationPath $zip

    Write-Host "Packaged: $zip"
} finally {
    Pop-Location
}
