param([int]$AppPid,[string]$Lad,[int]$Diag=0)
$all=@(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'"); $ids=New-Object System.Collections.Generic.List[int]; $ids.Add($AppPid)
$pipe=0;$byudd=0
foreach($p in $all){if($p.CommandLine -match "--mojo-named-platform-channel-pipe=$AppPid\."){$pipe++;if(-not $ids.Contains([int]$p.ProcessId)){$ids.Add([int]$p.ProcessId)}}}
for($i=0;$i -lt $ids.Count;$i++){foreach($p in $all){if([int]$p.ParentProcessId -eq $ids[$i] -and -not $ids.Contains([int]$p.ProcessId)){$ids.Add([int]$p.ProcessId)}}}
$tree=$ids.Count
foreach($p in $all){if($p.CommandLine -and $p.CommandLine.Contains($Lad+'\')){$byudd++;if(-not $ids.Contains([int]$p.ProcessId)){$ids.Add([int]$p.ProcessId)}}}
if($Diag){foreach($p in $all){"DIAG app=$AppPid pid=$($p.ProcessId) ppid=$($p.ParentProcessId) cmdnull=$($null -eq $p.CommandLine) $(([string]$p.CommandLine) -replace '--(disable|enable)-features=\S+','')"}}
$ws=@{}; Get-CimInstance Win32_PerfRawData_PerfProc_Process -Property IDProcess,WorkingSetPrivate | ForEach-Object {$ws[[int]$_.IDProcess]=[double]$_.WorkingSetPrivate}
$c=0;$w=0;$rc=0;$rw=0
foreach($id in $ids){$g=Get-Process -Id $id -ErrorAction SilentlyContinue; if($g){$c+=$g.PrivateMemorySize64;$w+=$ws[$id]; $cl=($all|Where-Object ProcessId -eq $id).CommandLine; if($cl -match '--type=renderer' -and $ws[$id] -gt $rw){$rw=$ws[$id];$rc=$g.PrivateMemorySize64}}}
"procs {0} (all {5} pipe {6} tree {7} udd {8}) | all commit {1:N0} private-ws {2:N0} | game renderer commit {3:N0} private-ws {4:N0}" -f $ids.Count,($c/1MB),($w/1MB),($rc/1MB),($rw/1MB),$all.Count,$pipe,$tree,$byudd
