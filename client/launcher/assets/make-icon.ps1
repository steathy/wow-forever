# Draws the launcher's icon (two gold rings on a dark blue tile) and writes launcher.ico next to this script,
# with 16, 24, 32, 48, 64 and 256 pixel images. Run it once; the .ico is committed.
Add-Type -AssemblyName System.Drawing
$sizes = 16, 24, 32, 48, 64, 256
$images = foreach ($s in $sizes) {
  $bmp = New-Object System.Drawing.Bitmap $s, $s, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $g.Clear([System.Drawing.Color]::Transparent)
  $d = [single]($s * 0.44); $e = [single]($s - 1)
  $tile = New-Object System.Drawing.Drawing2D.GraphicsPath
  $tile.AddArc(0, 0, $d, $d, 180, 90); $tile.AddArc($e - $d, 0, $d, $d, 270, 90)
  $tile.AddArc($e - $d, $e - $d, $d, $d, 0, 90); $tile.AddArc(0, $e - $d, $d, $d, 90, 90); $tile.CloseFigure()
  $back = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 24, 32, 48))
  $g.FillPath($back, $tile)
  $pen = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(255, 232, 184, 64)), ([single]($s * 0.10))
  $c = [single]($s * 0.30); $y = [single](($s - $c) / 2)
  $g.DrawEllipse($pen, [single]($s * 0.47 - $c), $y, $c, $c)
  $g.DrawEllipse($pen, [single]($s * 0.53), $y, $c, $c)
  $g.Dispose()
  $ms = New-Object System.IO.MemoryStream
  $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
  , $ms.ToArray()
}
$out = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter $out
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
  $s = $sizes[$i]; $png = $images[$i]
  $w.Write([byte]($s % 256)); $w.Write([byte]($s % 256)); $w.Write([byte]0); $w.Write([byte]0)
  $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$png.Length); $w.Write([uint32]$offset)
  $offset += $png.Length
}
foreach ($png in $images) { $w.Write([byte[]]$png) }
$w.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'launcher.ico'), $out.ToArray())
"launcher.ico: $($out.Length) bytes, $($sizes.Count) images"
