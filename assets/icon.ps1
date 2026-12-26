Add-Type -AssemblyName System.Drawing
$sizes = 16,20,24,32,40,48,64,96,128,256
$images = foreach ($size in $sizes) {
    $bmp = [Drawing.Bitmap]::new($size,$size)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.ScaleTransform($size/256, $size/256)
    $tile = [Drawing.Drawing2D.GraphicsPath]::new()
    foreach ($arc in @(@(4,4,180),@(156,4,270),@(156,156,0),@(4,156,90))) {
        $tile.AddArc($arc[0],$arc[1],96,96,$arc[2],90)
    }
    $tile.CloseFigure()
    $g.FillPath([Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(20,21,26)), $tile)
    foreach ($x in 40,76,112) {
        $path = [Drawing.Drawing2D.GraphicsPath]::new()
        $path.AddBezier($x,67,$x,54,($x+10),51,($x+21),58)
        $path.AddLine(($x+21),58,($x+112),116)
        $path.AddBezier(($x+112),116,($x+123),122,($x+123),134,($x+112),140)
        $path.AddLine(($x+112),140,($x+21),198)
        $path.AddBezier(($x+21),198,($x+10),205,$x,202,$x,189)
        $path.CloseFigure()
        $color = switch ($x) {40 {'#75331F'} 76 {'#CC461D'} 112 {'#FF773F'}}
        $g.FillPath([Drawing.SolidBrush]::new([Drawing.ColorTranslator]::FromHtml($color)), $path)
        $path.Dispose()
    }
    $stream = [IO.MemoryStream]::new()
    $bmp.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    ,$stream.ToArray()
    $stream.Dispose()
    $tile.Dispose()
    $g.Dispose()
    $bmp.Dispose()
}
$writer = [IO.BinaryWriter]::new([IO.File]::Create("$PSScriptRoot/replay.ico"))
$writer.Write([int]65536)
$writer.Write([uint16]$sizes.Length)
$offset = 6 + 16 * $sizes.Length
for ($i=0; $i -lt $sizes.Length; $i++) {
    $writer.Write([int](257 * ($sizes[$i] % 256)))
    $writer.Write([int]2097153)
    $writer.Write([int]$images[$i].Length)
    $writer.Write([int]$offset)
    $offset += $images[$i].Length
}
foreach ($image in $images) { $writer.Write([byte[]]$image) }
$writer.Dispose()
