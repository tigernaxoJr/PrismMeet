# Average GPU engine utilisation (per engine type) of two process trees over a period.
# Prints JSON: { a: { "3d": %, "videoencode": %, ... }, b: {...}, samples: n }
param([string]$APids, [string]$BPids, [int]$Seconds = 60)
$a = @{}; foreach ($p in $APids.Split(',')) { if ($p) { $a[[int]$p] = $true } }
$b = @{}; foreach ($p in $BPids.Split(',')) { if ($p) { $b[[int]$p] = $true } }
# Resolve only the counter instances of our processes once; sampling them is then cheap.
$paths = (Get-Counter -ListSet 'GPU Engine').PathsWithInstances | Where-Object {
  $_ -like '*Utilization Percentage' -and $_ -match 'pid_(\d+)_' -and ($a.ContainsKey([int]$Matches[1]) -or $b.ContainsKey([int]$Matches[1]))
}
$sum = @{ a = @{}; b = @{} }; $n = 0
if ($paths) {
  $sets = Get-Counter -Counter $paths -SampleInterval 1 -MaxSamples $Seconds -ErrorAction SilentlyContinue
  foreach ($set in $sets) {
    $n++
    foreach ($s in $set.CounterSamples) {
      if ($s.InstanceName -notmatch 'pid_(\d+)_.*engtype_(.+)$') { continue }
      $p = [int]$Matches[1]; $eng = $Matches[2]
      $who = if ($a.ContainsKey($p)) { 'a' } else { 'b' }
      $sum[$who][$eng] = [double]$sum[$who][$eng] + $s.CookedValue
    }
  }
}
$out = @{ samples = $n; instances = @($paths).Count; a = @{}; b = @{} }
foreach ($w in 'a', 'b') { foreach ($k in $sum[$w].Keys) { $out[$w][$k] = [math]::Round($sum[$w][$k] / [math]::Max($n, 1), 2) } }
$out | ConvertTo-Json -Compress
