# Packaging, installer and signing

Everything is driven by `scripts/package.ps1`.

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

Verify a download with:

```powershell
Get-FileHash dist\rush-ide-<version>-windows-x64.zip -Algorithm SHA256
```

## Signing

Signing is **opt-in** and needs `signtool.exe` (Windows SDK). Configure one of:

- `RUSH_SIGN_PFX` (+ `RUSH_SIGN_PASSWORD`) — a `.pfx` file, or
- `RUSH_SIGN_THUMBPRINT` — a certificate already in the Windows store.

Then:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package.ps1 -Sign
```

`scripts/sign.ps1` signs `rush.exe` and `rushd.exe` (SHA-256, RFC 3161
timestamping) before zipping. Without a certificate it prints guidance and exits
successfully, so `-Sign` is always safe.

## Installer (NSIS)

If `makensis.exe` (NSIS 3) is on `PATH`, `package.ps1` also builds
`dist/rush-ide-<version>-setup.exe` from `installer/rush.nsi`. To build it
directly after packaging:

```powershell
makensis /DAPPVERSION=<version> installer/rush.nsi
```

The installer is **per-user** (no admin): it installs to
`%LOCALAPPDATA%\Programs\Rush IDE`, adds a Start Menu shortcut, writes an
uninstall entry under `HKCU`, and ships an `uninstall.exe`.

## Notes

- The GUI runs agent turns in `rushd` by default (spawning the `rushd.exe` next
  to it and reattaching to an in-flight turn after a restart; `RUSH_DAEMON=0`
  forces in-process). The installer and the portable zip both ship both binaries.
- **No paid certificate.** A trusted Authenticode signature (the kind that
  clears SmartScreen) requires a purchased certificate, which this project does
  not buy. The supported distribution is therefore the **unsigned portable zip
  plus SHA-256 checksums**, and optionally the free NSIS installer. `scripts/sign.ps1`
  stays in place so anyone who supplies their *own* certificate (PFX or store
  thumbprint) can sign with `-Sign`; it is a safe no-op otherwise. A self-signed
  cert is free but does not clear SmartScreen, so it is not shipped.

## CI

Code signing requires a real certificate; CI can set the env vars as secrets if
one is ever supplied. Without it, publish the zip + `.sha256`.