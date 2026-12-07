$ErrorActionPreference = 'Stop'

# Fast, single-shot capture of the icon gallery (RUSH_DEMO_ICONS) for review.
$repo = Split-Path -Parent $PSScriptRoot
$release = Join-Path $repo 'target\release\rush.exe'
$exe = if (Test-Path $release) { $release } else { Join-Path $repo 'target\debug\rush.exe' }

# Shots go in the repo's testing-images folder (gitignored), not the root.
$shots = Join-Path $repo 'testing-images'
New-Item -ItemType Directory -Force $shots | Out-Null

$dir = Join-Path $env:TEMP 'rush-icons'
Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dir | Out-Null
$env:RUSH_CONFIG_DIR = $dir
$env:RUSH_DEMO_ICONS = '1'

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class IconCap {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

$p = Start-Process $exe -PassThru
Start-Sleep -Seconds 5

$hwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 20; $i++) {
    $p.Refresh()
    if ($p.MainWindowHandle -ne [IntPtr]::Zero) { $hwnd = $p.MainWindowHandle; break }
    Start-Sleep -Milliseconds 300
}
[IconCap]::ShowWindow($hwnd, 5) | Out-Null
[IconCap]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0003) | Out-Null
[IconCap]::SetForegroundWindow($hwnd) | Out-Null
Start-Sleep -Milliseconds 800

$window = New-Object IconCap+RECT
[IconCap]::GetWindowRect($hwnd, [ref]$window) | Out-Null
$width = $window.Right - $window.Left
$height = $window.Bottom - $window.Top

$bmp = New-Object System.Drawing.Bitmap $width, $height
for ($attempt = 0; $attempt -lt 4; $attempt++) {
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    [IconCap]::PrintWindow($hwnd, $hdc, 2) | Out-Null
    $g.ReleaseHdc($hdc)
    $g.Dispose()
    $lit = $false
    foreach ($pt in @(@(30, 70), @([int]($width / 2), [int]($height / 2)), @(($width - 40), 60))) {
        $c = $bmp.GetPixel($pt[0], $pt[1])
        if (($c.R + $c.G + $c.B) -gt 30) { $lit = $true; break }
    }
    if ($lit) { break }
    Start-Sleep -Seconds 2
}
$bmp.Save((Join-Path $shots 'shot-icons.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Remove-Item Env:RUSH_CONFIG_DIR
Remove-Item Env:RUSH_DEMO_ICONS
Write-Host 'captured testing-images/shot-icons.png'
