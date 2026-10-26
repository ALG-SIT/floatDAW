<#
.SYNOPSIS
  Float DAW の Windows インストーラー（NSIS .exe / MSI）をローカルでビルドする。

.DESCRIPTION
  CI の Release workflow (.github/workflows/release.yml) と同じ手順をローカルで再現する。
  Windows 上でのネイティブビルド専用。macOS / Linux からのクロスコンパイルは
  aws-lc-sys と blake3 が MSVC ヘッダとアセンブラを要求するため成立しない
  （docs/windows_build.md 参照）。

.PARAMETER SkipInstall
  bun install --frozen-lockfile を省略する。node_modules が最新であることが分かっている場合のみ。

.PARAMETER DebugBundle
  デバッグプロファイルでバンドルする。ビルドは速いが配布してはならない。

  なお VST3 SDKブリッジは `bun run bundle`（prepare-sidecars）が既定で必須化し、
  stageしたスキャナ実物の `--capabilities` で検証する。SDK無しの開発用ビルドに限り
  `FLOAT_ALLOW_STUB_VST3=1` を指定する（docs/windows_build.md 参照）。

.EXAMPLE
  pwsh -File scripts/build_windows_installer.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipInstall,
    [switch]$DebugBundle
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# $IsWindows は PowerShell 7 以降にしか無く、Strict モードの 5.1 では参照自体が失敗する。
if ($env:OS -ne 'Windows_NT') {
    throw 'This script builds Windows installers natively and must run on Windows.'
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$desktop = Join-Path $repoRoot 'apps/desktop'

function Assert-Command {
    param([string]$Name, [string]$Hint)
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "$Name not found on PATH. $Hint"
    }
}

Assert-Command -Name 'cargo' -Hint 'Install Rust via https://rustup.rs (MSVC toolchain).'
Assert-Command -Name 'bun' -Hint 'Install Bun 1.4.4.'
Assert-Command -Name 'node' -Hint 'Install Node.js 22 or newer.'

if ([string]::IsNullOrWhiteSpace($env:MSYS2_LOCATION)) {
    throw 'MSYS2_LOCATION is required. Set it to your MSYS2 installation root (for example C:\msys64). See docs/windows_build.md.'
}
foreach ($tool in @('usr\bin\bash.exe', 'usr\bin\cygpath.exe', 'usr\bin\make.exe', 'usr\bin\tar.exe', 'ucrt64\bin\gcc.exe', 'ucrt64\bin\pkgconf.exe', 'ucrt64\bin\objdump.exe')) {
    if (-not (Test-Path -LiteralPath (Join-Path $env:MSYS2_LOCATION $tool) -PathType Leaf)) {
        throw "MSYS2 UCRT64 tool is missing: $tool. Install the packages in docs/windows_build.md."
    }
}

# Tauri と aws-lc-sys は MSVC のリンカとヘッダを必要とする。link.exe が無い状態で
# 走らせると、20 分以上コンパイルしてからリンク段階で落ちる。
if (-not (Get-Command 'link.exe' -ErrorAction SilentlyContinue)) {
    Write-Warning 'link.exe not on PATH. Run this from a "Developer PowerShell for VS" prompt, or install the Visual Studio "Desktop development with C++" workload.'
}

$targets = & rustup target list --installed
if ($targets -notcontains 'x86_64-pc-windows-msvc') {
    throw 'Rust target x86_64-pc-windows-msvc is not installed. Run: rustup target add x86_64-pc-windows-msvc'
}

Push-Location $desktop
try {
    if (-not $SkipInstall) {
        # worktree 間で node_modules を共有しない規約に従い、必ず lockfile から入れ直す。
        & bun install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) { throw 'bun install --frozen-lockfile failed.' }
    }

    $bundleArgs = @('run', 'bundle')
    if ($DebugBundle) { $bundleArgs += '--debug' }
    & bun @bundleArgs
    if ($LASTEXITCODE -ne 0) { throw 'tauri build failed.' }
}
finally {
    Pop-Location
}

if (-not $DebugBundle) {
    & (Join-Path $PSScriptRoot 'test_windows_subsystem.ps1')
}

# $profile は PowerShell の自動変数なので別名を使う。
$profileName = if ($DebugBundle) { 'debug' } else { 'release' }
# cargo workspace なので成果物は workspace ルートの target/ に出る。
$bundleDir = Join-Path $repoRoot "target/$profileName/bundle"

Write-Host ''
Write-Host 'Installers:' -ForegroundColor Green
Get-ChildItem -Path $bundleDir -Recurse -Include '*.exe', '*.msi' -ErrorAction SilentlyContinue |
    ForEach-Object { Write-Host "  $($_.FullName)" }
