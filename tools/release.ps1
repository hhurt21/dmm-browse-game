# Cargo.toml の version を読み取り、リリース用のバージョン付きバイナリ
# target\release\browser-game-launcher-v<version>.exe と .sha256 を生成する。
# 配布パターン B：Inno Setup 6（ISCC.exe）があれば、配布用のインストーラー
# target\release\browser-game-launcher-v<version>-setup.exe と .sha256 も作る。-Publish で出すのはこの 2 つだけ。
#
# 既定では AV 誤検知を抑えるため標準の stable ビルドを使用する。
# 既定で nightly の build-std ビルド（小さく作る）を試みる。-Stable で通常ビルド（セクション結合・メタデータ除去等の過激な最適化は行わない）。
param(
  [switch]$Publish,
  [switch]$Stable,
  [string]$NotesFile = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$cargo = Get-Content (Join-Path $root "Cargo.toml") -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
  throw "Cargo.toml から version を読み取れませんでした"
}
$ver = $Matches[1]
$tag = "v$ver"
# 更新したあとに出す変更点（src/whats_new.txt）にこの版の行があるか
$wn = Join-Path $root "src\whats_new.txt"
if ((Test-Path $wn) -and -not (Select-String -Path $wn -Pattern ("^" + [regex]::Escape($ver) + "`t") -Quiet)) {
  Write-Warning "src/whats_new.txt に $ver の行がありません（更新したあとの通知が「更新しました」だけになります）"
}
$binName = "browser-game-launcher-$tag.exe"
# 同時に作る数（2026-12-13 に 2→6。空きメモリ 12GB で問題なし・SERAPHIM と同じ）
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = "6" }

function Test-Nightly {
  $list = (& rustup toolchain list 2>$null) -join "`n"
  if ($list -notmatch "nightly") { return $false }
  $src = (& rustup component list --toolchain nightly --installed 2>$null) -join "`n"
  return ($src -match "rust-src")
}

function Get-CargoTargetDir {
  try {
    $meta = (& cargo metadata --format-version 1 --no-deps 2>$null | ConvertFrom-Json)
    if ($meta.target_directory) { return $meta.target_directory }
  } catch {}
  return (Join-Path $root "target")
}

# 作った日と書いた日の新しい方。cargo が写したファイルは中身の日付が 2006 年のままのことがあるので、書いた日だけでは決めない
function Get-NewestTime($item) {
  $newest = $item.CreationTime
  $files = if ($item.PSIsContainer) { Get-ChildItem $item.FullName -Recurse -File -Force -ErrorAction SilentlyContinue } else { $item }
  foreach ($f in $files) {
    if ($f.CreationTime -gt $newest) { $newest = $f.CreationTime }
    if ($f.LastWriteTime -gt $newest) { $newest = $f.LastWriteTime }
  }
  return $newest
}

# 14 日より古い中間ファイルを、部品のフォルダごとに消す（一部だけ消すと、cargo は「できている」と思って次のビルドが失敗する）
function Prune-OldCargoCache([string]$targetDir, [int]$days = 14) {
  if (-not $targetDir -or -not (Test-Path $targetDir)) { return }
  $cutoff = (Get-Date).AddDays(-$days)
  $profiles = @("debug", "release", "x86_64-pc-windows-msvc\release", "x86_64-pc-windows-msvc\debug")
  $cacheNames = @("deps", "incremental", "build", ".fingerprint", "examples")
  foreach ($prof in $profiles) {
    $base = Join-Path $targetDir $prof
    if (-not (Test-Path $base)) { continue }
    # cargo と同じ鍵を取る。取れなければほかのビルド中なので飛ばす。掃除の間に始まったビルドは、終わるまで待ってくれる
    $locks = @()
    try {
      foreach ($f in Get-ChildItem $base -Filter ".cargo*lock" -File -Force) {
        $s = [System.IO.File]::Open($f.FullName, "Open", "ReadWrite", "ReadWrite, Delete")
        $locks += $s
        $s.Lock(0, [long]::MaxValue)
      }
      foreach ($sub in $cacheNames) {
        $dir = Join-Path $base $sub
        if (-not (Test-Path $dir)) { continue }
        $units = foreach ($item in Get-ChildItem $dir -Force -ErrorAction SilentlyContinue) {
          # 新しい cargo は build\<名前>\<16 桁>\ が 1 部品。前の cargo は build\<名前-16 桁>\ が 1 部品
          $kids = if ($item.PSIsContainer) { @(Get-ChildItem $item.FullName -Force -ErrorAction SilentlyContinue) } else { @() }
          $nested = $kids.Count -gt 0 -and @($kids | Where-Object { -not $_.PSIsContainer -or $_.Name -notmatch '^[0-9a-f]{16}$' }).Count -eq 0
          if ($nested) { $kids } else { $item }
        }
        $units | Where-Object { (Get-NewestTime $_) -lt $cutoff } |
          ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue }
      }
    } catch [System.IO.IOException] {
      Write-Host "ほかのビルドが使っているので、掃除を飛ばしました: $base"
    } finally {
      foreach ($s in $locks) { $s.Dispose() }
    }
  }
}

