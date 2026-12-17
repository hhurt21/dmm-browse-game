<#
.SYNOPSIS
  #58 長時間プレイのメモリ・GPU メモリ・GDI/USER の数を一定の間隔で CSV に残す（3 つのアプリで同じスクリプト）。

.DESCRIPTION
  アプリ本体のプロセスと、同じ --user-data-dir を使う WebView2（msedgewebview2.exe）をまとめて数える。
  1 行ごとに：時刻・経過分・プロセス数・コミット（MB）・ワーキングセット（MB）・GPU 専用メモリ（MB）・GDI・USER。
  最後に「1 時間後 → 終わり」の増え方を表示する（漏れの目安。1 時間までは読み込みで増えるのが普通）。

  何も変えない・何も送らない。読むのは Windows のプロセス情報と性能カウンターだけ。

.EXAMPLE
  # アプリを起動してから（PID はタスク マネージャーの「詳細」で見る）
  pwsh -File tools\bench_monitor.ps1 -AppPid 12345 -UserDataDir "$env:LOCALAPPDATA\BrowserGameLauncher\WebView2"

.EXAMPLE
  # 10 分だけ 10 秒ごと（動作確認用）
  pwsh -File tools\bench_monitor.ps1 -AppPid 12345 -UserDataDir "$env:LOCALAPPDATA\BrowserGameLauncher\WebView2" -IntervalSec 10 -DurationMin 10
#>
param(
    [Parameter(Mandatory = $true)][int]$AppPid,
    [Parameter(Mandatory = $true)][string]$UserDataDir,
    [int]$IntervalSec = 60,
    [int]$DurationMin = 240,
    [string]$Out = ""
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

if (-not ("BenchMonitor.Gui" -as [type])) {
    Add-Type -Namespace BenchMonitor -Name Gui -MemberDefinition @'
[DllImport("user32.dll")] public static extern uint GetGuiResources(System.IntPtr hProcess, uint uiFlags);
'@
}

if ($Out -eq "") {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $Out = Join-Path (Get-Location) "bench_monitor-$AppPid-$stamp.csv"
}

# 比べやすいように、末尾の \ を外して小文字にしておく
$udd = $UserDataDir.TrimEnd('\').ToLowerInvariant()

function Get-TargetProcesses {
    $all = Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue
    $ids = @($AppPid)
    foreach ($p in @($all)) {
        if ($null -eq $p -or $null -eq $p.CommandLine) { continue }
        $cl = $p.CommandLine.ToLowerInvariant()
        if ($cl.Contains("--user-data-dir=`"$udd`"") -or $cl.Contains("--user-data-dir=$udd ") -or $cl.EndsWith("--user-data-dir=$udd")) {
            $ids += [int]$p.ProcessId
        }
    }
    return $ids | Select-Object -Unique
}

function Get-GpuDedicatedMB([int[]]$ids) {
    # 「GPU Process Memory」はプロセスごとに pid_<番号>_luid_... の名前で出る。取れない PC では空にする
    try {
        $samples = (Get-Counter '\GPU Process Memory(*)\Dedicated Usage' -ErrorAction Stop).CounterSamples
    } catch {
        return ""
    }
    $sum = 0.0
    foreach ($s in $samples) {
        if ($s.InstanceName -match '^pid_(\d+)_') {
            if ($ids -contains [int]$Matches[1]) { $sum += $s.CookedValue }
        }
    }
    return [math]::Round($sum / 1MB, 1)
}

function Get-Sample([datetime]$t0) {
    $ids = Get-TargetProcesses
    $commit = 0.0; $ws = 0.0; $alive = 0
    foreach ($id in $ids) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($null -eq $p) { continue }
        $alive++
        $commit += $p.PrivateMemorySize64
        $ws += $p.WorkingSet64
    }
    $gdi = ""; $user = ""
    $app = Get-Process -Id $AppPid -ErrorAction SilentlyContinue
    if ($null -ne $app) {
        $gdi = [BenchMonitor.Gui]::GetGuiResources($app.Handle, 0)
        $user = [BenchMonitor.Gui]::GetGuiResources($app.Handle, 1)
    }
    [pscustomobject]@{
        time          = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        elapsed_min   = [math]::Round(((Get-Date) - $t0).TotalMinutes, 1)
        processes     = $alive
        commit_mb     = [math]::Round($commit / 1MB, 1)
        workingset_mb = [math]::Round($ws / 1MB, 1)
        gpu_dedicated_mb = Get-GpuDedicatedMB $ids
        gdi           = $gdi
        user          = $user
        app_alive     = ($null -ne $app)
    }
}

if ($null -eq (Get-Process -Id $AppPid -ErrorAction SilentlyContinue)) {
    Write-Error "PID $AppPid のプロセスが見つかりません"
}

Write-Host "記録先: $Out"
Write-Host "間隔 $IntervalSec 秒・$DurationMin 分（Ctrl+C で止められます。そこまでの分は残ります）"
$t0 = Get-Date
$end = $t0.AddMinutes($DurationMin)
$rows = New-Object System.Collections.Generic.List[object]
while ((Get-Date) -lt $end) {
    $row = Get-Sample $t0
    $rows.Add($row)
    $row | Export-Csv -Path $Out -NoTypeInformation -Append -Encoding utf8
    Write-Host ("{0}  {1,6} 分  proc {2,2}  commit {3,8} MB  ws {4,8} MB  gpu {5,7}  gdi {6,5}  user {7,5}" -f `
        $row.time, $row.elapsed_min, $row.processes, $row.commit_mb, $row.workingset_mb, $row.gpu_dedicated_mb, $row.gdi, $row.user)
    if (-not $row.app_alive) {
        Write-Host "アプリが終了したので止めます"
        break
    }
    Start-Sleep -Seconds $IntervalSec
}

# 1 時間後 → 最後 の増え方
$base = $rows | Where-Object { $_.elapsed_min -ge 60 } | Select-Object -First 1
$last = $rows | Select-Object -Last 1
if ($null -ne $base -and $null -ne $last -and $last.elapsed_min -gt $base.elapsed_min) {
    $hours = ($last.elapsed_min - $base.elapsed_min) / 60.0
    Write-Host ""
    Write-Host ("1 時間後 → 終わり（{0:N1} 時間）の増え方" -f $hours)
    Write-Host ("  コミット      {0:+0.0;-0.0} MB（1 時間あたり {1:+0.0;-0.0} MB）" -f ($last.commit_mb - $base.commit_mb), (($last.commit_mb - $base.commit_mb) / $hours))
    Write-Host ("  ワーキングセット {0:+0.0;-0.0} MB" -f ($last.workingset_mb - $base.workingset_mb))
    if ($base.gpu_dedicated_mb -ne "" -and $last.gpu_dedicated_mb -ne "") {
        Write-Host ("  GPU 専用      {0:+0.0;-0.0} MB" -f ($last.gpu_dedicated_mb - $base.gpu_dedicated_mb))
    }
    if ($base.gdi -ne "" -and $last.gdi -ne "") {
        Write-Host ("  GDI {0:+0;-0}  USER {1:+0;-0}" -f ($last.gdi - $base.gdi), ($last.user - $base.user))
    }
} else {
    Write-Host "1 時間に届かなかったので、増え方は出していません"
}
