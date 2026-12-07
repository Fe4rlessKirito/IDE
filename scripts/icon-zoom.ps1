$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$repo = Split-Path -Parent $PSScriptRoot
# Shots live in testing-images (gitignored), not the repo root.
$shots = Join-Path $repo 'testing-images'

function Crop-Zoom {
    param([string]$Src, [int]$X, [int]$Y, [int]$W, [int]$H, [int]$Scale, [string]$Out)
    $img = [System.Drawing.Image]::FromFile((Join-Path $shots $Src))
    $dst = New-Object System.Drawing.Bitmap ($W * $Scale), ($H * $Scale)
    $g = [System.Drawing.Graphics]::FromImage($dst)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
    $srcRect = New-Object System.Drawing.Rectangle $X, $Y, $W, $H
    $dstRect = New-Object System.Drawing.Rectangle 0, 0, ($W * $Scale), ($H * $Scale)
    $g.DrawImage($img, $dstRect, $srcRect, [System.Drawing.GraphicsUnit]::Pixel)
    $g.Dispose()
    $dst.Save((Join-Path $shots $Out), [System.Drawing.Imaging.ImageFormat]::Png)
    $dst.Dispose()
    $img.Dispose()
}

# The tab strip: pane tabs + plus.
Crop-Zoom -Src 'shot.png' -X 455 -Y 52 -W 540 -H 48 -Scale 5 -Out 'crop-tabs.png'
# Top-left home and top-right window controls.
Crop-Zoom -Src 'shot.png' -X 6 -Y 6 -W 80 -H 34 -Scale 6 -Out 'crop-home.png'
Crop-Zoom -Src 'shot.png' -X 1330 -Y 6 -W 104 -H 34 -Scale 6 -Out 'crop-window.png'
# Composer controls row (plus, paperclip, mode, model, arrow).
Crop-Zoom -Src 'shot-error.png' -X 370 -Y 378 -W 700 -H 40 -Scale 4 -Out 'crop-composer.png'
# Home suggestion chips.
Crop-Zoom -Src 'shot-home.png' -X 355 -Y 444 -W 500 -H 40 -Scale 5 -Out 'crop-chips.png'
# Error pill.
Crop-Zoom -Src 'shot-error.png' -X 20 -Y 842 -W 260 -H 44 -Scale 4 -Out 'crop-pill.png'

# Gallery: the gear at 128px (and its neighbours) for shape review.
Crop-Zoom -Src 'shot-icons.png' -X 190 -Y 470 -W 300 -H 260 -Scale 3 -Out 'crop-gear.png'

Write-Host 'zoomed crops written'
