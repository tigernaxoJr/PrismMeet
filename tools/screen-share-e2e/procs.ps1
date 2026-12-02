# Prints the PIDs of a process tree (root + all descendants), comma-separated.
param([int]$RootPid)
$all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId
$set = @($RootPid); $changed = $true
while ($changed) {
  $changed = $false
  foreach ($p in $all) { if ($set -contains [int]$p.ParentProcessId -and -not ($set -contains [int]$p.ProcessId)) { $set += [int]$p.ProcessId; $changed = $true } }
}
$set -join ','
