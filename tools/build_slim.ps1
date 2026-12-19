# 配布用の小さい exe を作る（nightly で標準ライブラリごと作り直す）。tools\release.ps1 と .github\workflows の両方が呼ぶ。
# 圧縮ソフト（UPX など）は使わない。できる場所：<TargetDir>\x86_64-pc-windows-msvc\release\browser-game-launcher.exe
param(
  [Parameter(Mandatory = $true)][string]$TargetDir,
  [string]$Toolchain = "nightly"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$oldFlags = $env:RUSTFLAGS
$oldTarget = $env:CARGO_TARGET_DIR
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
Push-Location $root
try {
  $env:CARGO_TARGET_DIR = $TargetDir
  $env:RUSTFLAGS = "-C control-flow-guard=yes -C link-arg=/OPT:REF -C link-arg=/OPT:ICF=100 -C link-arg=/DEBUG:NONE -C link-arg=/GUARD:CF -C link-arg=/CETCOMPAT --remap-path-prefix=$root=. --remap-path-prefix=$cargoHome=C:\cargo -Z location-detail=none -Z fmt-debug=none -Z trap-unreachable=no -Z inline-mir=no -Z merge-functions=trampolines -C lto=fat -Z virtual-function-elimination=yes -Z cross-crate-inline-threshold=0 -Z share-generics=yes -C llvm-args=-inline-threshold=0 -C llvm-args=-inlinehint-threshold=0 -Zunstable-options -Cpanic=immediate-abort"
  cargo "+$Toolchain" build --release --target x86_64-pc-windows-msvc -Z build-std=std,panic_abort -Z build-std-features=optimize_for_size
  if ($LASTEXITCODE -ne 0) { throw "cargo +$Toolchain build failed" }
} finally {
  $env:RUSTFLAGS = $oldFlags
  $env:CARGO_TARGET_DIR = $oldTarget
  Pop-Location
}
