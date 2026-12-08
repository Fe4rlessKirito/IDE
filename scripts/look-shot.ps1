$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$file = Join-Path $repo 'crates\ide-gui\src\app.rs'
# Prefer the shipped (console-free) binary when it exists.
$release = Join-Path $repo 'target\release\rush.exe'
$exe = if (Test-Path $release) { $release } else { Join-Path $repo 'target\debug\rush.exe' }

$dir = Join-Path $env:TEMP 'rush-look'
Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dir | Out-Null
$env:RUSH_CONFIG_DIR = $dir

# Shots go in the repo's testing-images folder (gitignored), not the root.
$shots = Join-Path $repo 'testing-images'
New-Item -ItemType Directory -Force $shots | Out-Null

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

function Capture-Rush {
    param([string[]]$Arguments, [string]$Out)

    if ($Arguments -and $Arguments.Count -gt 0) {
        $p = Start-Process $exe -ArgumentList $Arguments -PassThru
    }
    else {
        $p = Start-Process $exe -PassThru
    }
    Start-Sleep -Seconds 7

    $hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 20; $i++) {
        $p.Refresh()
        if ($p.MainWindowHandle -ne [IntPtr]::Zero) { $hwnd = $p.MainWindowHandle; break }
        Start-Sleep -Milliseconds 300
    }
    [WinCap]::ShowWindow($hwnd, 5) | Out-Null
    # Force the window above everything else: the foreground lock often rejects
    # SetForegroundWindow from a script.
    [WinCap]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0003) | Out-Null
    [WinCap]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Milliseconds 900

    $window = New-Object WinCap+RECT
    [WinCap]::GetWindowRect($hwnd, [ref]$window) | Out-Null
    $width = $window.Right - $window.Left
    $height = $window.Bottom - $window.Top

    # PrintWindow asks the window to paint itself, so the capture is exact and
    # independent of z-order, shadow, or the invisible resize border.
    $bmp = New-Object System.Drawing.Bitmap $width, $height
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $hdc = $g.GetHdc()
        [WinCap]::PrintWindow($hwnd, $hdc, 2) | Out-Null
        $g.ReleaseHdc($hdc)
        $g.Dispose()
        # A freshly-created GPU surface can come back black on the first frame;
        # sample a few points and retry until something was actually painted.
        $lit = $false
        foreach ($pt in @(
                @(30, 70),
                @([int]($width / 2), [int]($height / 2)),
                @(($width - 40), 60)
            )) {
            $c = $bmp.GetPixel($pt[0], $pt[1])
            if (($c.R + $c.G + $c.B) -gt 30) { $lit = $true; break }
        }
        if ($lit) { break }
        Start-Sleep -Seconds 2
    }
    $bmp.Save((Join-Path $shots $Out), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}

# First launch creates the project entry so the second run reopens it.
$p = Start-Process $exe -ArgumentList $repo -PassThru
Start-Sleep -Seconds 5
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1

# Home screen (no file open, no history).
Capture-Rush -Arguments @() -Out 'shot-home.png'

# Wide conversation (no file open, seeded transcript).
$env:RUSH_DEMO = '1'
Capture-Rush -Arguments @() -Out 'shot-wide.png'

# Editor in the centre next to the explorer (opened on a file).
Capture-Rush -Arguments @($file) -Out 'shot.png'
Remove-Item Env:RUSH_DEMO

# Explorer tree with folders expanded (repo root project).
$env:RUSH_DEMO_FILES = '1'
Capture-Rush -Arguments @() -Out 'shot-explorer.png'
Remove-Item Env:RUSH_DEMO_FILES

# Per-hunk review window (seeded diff).
$env:RUSH_DEMO_REVIEW = '1'
Capture-Rush -Arguments @() -Out 'shot-review.png'
Remove-Item Env:RUSH_DEMO_REVIEW

# Integrated terminal running a real shell.
$env:RUSH_DEMO_TERM = '1'
Capture-Rush -Arguments @() -Out 'shot-terminal.png'
Remove-Item Env:RUSH_DEMO_TERM

