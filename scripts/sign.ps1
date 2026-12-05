# Signs one or more executables with signtool.exe.
#
# Configuration (environment variables):
#   RUSH_SIGN_PFX         path to a .pfx certificate (with RUSH_SIGN_PASSWORD)
#   RUSH_SIGN_PASSWORD    password for the .pfx
#   RUSH_SIGN_THUMBPRINT  thumbprint of a certificate in the Windows store
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/sign.ps1 -Path dist/.../rush.exe
#
# Without a configured certificate this prints guidance and exits 0, so it is
# safe to call from package.ps1 every time.

param([string[]]$Path)

$ErrorActionPreference = "Stop"

$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue
if (-not $signtool) {
    Write-Host "signtool.exe not found; skipping signing (install the Windows SDK)." -ForegroundColor Yellow
    return
}

$pfx = $env:RUSH_SIGN_PFX
$password = $env:RUSH_SIGN_PASSWORD
$thumbprint = $env:RUSH_SIGN_THUMBPRINT
if (-not $pfx -and -not $thumbprint) {
    Write-Host "No RUSH_SIGN_PFX or RUSH_SIGN_THUMBPRINT set; skipping signing." -ForegroundColor Yellow
    return
}

foreach ($file in $Path) {
    if (-not (Test-Path $file)) {
        throw "cannot sign missing file: $file"
    }
    $arguments = @("sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com", "/td", "SHA256")
    if ($pfx) {
        $arguments += @("/f", $pfx)
        if ($password) { $arguments += @("/p", $password) }
    } elseif ($thumbprint) {
        $arguments += @("/sha1", $thumbprint)
    }
    $arguments += $file

    Write-Host "Signing $file"
    & $signtool.Source @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed for $file"
    }
}

Write-Host "Signing complete."