Push-Location $root
try {
  cargo clippy --all-targets -- -D warnings
  if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

  # テストは開発用の設定で（最適化つきで作り直すのに 44 秒かかっていた → 4 秒。2026-12-13）
  cargo test
  if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

  $sharedTarget = Get-CargoTargetDir
  $slimDir = Join-Path (Split-Path -Parent $root) "_cargo-target-slim"
  $useSlim = (-not $Stable) -and (Test-Nightly)
  if ((-not $Stable) -and -not $useSlim) {
    Write-Output "nightly（rust-src 付き）が無いので stable でビルドします。"
  }

  if ($useSlim) {
    & (Join-Path $PSScriptRoot "build_slim.ps1") -TargetDir $slimDir
    $src = Join-Path $slimDir "x86_64-pc-windows-msvc\release\browser-game-launcher.exe"
  } else {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $src = Join-Path $sharedTarget "release\browser-game-launcher.exe"
  }

  $dst = Join-Path $root "target\release\$binName"
  New-Item -ItemType Directory -Force (Join-Path $root "target\release") | Out-Null
  Get-ChildItem (Join-Path $root "target\release\browser-game-launcher-v*.exe") -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -ne $binName } |
    ForEach-Object { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue }
  Copy-Item $src $dst -Force
  $mb = [math]::Round((Get-Item $dst).Length / 1MB, 3)
  $kind = if ($useSlim) { "slim/nightly" } else { "stable" }
  Write-Output "Built: $dst ($mb MB, $kind)"

  $sha = (Get-FileHash -Algorithm SHA256 $dst).Hash.ToLower()
  $shaFile = "$dst.sha256"
  [System.IO.File]::WriteAllText($shaFile, "$sha  $binName`n")
  Write-Output "SHA256: $sha"

  # 配布パターン B：インストーラー
  $iscc = @(
    (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
  ) | Where-Object { Test-Path $_ } | Select-Object -First 1
  $setupName = "browser-game-launcher-$tag-setup.exe"
  $setup = Join-Path $root "target\release\$setupName"
  if ($iscc) {
    & $iscc "/DAppVersion=$ver" "/DSourceExe=$src" (Join-Path $root "installer\browser-game-launcher.iss")
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
    $setupSha = (Get-FileHash -Algorithm SHA256 $setup).Hash.ToLower()
    [System.IO.File]::WriteAllText("$setup.sha256", "$setupSha  $setupName`n")
    Write-Output "Setup: $setup"
    Write-Output "SHA256 (setup): $setupSha"
  } elseif ($Publish) {
    throw "Inno Setup 6（ISCC.exe）が見つかりません。公開版はインストーラーだけを出すので、入れてからやり直してください"
  } else {
    Write-Warning "Inno Setup 6（ISCC.exe）が見つからないので、インストーラーは作っていません（exe だけ作りました）"
  }

  if ($Publish) {
    $args = @("release", "create", $tag, $setup, "$setup.sha256", "--title", $tag, "--draft")
    if ($NotesFile) { $args += @("--notes-file", $NotesFile) } else { $args += "--generate-notes" }
    & gh @args
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
  }
  Prune-OldCargoCache $sharedTarget 14
  Prune-OldCargoCache $slimDir 14
} finally {
  Pop-Location
}
