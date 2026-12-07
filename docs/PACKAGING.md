# Packaging and installer

Everything is driven by `scripts/package.ps1`. Binaries are shipped **unsigned**
— code signing was removed from the project (see "No signing" below).

## Portable build

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package.ps1
```

This builds the whole workspace in release mode and writes:

- `dist/rush-ide-<version>/` — `rush.exe`, `rushd.exe`, `README.md`, `LICENSE`,
  `config.example.json` (if present), `skills/` (if present), and
  `SHA256SUMS.txt`.
- `dist/rush-ide-<version>-windows-x64.zip` — the portable archive.
- `dist/rush-ide-<version>-windows-x64.zip.sha256` — checksum of the archive.

This is the supported distribution. It is self-contained: extract the zip and run
`rush.exe`; it finds and starts the `rushd.exe` beside it.

Verify a download with:

```powershell
Get-FileHash dist\rush-ide-<version>-windows-x64.zip -Algorithm SHA256
```

## Installer (NSIS)

If `makensis.exe` (NSIS 3) is on `PATH`, `package.ps1` also builds
`dist/rush-ide-<version>-setup.exe` from `installer/rush.nsi`. To build it
directly after packaging:

```powershell
makensis /DAPPVERSION=<version> installer/rush.nsi
```

The installer is **per-user** (no admin): it installs to
`%LOCALAPPDATA%\Programs\Rush IDE`, adds a Start Menu shortcut, writes an
uninstall entry under `HKCU`, and ships an `uninstall.exe`. NSIS is free.

## Updating

`scripts/update.ps1` applies an unsigned release with checksum verification:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/update.ps1 -Repo owner/name -Version 0.2.0
powershell -ExecutionPolicy Bypass -File scripts/update.ps1 -Repo owner/name -Version 0.2.0 -DryRun
```

It downloads `rush-ide-<version>-windows-x64.zip` and its `.sha256` from the
release, verifies the hash, extracts, and replaces `rush.exe`/`rushd.exe` in the
install dir (`-DryRun` verifies only). Restart Rush to pick up the new build.

`-BaseUrl <url>` overrides the download base (a mirror, or a local fixture);
`-Repo` is only required when `-BaseUrl` is not given. The `v0.1.0` release is
published at `github.com/Fe4rlessKirito/IDE/releases/tag/v0.1.0`, and
`scripts/update-selftest.ps1` re-runs the whole flow offline (a good download,
binary replacement, a tampered checksum being rejected, and a v0.1.0 -> 0.1.1
upgrade). Note the zip must contain the `rush-ide-<version>/` folder at its top
level — the updater relies on that; `package.ps1` does this.

## One-command release

`scripts/release.ps1` automates the whole flow:

```powershell
# bump the patch, build, package, commit+tag+push, and publish a GitHub release
powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Bump patch

# or an explicit version
powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version 1.2.0 -Notes "..."
```

It reads the current version from `[workspace.package]` in `Cargo.toml`, computes
the next one (`-Bump patch|minor|major`) or takes `-Version x.y.z`, bumps it, runs
`cargo build --workspace` (updates `Cargo.lock`), runs `scripts/package.ps1`,
commits `Cargo.toml`/`Cargo.lock`, tags `v<version>`, pushes `main` + the tag, and
creates the GitHub release with the zip + `.sha256` (via `gh`, so it needs an
authenticated CLI). It requires a clean working tree for the git step.

Flags: `-NoGit` (bump/build/package only), `-NoPublish` (no GitHub release),
`-DryRun` (print the plan), `-Force` (overwrite an existing tag/release).

## Notes

- The GUI runs agent turns in `rushd` by default (spawning the `rushd.exe` next
  to it and reattaching to an in-flight turn after a restart; `RUSH_DAEMON=0`
  forces in-process). The installer and the portable zip both ship both binaries.
- **No signing.** Code signing was removed entirely. A trusted Authenticode
  signature (the kind that clears SmartScreen) requires a purchased certificate,
  which this project does not buy; a self-signed cert is free but does not clear
  SmartScreen either, so it is not worth shipping. Releases are therefore
  unsigned **portable zip + SHA-256 checksums**, optionally wrapped in the free
  NSIS installer. Expect the usual first-run SmartScreen prompt for an unsigned
  app.

## CI

Publish the zip and its `.sha256`; no signing step exists.
