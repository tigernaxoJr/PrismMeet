# Topmost window that shows the current Unix time (ms mod 2^22) as a barcode, redrawn every ~16 ms.
# Layout matches latency.js: 4 sentinel blocks (R,G,R,G) then 22 bits, 14 px each, MSB first.
param([int]$X = 1400, [int]$Y = 60, [int]$Seconds = 120)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$B = 14; $BITS = 22; $MOD = [int64][math]::Pow(2, $BITS)
$f = New-Object System.Windows.Forms.Form
$f.FormBorderStyle = 'None'; $f.StartPosition = 'Manual'; $f.TopMost = $true; $f.ShowInTaskbar = $false
$f.Location = New-Object System.Drawing.Point($X, $Y); $f.ClientSize = New-Object System.Drawing.Size(((4 + $BITS) * $B + 8), ($B + 8))
$f.BackColor = [System.Drawing.Color]::FromArgb(128,128,128)
$prop = $f.GetType().GetProperty('DoubleBuffered', [Reflection.BindingFlags]'Instance,NonPublic'); $prop.SetValue($f, $true, $null)
$brushes = @{ r = [System.Drawing.Brushes]::Red; g = [System.Drawing.Brushes]::Lime; w = [System.Drawing.Brushes]::White; k = [System.Drawing.Brushes]::Black }
$f.Add_Paint({ param($s, $e)
  $t = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() % $script:MOD
  $gr = $e.Graphics
  $sent = @('r','g','r','g')
  for ($i = 0; $i -lt 4; $i++) { $gr.FillRectangle($brushes[$sent[$i]], 4 + $i * $B, 4, $B, $B) }
  for ($k = 0; $k -lt $BITS; $k++) { $bit = ($t -shr ($BITS - 1 - $k)) -band 1; $gr.FillRectangle($(if ($bit) { $brushes.w } else { $brushes.k }), 4 + (4 + $k) * $B, 4, $B, $B) }
})
$tm = New-Object System.Windows.Forms.Timer; $tm.Interval = 15
$end = (Get-Date).AddSeconds($Seconds)
$tm.Add_Tick({ if ((Get-Date) -gt $end) { $f.Close() } else { $f.Invalidate() } })
$tm.Start(); [System.Windows.Forms.Application]::Run($f)
