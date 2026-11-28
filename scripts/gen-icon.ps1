Add-Type -AssemblyName System.Drawing

function New-RoundedRectPath {
    param([float]$x, [float]$y, [float]$w, [float]$h, [float]$r)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2.0
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Render-IMailIcon {
    param([int]$Size)
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [float]$Size / 256.0
    $g.ScaleTransform($s, $s)

    # 1. Pure smooth obsidian dark diagonal gradient squircle (zero radial banding)
    $bgPath = New-RoundedRectPath 10 10 236 236 56
    $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.PointF(38, 10)),
        (New-Object System.Drawing.PointF(218, 246)),
        [System.Drawing.Color]::FromArgb(255, 37, 37, 43),
        [System.Drawing.Color]::FromArgb(255, 11, 11, 14)
    )
    $g.FillPath($bgBrush, $bgPath)
    $bgBrush.Dispose()
    $bgPath.Dispose()

    # Subtle crisp inner rim
    $rimPath = New-RoundedRectPath 11.5 11.5 233 233 54.5
    $rimPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(24, 255, 255, 255), 2.0)
    $g.DrawPath($rimPen, $rimPath)
    $rimPen.Dispose()
    $rimPath.Dispose()

    # 2. Symmetric converging M-arms (generous gradient bounds to avoid GDI+ tiling seam, crisp spacing around emerald dot)
    $armBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.PointF(128, 36)),
        (New-Object System.Drawing.PointF(128, 224)),
        [System.Drawing.Color]::FromArgb(255, 247, 247, 250),
        [System.Drawing.Color]::FromArgb(255, 184, 184, 196)
    )
    $armPen = New-Object System.Drawing.Pen($armBrush, 20.0)
    $armPen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $armPen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $armPen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

    $leftArm = New-Object System.Drawing.Drawing2D.GraphicsPath
    $leftArm.AddLine(58, 184, 58, 92)
    $leftArm.AddBezier(58, 92, 58, 78, 72, 72, 82, 81)
    $leftArm.AddLine(82, 81, 96, 95)
    $g.DrawPath($armPen, $leftArm)
    $leftArm.Dispose()

    $rightArm = New-Object System.Drawing.Drawing2D.GraphicsPath
    $rightArm.AddLine(198, 184, 198, 92)
    $rightArm.AddBezier(198, 92, 198, 78, 184, 72, 174, 81)
    $rightArm.AddLine(174, 81, 160, 95)
    $g.DrawPath($armPen, $rightArm)
    $rightArm.Dispose()

    $armPen.Dispose()
    $armBrush.Dispose()

    # 3. Central sculpted 'i' monolith pillar (aligned cleanly on y=194 bottom baseline)
    $stemPath = New-RoundedRectPath 117.5 128 21 66 10.5
    $stemBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.PointF(128, 118)),
        (New-Object System.Drawing.PointF(128, 204)),
        [System.Drawing.Color]::FromArgb(255, 255, 255, 255),
        [System.Drawing.Color]::FromArgb(255, 220, 220, 228)
    )
    $g.FillPath($stemBrush, $stemPath)
    $stemBrush.Dispose()
    $stemPath.Dispose()

    # 4. Emerald convergence focal dot of 'i' (crisp negative-space halo from M-arms & stem)
    $dotBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.PointF(110, 62)),
        (New-Object System.Drawing.PointF(146, 98)),
        [System.Drawing.Color]::FromArgb(255, 58, 224, 149),
        [System.Drawing.Color]::FromArgb(255, 21, 154, 98)
    )
    $g.FillEllipse($dotBrush, 114.5, 66.5, 27.0, 27.0)
    $dotBrush.Dispose()

    $g.Dispose()
    return $bmp
}

$assetsDir = "I:\A_Rust\iMail\assets"
New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null

$bmp256 = Render-IMailIcon 256
$bmp256.Save((Join-Path $assetsDir "imail-icon-256.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp256.Dispose()

$bmp64 = Render-IMailIcon 64
$bmp64.Save((Join-Path $assetsDir "imail-icon-64.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp64.Dispose()

$bmp32 = Render-IMailIcon 32
$rgba = New-Object byte[] (32 * 32 * 4)
for ($y = 0; $y -lt 32; $y++) {
    for ($x = 0; $x -lt 32; $x++) {
        $c = $bmp32.GetPixel($x, $y)
        $idx = ($y * 32 + $x) * 4
        $rgba[$idx] = $c.R
        $rgba[$idx + 1] = $c.G
        $rgba[$idx + 2] = $c.B
        $rgba[$idx + 3] = $c.A
    }
}
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "imail-tray-32.rgba"), $rgba)
$bmp32.Dispose()

$sizes = @(16, 24, 32, 48, 64, 128, 256)
$pngFrames = @()
foreach ($sz in $sizes) {
    $b = Render-IMailIcon $sz
    $ms = New-Object System.IO.MemoryStream
    $b.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngFrames += ,@($sz, $ms.ToArray())
    $ms.Dispose()
    $b.Dispose()
}

$icoPath = Join-Path $assetsDir "imail.ico"
$fs = [System.IO.File]::Open($icoPath, [System.IO.FileMode]::Create)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$pngFrames.Count)
$offset = 6 + 16 * $pngFrames.Count
foreach ($frame in $pngFrames) {
    $sz = $frame[0]
    $bytes = $frame[1]
    $dimByte = if ($sz -eq 256) { [byte]0 } else { [byte]$sz }
    $bw.Write($dimByte)
    $bw.Write($dimByte)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$bytes.Length)
    $bw.Write([uint32]$offset)
    $offset += $bytes.Length
}
foreach ($frame in $pngFrames) {
    $bw.Write($frame[1])
}
$bw.Close()
$fs.Close()
Write-Output "Regenerated crisp Swiss/geometric iMail icon suite!"
