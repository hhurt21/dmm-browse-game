param([int]$AppPid)
$all=@(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'"); $ids=New-Object System.Collections.Generic.List[int]; $ids.Add($AppPid)
for($i=0;$i -lt $ids.Count;$i++){foreach($p in $all){if([int]$p.ParentProcessId -eq $ids[$i] -and -not $ids.Contains([int]$p.ProcessId)){$ids.Add([int]$p.ProcessId)}}}
$ws=@{}; Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess,WorkingSetPrivate | ForEach-Object {$ws[[int]$_.IDProcess]=[double]$_.WorkingSetPrivate}
$c=0;$w=0;$rc=0;$rw=0
foreach($id in $ids){$g=Get-Process -Id $id -ErrorAction SilentlyContinue; if($g){$c+=$g.PrivateMemorySize64;$w+=$ws[$id]; $cl=($all|Where-Object ProcessId -eq $id).CommandLine; if($cl -match '--type=renderer' -and $ws[$id] -gt $rw){$rw=$ws[$id];$rc=$g.PrivateMemorySize64}}}
"procs {0} | all commit {1:N0} private-ws {2:N0} | game renderer commit {3:N0} private-ws {4:N0}" -f $ids.Count,($c/1MB),($w/1MB),($rc/1MB),($rw/1MB)
