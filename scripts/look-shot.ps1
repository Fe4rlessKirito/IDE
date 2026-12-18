param(
    # Only capture shots whose name matches one of these patterns. Tokens also
    # accept the group aliases listed by -List, e.g. -Only images,composer.
    [string[]]$Only = @(),
    [switch]$List,
    # Milliseconds to wait after the window appears before capturing.
    [int]$WaitMs = 2500
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$file = Join-Path $repo 'crates\ide-gui\src\app.rs'
# Prefer the shipped (console-free) binary when it exists.
$release = Join-Path $repo 'target\release\rush.exe'
$exe = if (Test-Path $release) { $release } else { Join-Path $repo 'target\debug\rush.exe' }

# A fresh config for every run so shots are deterministic.
$dir = Join-Path $env:TEMP 'rush-look'
Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dir | Out-Null
$env:RUSH_CONFIG_DIR = $dir

# Shots go in the repo's testing-images folder (gitignored), not the root.
$shots = Join-Path $repo 'testing-images'
New-Item -ItemType Directory -Force $shots | Out-Null

$shotSpecs = @(
    @{ Out = 'shot-home.png'; Env = @{}; Args = @() },
    @{ Out = 'shot-wide.png'; Env = @{ RUSH_DEMO = '1' }; Args = @() },
    @{ Out = 'shot.png'; Env = @{}; Args = @($file) },
    @{ Out = 'shot-explorer.png'; Env = @{ RUSH_DEMO_FILES = '1' }; Args = @() },
    @{ Out = 'shot-review.png'; Env = @{ RUSH_DEMO_REVIEW = '1' }; Args = @() },
    @{ Out = 'shot-terminal.png'; Env = @{ RUSH_DEMO_TERM = '1' }; Args = @() },
    @{ Out = 'shot-diff.png'; Env = @{ RUSH_DEMO_DIFF = '1' }; Args = @() },
    @{ Out = 'shot-browser.png'; Env = @{ RUSH_DEMO_BROWSER = '1' }; Args = @() },
    @{ Out = 'shot-search.png'; Env = @{ RUSH_DEMO_SEARCH = '1' }; Args = @() },
    @{ Out = 'shot-model.png'; Env = @{ RUSH_DEMO_MODEL = '1' }; Args = @() },
    @{ Out = 'shot-integrations.png'; Env = @{ RUSH_DEMO_INTEGRATIONS = '1' }; Args = @() },
    @{ Out = 'shot-integrations-connect.png'; Env = @{ RUSH_DEMO_CONNECT = '1' }; Args = @() },
    @{ Out = 'shot-manage.png'; Env = @{ RUSH_DEMO_MODELS = '1' }; Args = @() },
    @{ Out = 'shot-error.png'; Env = @{ RUSH_DEMO_ERROR = '1' }; Args = @() },
    @{ Out = 'shot-success.png'; Env = @{ RUSH_DEMO_SUCCESS = '1' }; Args = @() },
    @{ Out = 'shot-help.png'; Env = @{ RUSH_DEMO_HELP = '1' }; Args = @() },
    @{ Out = 'shot-context.png'; Env = @{ RUSH_DEMO_CONTEXT = '1' }; Args = @() },
    @{ Out = 'shot-composer-focus.png'; Env = @{ RUSH_DEMO_FOCUS_COMPOSER = '1' }; Args = @() },
    @{ Out = 'shot-icons.png'; Env = @{ RUSH_DEMO_ICONS = '1' }; Args = @() },
    @{ Out = 'shot-dashboard.png'; Env = @{ RUSH_DEMO_HOME = '1' }; Args = @() },
    @{ Out = 'shot-tabs.png'; Env = @{ RUSH_DEMO_TABS = '1' }; Args = @() },
    @{ Out = 'shot-agent-setup.png'; Env = @{ RUSH_DEMO_AGENT_SETUP = '1'; RUSH_SETUP_STEP = '0' }; Args = @() },
    @{ Out = 'shot-agent-setup-2.png'; Env = @{ RUSH_DEMO_AGENT_SETUP = '1'; RUSH_SETUP_STEP = '1' }; Args = @() },
    @{ Out = 'shot-agent-setup-3.png'; Env = @{ RUSH_DEMO_AGENT_SETUP = '1'; RUSH_SETUP_STEP = '2' }; Args = @() },
    @{ Out = 'shot-agent-setup-tools.png'; Env = @{ RUSH_DEMO_AGENT_SETUP = '1'; RUSH_SETUP_STEP = '2'; RUSH_SETUP_TOOLS = '1' }; Args = @() },
    @{ Out = 'shot-attach.png'; Env = @{ RUSH_DEMO_ATTACH = '1' }; Args = @() },
    @{ Out = 'shot-reader.png'; Env = @{ RUSH_DEMO_READER = '1' }; Args = @() },
    @{ Out = 'shot-edit-diff.png'; Env = @{ RUSH_DEMO_EDITDIFF = '1' }; Args = @() },
    @{ Out = 'shot-image-attach.png'; Env = @{ RUSH_DEMO_IMAGE = '1' }; Args = @() },
    @{ Out = 'shot-image-preview.png'; Env = @{ RUSH_DEMO_IMAGE = '1'; RUSH_DEMO_IMAGE_PREVIEW = '1' }; Args = @() },
    @{ Out = 'shot-image-sent.png'; Env = @{ RUSH_DEMO_IMAGE_SENT = '1' }; Args = @() },
    @{ Out = 'shot-memory.png'; Env = @{ RUSH_DEMO_MEMORY = '1' }; Args = @() },
    @{ Out = 'shot-mention.png'; Env = @{ RUSH_DEMO_FULL = '1'; RUSH_DEMO_MENTION = '1' }; Args = @() },
    @{ Out = 'shot-full.png'; Env = @{ RUSH_DEMO_FULL = '1' }; Args = @() },
    @{ Out = 'shot-chat-closed.png'; Env = @{ RUSH_DEMO_FULL = '1'; RUSH_DEMO_CHAT_CLOSED = '1' }; Args = @() }
)

$groups = @{
    composer   = @('shot-composer-focus.png', 'shot-attach.png', 'shot-reader.png', 'shot-edit-diff.png', 'shot-image-*.png', 'shot-mention.png')
    images     = @('shot-image-*.png')
    models     = @('shot-model.png', 'shot-manage.png', 'shot-integrations*.png')
    onboarding = @('shot-agent-setup*.png')
    pills      = @('shot-error.png', 'shot-success.png')
    editor     = @('shot.png', 'shot-explorer.png', 'shot-review.png', 'shot-terminal.png', 'shot-search.png')
    panels     = @('shot-diff.png', 'shot-browser.png', 'shot-terminal.png', 'shot-explorer.png', 'shot-memory.png', 'shot-full.png', 'shot-chat-closed.png')
    home       = @('shot-home.png', 'shot-dashboard.png', 'shot-wide.png', 'shot-help.png')
    tabs       = @('shot-tabs.png', 'shot-icons.png')
}

if ($List) {
    Write-Host 'Shots:'
    foreach ($spec in $shotSpecs) { Write-Host ("  " + $spec.Out) }
    Write-Host ''
    Write-Host 'Groups:'
    foreach ($name in ($groups.Keys | Sort-Object)) {
        Write-Host ("  {0,-10} {1}" -f $name, ($groups[$name] -join ', '))
    }
    Write-Host ''
    Write-Host 'Use -Only <name|group>[,...] ; any shot-name substring also matches.'
    exit 0
}

# Expand -Only: group aliases become their patterns; 'all' clears the filter.
$patterns = @()
foreach ($token in $Only) {
    if ($token.Trim().ToLower() -eq 'all') { $patterns = @(); break }
    foreach ($piece in ($token -split ',')) {
        $key = $piece.Trim().ToLower()
        if (-not $key) { continue }
        if ($groups.ContainsKey($key)) { $patterns += $groups[$key] }
        else { $patterns += $piece.Trim() }
    }
}

function Should-Capture([string]$name) {
    if ($patterns.Count -eq 0) { return $true }
    foreach ($pattern in $patterns) {
        if ($name -like $pattern -or $name -like "*$pattern*") { return $true }
    }
    return $false
}

$wanted = @($shotSpecs | Where-Object { Should-Capture $_.Out })
if ($wanted.Count -eq 0) {
    Write-Host "No shots matched -Only $($Only -join ','). Run with -List to see names."
    exit 1
}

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
    param([hashtable]$Env = @{}, [string[]]$Arguments, [string]$Out)

    if (-not (Should-Capture $Out)) { return }

    foreach ($key in $Env.Keys) { Set-Item -Path "Env:$key" -Value $Env[$key] }
    $p = $null
    try {
        if ($Arguments -and $Arguments.Count -gt 0) {
            $p = Start-Process $exe -ArgumentList $Arguments -PassThru
        }
        else {
            $p = Start-Process $exe -PassThru
        }

        # Wait for a real, sized window instead of a fixed sleep; startup is
        # sub-second when the machine is not loaded.
        $hwnd = [IntPtr]::Zero
        for ($i = 0; $i -lt 48; $i++) {
            $p.Refresh()
            if ($p.HasExited) { break }
            if ($p.MainWindowHandle -ne [IntPtr]::Zero) {
                $candidate = $p.MainWindowHandle
                $probe = New-Object WinCap+RECT
                [WinCap]::GetWindowRect($candidate, [ref]$probe) | Out-Null
                if (($probe.Right - $probe.Left) -gt 200 -and ($probe.Bottom - $probe.Top) -gt 200) {
                    $hwnd = $candidate
                    break
                }
            }
            Start-Sleep -Milliseconds 250
        }
        if ($hwnd -eq [IntPtr]::Zero) {
            throw "window did not appear for $Out"
        }
        Start-Sleep -Milliseconds $WaitMs

        [WinCap]::ShowWindow($hwnd, 5) | Out-Null
        # Force the window above everything else: the foreground lock often
        # rejects SetForegroundWindow from a script.
        [WinCap]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0003) | Out-Null
        [WinCap]::SetForegroundWindow($hwnd) | Out-Null
        # Park the pointer outside the window so no control is captured hovered.
        $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        [System.Windows.Forms.Cursor]::Position =
            New-Object System.Drawing.Point(($screen.Right - 2), ($screen.Bottom - 2))
        Start-Sleep -Milliseconds 400

        $window = New-Object WinCap+RECT
        [WinCap]::GetWindowRect($hwnd, [ref]$window) | Out-Null
        $width = $window.Right - $window.Left
        $height = $window.Bottom - $window.Top
        if ($width -lt 100 -or $height -lt 100) {
            throw "window bounds were ${width}x${height} for $Out"
        }

        # PrintWindow asks the window to paint itself, so the capture is exact
        # and independent of z-order, shadow, or the invisible resize border.
        $bmp = New-Object System.Drawing.Bitmap $width, $height
        for ($attempt = 0; $attempt -lt 4; $attempt++) {
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $hdc = $g.GetHdc()
            [WinCap]::PrintWindow($hwnd, $hdc, 2) | Out-Null
            $g.ReleaseHdc($hdc)
            $g.Dispose()
            # A fresh GPU surface can come back black on the first frame;
            # sample a few points and retry until something was painted.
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
            Start-Sleep -Milliseconds 700
        }
        $bmp.Save((Join-Path $shots $Out), [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        Write-Host "  captured $Out"
    }
    finally {
        if ($p) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
        Start-Sleep -Milliseconds 300
        foreach ($key in $Env.Keys) { Remove-Item -Path "Env:$key" -ErrorAction SilentlyContinue }
    }
}

# A full run seeds the project entry once so later shots reopen it. Selective
# runs skip this so a single shot is quick.
if ($patterns.Count -eq 0) {
    $p = Start-Process $exe -ArgumentList $repo -PassThru
    Start-Sleep -Seconds 4
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}

foreach ($spec in $shotSpecs) {
    if (Should-Capture $spec.Out) {
        Capture-Rush -Env $spec.Env -Arguments $spec.Args -Out $spec.Out
    }
}

Remove-Item Env:RUSH_CONFIG_DIR
Write-Host "done: $($wanted.Count) shot(s) in testing-images/"
