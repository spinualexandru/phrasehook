# Build assets/brand/icons/phrasehook.ico, the Windows icon, from the dark brand PNGs.
#
# The 256 px image is stored as PNG, as Windows expects at that size; the smaller ones as 32-bit
# bitmaps, which load without an image decoder (the window and taskbar icons load at startup).
# Run it again after the brand PNGs change, and commit the result:
#
#   powershell -NoProfile -File packaging/windows/make-icon.ps1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = Resolve-Path "$PSScriptRoot/../.."
$icons = Join-Path $root 'assets/brand/icons'
$sizes = 16, 24, 32, 48, 64, 128, 256

# The 32-bit DIB an icon stores: header, bottom-up BGRA rows, then a bottom-up 1-bit mask
# (set where the pixel is fully transparent), its rows padded to 4 bytes.
function Get-IconBitmap([System.Drawing.Bitmap] $image) {
    $w = $image.Width; $h = $image.Height
    $rect = New-Object System.Drawing.Rectangle 0, 0, $w, $h
    $data = $image.LockBits($rect, 'ReadOnly', [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $pixels = New-Object byte[] ($data.Stride * $h)
    [System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $pixels, 0, $pixels.Length)
    $image.UnlockBits($data)

    $maskStride = [int]([math]::Ceiling($w / 32) * 4)
    $out = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter $out
    $bw.Write([int]40); $bw.Write([int]$w); $bw.Write([int]($h * 2))
    $bw.Write([int16]1); $bw.Write([int16]32); $bw.Write([int]0)
    $bw.Write([int]($w * $h * 4 + $maskStride * $h))
    $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0); $bw.Write([int]0)
    for ($y = $h - 1; $y -ge 0; $y--) {
        $bw.Write($pixels, $y * $data.Stride, $w * 4)
    }
    for ($y = $h - 1; $y -ge 0; $y--) {
        $row = New-Object byte[] $maskStride
        for ($x = 0; $x -lt $w; $x++) {
            if ($pixels[$y * $data.Stride + $x * 4 + 3] -eq 0) {
                $row[[math]::Floor($x / 8)] = $row[[math]::Floor($x / 8)] -bor (0x80 -shr ($x % 8))
            }
        }
        $bw.Write($row)
    }
    $bw.Flush()
    , $out.ToArray()
}

$big = [System.Drawing.Image]::FromFile((Join-Path $icons 'dark/phrasehook-256.png'))
$entries = foreach ($size in $sizes) {
    $png = Join-Path $icons "dark/phrasehook-$size.png"
    if ($size -eq 256) {
        $bytes = [System.IO.File]::ReadAllBytes($png)
    } else {
        if (Test-Path $png) {
            $image = New-Object System.Drawing.Bitmap $png
        } else {
            # No PNG drawn at this size: scale the 256 px one down.
            $image = New-Object System.Drawing.Bitmap $size, $size
            $g = [System.Drawing.Graphics]::FromImage($image)
            $g.InterpolationMode = 'HighQualityBicubic'
            $g.PixelOffsetMode = 'HighQuality'
            $g.DrawImage($big, 0, 0, $size, $size)
            $g.Dispose()
        }
        if ($image.Width -ne $size -or $image.Height -ne $size) {
            throw "$png is $($image.Width)x$($image.Height), not ${size}x$size"
        }
        $bytes = Get-IconBitmap $image
        $image.Dispose()
    }
    [pscustomobject]@{ Size = $size; Bytes = $bytes }
}
$big.Dispose()

$out = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter $out
$bw.Write([int16]0); $bw.Write([int16]1); $bw.Write([int16]$entries.Count)
$offset = 6 + 16 * $entries.Count
foreach ($e in $entries) {
    $dim = if ($e.Size -ge 256) { 0 } else { $e.Size }
    $bw.Write([byte]$dim); $bw.Write([byte]$dim); $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([int16]1); $bw.Write([int16]32)
    $bw.Write([int]$e.Bytes.Length); $bw.Write([int]$offset)
    $offset += $e.Bytes.Length
}
foreach ($e in $entries) { $bw.Write($e.Bytes) }
$bw.Flush()

$ico = Join-Path $icons 'phrasehook.ico'
[System.IO.File]::WriteAllBytes($ico, $out.ToArray())
"Wrote $ico ($($out.Length) bytes, sizes $($sizes -join ', '))"
