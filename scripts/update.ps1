# Downloads and applies an unsigned Rush IDE update, verifying the SHA-256.
#
# The release layout (produced by scripts/package.ps1) is:
#   https://github.com/<repo>/releases/download/v<version>/rush-ide-<version>-windows-x64.zip
#   https://github.com/<repo>/releases/download/v<version>/rush-ide-<version>-windows-x64.zip.sha256
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/update.ps1 -Repo owner/name -Version 0.2.0
#   powershell -ExecutionPolicy Bypass -File scripts/update.ps1 -Repo owner/name -Version 0.2.0 -DryRun
#
# -DryRun downloads and verifies but does not touch the install.

param(
    [string]$Repo,
    [Parameter(Mandatory = $true)][string]$Version,
    # Override the download base (a mirror, or a local fixture server). Defaults
    # to the GitHub release URL for `-Repo`.
    [string]$BaseUrl,
    [string]$InstallDir = (Split-Path -Parent $PSScriptRoot),
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

$zipName = "rush-ide-$Version-windows-x64.zip"
if ($BaseUrl) {
    $base = $BaseUrl.TrimEnd('/')
} elseif ($Repo) {
    $base = "https://github.com/$Repo/releases/download/v$Version"
} else {
    throw "one of -Repo or -BaseUrl is required"
}
$tmp = Join-Path $env:TEMP ("rush-update-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmp | Out-Null

try {
    $zip = Join-Path $tmp $zipName
    $sum = "$zip.sha256"

    Write-Host "Downloading $base/$zipName"
    Invoke-WebRequest "$base/$zipName" -OutFile $zip
    Invoke-WebRequest "$base/$zipName.sha256" -OutFile $sum

    $expected = ((Get-Content $sum -Raw).Trim() -split '\s+')[0].ToLower()
    $actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) {
        throw "checksum mismatch: expected $expected, got $actual"
    }
    Write-Host "Checksum OK ($actual)"

    if ($DryRun) {
        Write-Host "Dry run: verified $zipName; not applying."
        return
    }

    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $payload = Get-ChildItem $tmp -Directory |
        Where-Object { $_.Name -like "rush-ide-*" } |
        Select-Object -First 1
    if (-not $payload) {
        throw "the archive did not contain a rush-ide-* folder"
    }

    if (-not (Test-Path $InstallDir)) {
        throw "install dir not found: $InstallDir"
    }
    foreach ($name in @("rush.exe", "rushd.exe")) {
        $from = Join-Path $payload.FullName $name
        if (Test-Path $from) {
            $to = Join-Path $InstallDir $name
            Write-Host "Replacing $to"
            Copy-Item -Path $from -Destination $to -Force
        }
    }
    Write-Host "Updated to $Version. Restart Rush to use it."
} finally {
    Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
