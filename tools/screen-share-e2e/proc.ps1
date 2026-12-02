# Prints CPU seconds (user+kernel) and private working set (MB) of a process tree as JSON.
param([int]$RootPid)
$all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, KernelModeTime, UserModeTime, WorkingSetSize, PrivatePageCount, Name
$kids = @{}
foreach ($p in $all) { if (-not $kids.ContainsKey([int]$p.ParentProcessId)) { $kids[[int]$p.ParentProcessId] = @() }; $kids[[int]$p.ParentProcessId] += $p }
$tree = @(); $queue = @($all | Where-Object { $_.ProcessId -eq $RootPid })
while ($queue.Count -gt 0) { $p = $queue[0]; $queue = @($queue | Select-Object -Skip 1); $tree += $p; if ($kids.ContainsKey([int]$p.ProcessId)) { $queue += $kids[[int]$p.ProcessId] } }
$cpu = ($tree | Measure-Object -Property KernelModeTime -Sum).Sum + ($tree | Measure-Object -Property UserModeTime -Sum).Sum
$ws = ($tree | Measure-Object -Property WorkingSetSize -Sum).Sum
$priv = ($tree | Measure-Object -Property PrivatePageCount -Sum).Sum
[pscustomobject]@{ cpu_s = $cpu / 1e7; ws_mb = [math]::Round($ws / 1MB, 1); private_mb = [math]::Round($priv / 1MB, 1); procs = $tree.Count; cores = [Environment]::ProcessorCount } | ConvertTo-Json -Compress
