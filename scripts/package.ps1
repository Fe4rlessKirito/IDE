# Builds the release binaries and packages them into dist/.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/package.ps1
#
# Writes a portable dist/rush-ide-<version>/ plus a .zip and a .zip.sha256
# (SHA256SUMS.txt lists the payload). If makensis.exe is on PATH, an NSIS
# installer is also built from installer/rush.nsi. Binaries are shipped
# unsigned; signing was removed (see docs/PACKAGING.md).

param()

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host "Building release binaries..."
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    $cargo = Get-Content "Cargo.toml" -Raw
    $section = ([regex]'(?s)\[workspace\.package\](.*?)(\n\[|\z)').Match($cargo)
    $version = if ($section.Success) {
        ([regex]'version\s*=\s*"([^"]+)"').Match($section.Groups[1].Value).Groups[1].Value
    } else { "" }
    if (-not $version) { $version = "0.0.0" }

    $out = Join-Path $root "dist\rush-ide-$version"
    if (Test-Path $out) { Remove-Item $out -Recurse -Force }
    New-Item -ItemType Directory -Path $out | Out-Null

    Copy-Item "target\release\rush.exe" $out
    Copy-Item "target\release\rushd.exe" $out
    Copy-Item "README.md" $out
    Copy-Item "LICENSE" $out
    if (Test-Path "examples\config.example.json") {
        Copy-Item "examples\config.example.json" $out
    }
    if (Test-Path "examples\skills") {
        Copy-Item "examples\skills" $out -Recurse
    }

    # SHA-256 of every payload file, for release verification.
    $sums = Join-Path $out "SHA256SUMS.txt"
    Get-ChildItem -Path $out -File |
        Where-Object { $_.Name -ne "SHA256SUMS.txt" } |
        Sort-Object Name |
        ForEach-Object {
            $hash = (Get-FileHash -Path $_.FullName -Algorithm SHA256).Hash.ToLower()
            "$hash  $($_.Name)"
        } | Set-Content -Path $sums -Encoding ascii

    $zip = Join-Path $root "dist\rush-ide-$version-windows-x64.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    # Include the rush-ide-<version>/ folder itself (not just its contents) so
    # update.ps1 can find the top-level payload folder after extracting.
    Compress-Archive -Path $out -DestinationPath $zip
    $zipHash = (Get-FileHash -Path $zip -Algorithm SHA256).Hash.ToLower()
    "$zipHash  $(Split-Path -Leaf $zip)" |
        Set-Content -Path "$zip.sha256" -Encoding ascii

    Write-Host "Packaged: $zip"
    Write-Host "Checksum: $zip.sha256"

    $makensis = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($makensis) {
        Write-Host "Building NSIS installer..."
        & $makensis.Source "/DAPPVERSION=$version" (Join-Path $root "installer\rush.nsi")
        if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
        Write-Host "Installer: dist\rush-ide-$version-setup.exe"
    } else {
        Write-Host "makensis.exe not found; skipped the NSIS installer." -ForegroundColor Yellow
    }
} finally {
    Pop-Location
}