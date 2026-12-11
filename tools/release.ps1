# Cargo.toml の version を読み取り、リリース用のバージョン付きバイナリ
# target\release\play-cockpit-v<version>.exe と .sha256 を生成する。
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
$binName = "play-cockpit-$tag.exe"
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = "2" }

function Test-Nightly {
  $list = (& rustup toolchain list 2>$null) -join "`n"
  if ($list -notmatch "nightly") { return $false }
  $src = (& rustup component list --toolchain nightly --installed 2>$null) -join "`n"
  return ($src -match "rust-src")
}

Push-Location $root
try {
  cargo clippy --all-targets -- -D warnings
  if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

  cargo test --release
  if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

  $useSlim = (-not $Stable) -and (Test-Nightly)
  if ((-not $Stable) -and -not $useSlim) {
    Write-Output "nightly（rust-src 付き）が無いので stable でビルドします。"
  }

  if ($useSlim) {
    $oldFlags = $env:RUSTFLAGS
    $oldTarget = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = Join-Path $root "target-slim"
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $env:RUSTFLAGS = "-C control-flow-guard=yes -C link-arg=/OPT:REF -C link-arg=/OPT:ICF -C link-arg=/GUARD:CF -C link-arg=/CETCOMPAT --remap-path-prefix=$root=. --remap-path-prefix=$cargoHome=C:\cargo -Z location-detail=none -Z fmt-debug=none -Zunstable-options -Cpanic=immediate-abort"
    try {
      cargo +nightly build --release --target x86_64-pc-windows-msvc -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
      if ($LASTEXITCODE -ne 0) { throw "cargo +nightly build failed" }
    } finally {
      $env:RUSTFLAGS = $oldFlags
      $env:CARGO_TARGET_DIR = $oldTarget
    }
    $src = Join-Path $root "target-slim\x86_64-pc-windows-msvc\release\play-cockpit.exe"
  } else {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $src = Join-Path $root "target\release\play-cockpit.exe"
  }

  $dst = Join-Path $root "target\release\$binName"
  New-Item -ItemType Directory -Force (Join-Path $root "target\release") | Out-Null
  Get-ChildItem (Join-Path $root "target\release\play-cockpit-v*.exe") -ErrorAction SilentlyContinue |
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

  if ($Publish) {
    $args = @("release", "create", $tag, $dst, $shaFile, "--title", $tag, "--draft")
    if ($NotesFile) { $args += @("--notes-file", $NotesFile) } else { $args += "--generate-notes" }
    & gh @args
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
  }
} finally {
  Pop-Location
}