# Find-in-files results in the sidebar.
$env:RUSH_DEMO_SEARCH = '1'
Capture-Rush -Arguments @() -Out 'shot-search.png'
Remove-Item Env:RUSH_DEMO_SEARCH

# Expanded model picker.
$env:RUSH_DEMO_MODEL = '1'
Capture-Rush -Arguments @() -Out 'shot-model.png'
Remove-Item Env:RUSH_DEMO_MODEL

# Integrations manager (catalog + selected integration detail).
$env:RUSH_DEMO_INTEGRATIONS = '1'
Capture-Rush -Arguments @() -Out 'shot-integrations.png'
Remove-Item Env:RUSH_DEMO_INTEGRATIONS
$env:RUSH_DEMO_CONNECT = '1'
Capture-Rush -Arguments @() -Out 'shot-integrations-connect.png'
Remove-Item Env:RUSH_DEMO_CONNECT

# Manage models: vendor groups with per-model visibility toggles.
$env:RUSH_DEMO_MODELS = '1'
Capture-Rush -Arguments @() -Out 'shot-manage.png'
Remove-Item Env:RUSH_DEMO_MODELS

# Error pill in the bottom-left corner.
$env:RUSH_DEMO_ERROR = '1'
Capture-Rush -Arguments @() -Out 'shot-error.png'
Remove-Item Env:RUSH_DEMO_ERROR

# Success pill in the same corner.
$env:RUSH_DEMO_SUCCESS = '1'
Capture-Rush -Arguments @() -Out 'shot-success.png'
Remove-Item Env:RUSH_DEMO_SUCCESS

# Focused composer (no accent focus outline around the text field).
$env:RUSH_DEMO_FOCUS_COMPOSER = '1'
Capture-Rush -Arguments @() -Out 'shot-composer-focus.png'
Remove-Item Env:RUSH_DEMO_FOCUS_COMPOSER

# Icon gallery for shape review.
$env:RUSH_DEMO_ICONS = '1'
Capture-Rush -Arguments @() -Out 'shot-icons.png'
Remove-Item Env:RUSH_DEMO_ICONS

# Home dashboard (projects + sessions).
$env:RUSH_DEMO_HOME = '1'
Capture-Rush -Arguments @() -Out 'shot-dashboard.png'
Remove-Item Env:RUSH_DEMO_HOME

# Side-panel tabs + the "+" options menu.
$env:RUSH_DEMO_TABS = '1'
Capture-Rush -Arguments @() -Out 'shot-tabs.png'
Remove-Item Env:RUSH_DEMO_TABS

# First-run agent setup wizard (three steps).
$env:RUSH_DEMO_AGENT_SETUP = '1'
$env:RUSH_SETUP_STEP = '0'
Capture-Rush -Arguments @() -Out 'shot-agent-setup.png'
$env:RUSH_SETUP_STEP = '1'
Capture-Rush -Arguments @() -Out 'shot-agent-setup-2.png'
$env:RUSH_SETUP_STEP = '2'
Capture-Rush -Arguments @() -Out 'shot-agent-setup-3.png'
$env:RUSH_SETUP_TOOLS = '1'
Capture-Rush -Arguments @() -Out 'shot-agent-setup-tools.png'
Remove-Item Env:RUSH_SETUP_TOOLS
Remove-Item Env:RUSH_DEMO_AGENT_SETUP
Remove-Item Env:RUSH_SETUP_STEP

# Composer image attachment + full-screen preview.
$env:RUSH_DEMO_IMAGE = '1'
Capture-Rush -Arguments @() -Out 'shot-image-attach.png'
$env:RUSH_DEMO_IMAGE_PREVIEW = '1'
Capture-Rush -Arguments @() -Out 'shot-image-preview.png'
Remove-Item Env:RUSH_DEMO_IMAGE_PREVIEW
Remove-Item Env:RUSH_DEMO_IMAGE

Remove-Item Env:RUSH_CONFIG_DIR
Write-Host "captured home, wide, editor, review, terminal, search, model, integrations, images, error, icons, dashboard, tabs and agent-setup shots"
