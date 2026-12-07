# End-to-end self-test for scripts/update.ps1 without touching GitHub.
#
# Serves the already-built dist/ over a local HTTP server (python -m http.server),
# then runs update.ps1 against it to verify:
#   1. a good download verifies its SHA-256 (DryRun leaves the install untouched),
#   2. a real run replaces rush.exe / rushd.exe with the released binaries,
#   3. a tampered checksum is rejected (the update fails).
#
# Prereq: run scripts/package.ps1 first so dist/ has the zip + .sha256.
#   powershell -ExecutionPolicy Bypass -File scripts/update-selftest.ps1

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

$failures = @()
function Step($msg) { Write-Host "== $msg" }

$cargo = Get-Content "Cargo.toml" -Raw
$version = ([regex]'"(\d+\.\d+\.\d+)"').Match($cargo).Groups[1].Value
if (-not $version) { $version = "0.0.0" }
$zipName = "rush-ide-$version-windows-x64.zip"
$sumName = "$zipName.sha256"
if (-not (Test-Path "dist\$zipName")) { throw "missing dist\$zipName - run scripts/package.ps1 first" }
if (-not (Test-Path "dist\$sumName")) { throw "missing dist\$sumName - run scripts/package.ps1 first" }

function Start-FixtureServer([string]$Dir) {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start(); $port = $listener.LocalEndpoint.Port; $listener.Stop()
    $proc = Start-Process python -ArgumentList @('-m', 'http.server', "$port", '--bind', '127.0.0.1', '--directory', $Dir) -PassThru -WindowStyle Hidden
    # Wait until it answers.
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline) {
        try { $null = Invoke-WebRequest "http://127.0.0.1:$port/$zipName" -Method Head -TimeoutSec 2; break } catch { Start-Sleep -Milliseconds 250 }
    }
    return [pscustomobject]@{ Port = $port; Proc = $proc }
}

function Run-Update([string]$BaseUrl, [string]$InstallDir, [switch]$DryRun, [string]$Ver) {
    if (-not $Ver) { $Ver = $version }
    $argv = @('-ExecutionPolicy', 'Bypass', '-File', 'scripts/update.ps1', '-BaseUrl', $BaseUrl, '-Version', $Ver, '-InstallDir', $InstallDir)
    if ($DryRun) { $argv += '-DryRun' }
    $out = & powershell @argv 2>&1 | Out-String
    return [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out }
}

$good = $null; $bad = $null; $srv = $null
$work = Join-Path $env:TEMP ("rush-update-selftest-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null
try {
    $install = Join-Path $work 'install'
    New-Item -ItemType Directory -Force $install | Out-Null
    "old-rush" | Set-Content (Join-Path $install 'rush.exe')
    "old-rushd" | Set-Content (Join-Path $install 'rushd.exe')

    Step "serving dist/ locally"
    $good = Start-FixtureServer (Join-Path $root 'dist')
    $base = "http://127.0.0.1:$($good.Port)"
    Write-Host "   $base"

    Step "DryRun verifies the checksum and does not touch the install"
    $r = Run-Update -BaseUrl $base -InstallDir $install -DryRun
    Write-Host $r.Out
    if ($r.Code -ne 0) { $failures += "DryRun exited $($r.Code)" }
    if ($r.Out -notmatch 'Checksum OK') { $failures += "DryRun did not report Checksum OK" }
    if ((Get-Content (Join-Path $install 'rush.exe') -Raw).Trim() -ne 'old-rush') { $failures += "DryRun modified rush.exe" }

    Step "real run replaces rush.exe and rushd.exe"
    $r = Run-Update -BaseUrl $base -InstallDir $install
    Write-Host $r.Out
    if ($r.Code -ne 0) { $failures += "update exited $($r.Code)" }
    $want = (Get-FileHash (Join-Path $root "dist\rush-ide-$version\rush.exe") -Algorithm SHA256).Hash
    $got = (Get-FileHash (Join-Path $install 'rush.exe') -Algorithm SHA256).Hash
    if ($want -ne $got) { $failures += "rush.exe was not replaced with the released binary" }
    $wantd = (Get-FileHash (Join-Path $root "dist\rush-ide-$version\rushd.exe") -Algorithm SHA256).Hash
    $gotd = (Get-FileHash (Join-Path $install 'rushd.exe') -Algorithm SHA256).Hash
    if ($wantd -ne $gotd) { $failures += "rushd.exe was not replaced with the released binary" }

    Step "tampered checksum is rejected"
    $badDir = Join-Path $work 'bad'
    New-Item -ItemType Directory -Force $badDir | Out-Null
    Copy-Item "dist\$zipName" $badDir
    ("0" * 64) + "  $zipName" | Set-Content (Join-Path $badDir $sumName) -Encoding ascii
    $bad = Start-FixtureServer $badDir
    $r = Run-Update -BaseUrl "http://127.0.0.1:$($bad.Port)" -InstallDir $install
    Write-Host $r.Out
    if ($r.Code -eq 0) { $failures += "tampered checksum was accepted" }
    if ($r.Out -notmatch 'checksum mismatch') { $failures += "tampered checksum did not report a mismatch" }

    Step "upgrade from a real v0.1.0 install to a simulated 0.1.1"
    $v010 = Join-Path $work 'v010'
    Expand-Archive -Path "dist\$zipName" -DestinationPath $v010 -Force
    $src = Get-ChildItem $v010 -Directory | Where-Object { $_.Name -like 'rush-ide-*' } | Select-Object -First 1
    $install2 = Join-Path $work 'v010-install'
    New-Item -ItemType Directory -Force $install2 | Out-Null
    Copy-Item (Join-Path $src.FullName 'rush.exe') $install2
    Copy-Item (Join-Path $src.FullName 'rushd.exe') $install2

    $next = Join-Path $work 'next'
    $nextPayload = Join-Path $next 'rush-ide-0.1.1'
    New-Item -ItemType Directory -Force $nextPayload | Out-Null
    "new-rush-exe-0.1.1" | Set-Content (Join-Path $nextPayload 'rush.exe')
    Copy-Item (Join-Path $src.FullName 'rushd.exe') (Join-Path $nextPayload 'rushd.exe')
    $nextZip = Join-Path $next 'rush-ide-0.1.1-windows-x64.zip'
    Compress-Archive -Path $nextPayload -DestinationPath $nextZip
    $nh = (Get-FileHash $nextZip -Algorithm SHA256).Hash.ToLower()
    "$nh  rush-ide-0.1.1-windows-x64.zip" | Set-Content "$nextZip.sha256" -Encoding ascii
    $srv = Start-FixtureServer $next
    $r = Run-Update -BaseUrl "http://127.0.0.1:$($srv.Port)" -InstallDir $install2 -Ver '0.1.1'
    Write-Host $r.Out
    if ($r.Code -ne 0) { $failures += "0.1.1 upgrade exited $($r.Code)" }
    if ((Get-Content (Join-Path $install2 'rush.exe') -Raw).Trim() -ne 'new-rush-exe-0.1.1') {
        $failures += "0.1.0 -> 0.1.1 did not replace rush.exe"
    }
}
finally {
    if ($good) { Stop-Process -Id $good.Proc.Id -Force -ErrorAction SilentlyContinue }
    if ($bad) { Stop-Process -Id $bad.Proc.Id -Force -ErrorAction SilentlyContinue }
    if ($srv) { Stop-Process -Id $srv.Proc.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    Pop-Location
}

Write-Host ""
if ($failures.Count -gt 0) {
    Write-Host "UPDATE SELFTEST FAILED:"
    $failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "UPDATE SELFTEST OK"
exit 0
