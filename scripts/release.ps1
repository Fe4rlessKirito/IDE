# One-command release: bump the workspace version, build, package, commit/tag/push,
# and publish a GitHub release with the dist zip + SHA-256.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Bump patch
#   powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version 1.2.0 -Notes "..."
#
#   -Bump patch|minor|major   auto-increment from the current [workspace.package] version
#   -Version x.y.z            explicit version (instead of -Bump)
#   -Notes "..."              release notes
#   -NoGit                    bump/build/package only (don't commit/tag/push)
#   -NoPublish                don't create the GitHub release
#   -Force                    overwrite an existing tag/release
#   -DryRun                   print the plan and exit
#
# Publishes with `gh`, so it needs an authenticated gh CLI and a git remote.

param(
    [string]$Version,
    [ValidateSet('patch', 'minor', 'major')][string]$Bump,
    [string]$Notes = "Rush IDE release.",
    [switch]$NoGit,
    [switch]$NoPublish,
    [switch]$DryRun,
    [switch]$Force
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

function Get-WorkspaceVersion {
    $cargo = Get-Content "Cargo.toml" -Raw
    $section = ([regex]'(?s)\[workspace\.package\](.*?)(\n\[|\z)').Match($cargo)
    if (-not $section.Success) { return $null }
    $m = ([regex]'version\s*=\s*"([^"]+)"').Match($section.Groups[1].Value)
    if ($m.Success) { return $m.Groups[1].Value } else { return $null }
}

function Set-WorkspaceVersion([string]$new) {
    $cargo = Get-Content "Cargo.toml" -Raw
    $replacement = '${1}' + $new + '${2}'
    $updated = [regex]::Replace(
        $cargo,
        '(?s)(\[workspace\.package\].*?version\s*=\s*")[^"]+(")',
        $replacement,
        1
    )
    Set-Content -Path "Cargo.toml" -Value $updated -NoNewline
}

try {
    $current = Get-WorkspaceVersion
    if (-not $current) { throw "could not read [workspace.package] version from Cargo.toml" }

    if ($Bump) {
        if ($Version) { throw "use either -Version or -Bump, not both" }
        $parts = $current.Split('.')
        $major = [int]$parts[0]; $minor = [int]$parts[1]; $patch = [int]$parts[2]
        switch ($Bump) {
            'major' { $major++; $minor = 0; $patch = 0 }
            'minor' { $minor++; $patch = 0 }
            'patch' { $patch++ }
        }
        $target = "$major.$minor.$patch"
    } elseif ($Version) {
        $target = $Version
    } else {
        throw "pass -Version x.y.z or -Bump patch|minor|major"
    }
    if ($target -notmatch '^\d+\.\d+\.\d+$') { throw "invalid version: $target" }
    $tag = "v$target"

    if ((git tag --list $tag) -and -not $Force) {
        throw "tag $tag already exists (pass -Force to overwrite)"
    }
    if (-not $NoPublish) {
        $null = gh release view $tag 2>&1
        if ($LASTEXITCODE -eq 0 -and -not $Force) {
            throw "GitHub release $tag already exists (pass -Force to overwrite)"
        }
    }
    if (-not $NoGit) {
        $dirty = git status --porcelain
        if ($dirty) {
            throw "working tree is not clean - commit or stash first (or pass -NoGit):`n$dirty"
        }
    }

    Write-Host "Release plan:"
    Write-Host "  version:  $current -> $target"
    Write-Host "  package:  dist/rush-ide-$target-windows-x64.zip (+ .sha256)"
    Write-Host "  git:      $(if ($NoGit) { 'skip' } else { "commit, tag $tag, push" })"
    Write-Host "  publish:  $(if ($NoPublish) { 'skip' } else { "GitHub release $tag" })"
    if ($DryRun) { Write-Host "Dry run: nothing changed."; return }

    Set-WorkspaceVersion $target
    Write-Host "Bumped $current -> $target"

    Write-Host "Building (updates Cargo.lock, catches errors)…"
    cargo build --workspace 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }

    Write-Host "Packaging…"
    powershell -ExecutionPolicy Bypass -File scripts/package.ps1 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "package.ps1 failed ($LASTEXITCODE)" }

    $zip = "dist\rush-ide-$target-windows-x64.zip"
    $sum = "$zip.sha256"
    if (-not (Test-Path $zip)) { throw "packaging did not produce $zip" }
    if (-not (Test-Path $sum)) { throw "packaging did not produce $sum" }
    $zipHash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    Write-Host "Packaged $zip ($zipHash)"

    if (-not $NoGit) {
        git add Cargo.toml Cargo.lock
        git commit -m "release: v$target" 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "git commit failed ($LASTEXITCODE)" }
        if ($Force) { git tag -f $tag | Out-Null } else { git tag $tag | Out-Null }
        git push origin main 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "git push main failed ($LASTEXITCODE)" }
        if ($Force) { git push -f origin $tag 2>&1 | Out-Null } else { git push origin $tag 2>&1 | Out-Null }
        if ($LASTEXITCODE -ne 0) { throw "git push tag failed ($LASTEXITCODE)" }
        Write-Host "Committed and pushed v$target"
    }

    if (-not $NoPublish) {
        if ($Force) {
            if ($NoGit) {
                git tag -f $tag | Out-Null
                git push -f origin $tag 2>&1 | Out-Null
            }
            gh release delete $tag --yes --cleanup-tag 2>&1 | Out-Null
        }
        gh release create $tag $zip $sum --title "Rush IDE v$target" --notes $Notes 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "gh release create failed ($LASTEXITCODE)" }
        Write-Host "Published: https://github.com/$(gh repo view --json nameWithOwner -q .nameWithOwner)/releases/tag/$tag"
    }

    Write-Host ""
    Write-Host "RELEASE OK: v$target"
}
finally {
    Pop-Location
}
