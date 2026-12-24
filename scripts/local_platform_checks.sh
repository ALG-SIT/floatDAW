#!/usr/bin/env bash
# macOS/Windows platform checks that no longer run on GitHub-hosted runners.
#
# macOS (default): cargo check of desktop and automation transports in this checkout,
#   then the AppKit editor-window lifecycle test (briefly shows small windows).
# --windows: also run the Windows command list on a Windows host over ssh. The commit is
#   fetched into the remote repository and checked out in a dedicated detached worktree,
#   so the remote main checkout's branch and uncommitted files are never touched.
#   Tests that inject real input need an interactive desktop, which an ssh session lacks;
#   they run as a one-shot scheduled task (/IT) in the signed-in user's session.
#
# Usage:
#   scripts/local_platform_checks.sh [--windows | --windows-only] [--ref REF] [--host HOST]
#                                    [--remote-repo PATH] [--remote-worktree PATH] [--dry-run]
#
# Environment (required with --windows; the options above override them):
#   FLOAT_WINDOWS_HOST       ssh host name of the Windows machine
#   FLOAT_WINDOWS_REPO       path of the existing Float DAW checkout on that machine
#   FLOAT_WINDOWS_WORKTREE   path of the dedicated detached worktree to create or reuse
# CARGO_TARGET_DIR / CARGO_BUILD_JOBS are honoured for the macOS part.
set -euo pipefail

run_macos=1
run_windows=0
dry_run=0
ref=HEAD
host=${FLOAT_WINDOWS_HOST:-}
remote_repo=${FLOAT_WINDOWS_REPO:-}
remote_worktree=${FLOAT_WINDOWS_WORKTREE:-}

usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --windows) run_windows=1 ;;
    --windows-only) run_windows=1; run_macos=0 ;;
    --ref) ref=${2:?--ref needs a value}; shift ;;
    --host) host=${2:?--host needs a value}; shift ;;
    --remote-repo) remote_repo=${2:?--remote-repo needs a value}; shift ;;
    --remote-worktree) remote_worktree=${2:?--remote-worktree needs a value}; shift ;;
    --dry-run) dry_run=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

if [ "$run_windows" = 1 ]; then
  missing=''
  [ -n "$host" ] || missing+=' FLOAT_WINDOWS_HOST'
  [ -n "$remote_repo" ] || missing+=' FLOAT_WINDOWS_REPO'
  [ -n "$remote_worktree" ] || missing+=' FLOAT_WINDOWS_WORKTREE'
  if [ -n "$missing" ]; then
    echo "missing required setting(s):$missing" >&2
    usage >&2
    exit 2
  fi
fi

repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"

# Keep these lists in sync with scripts/test_ci_export_manifest.py.
MACOS_CHECK='cargo check -p float-desktop -p float-runtime -p float-tools -p float-plugin -p float-plugin-sandbox --bins'
# The AppKit fixture opens real windows, so it runs here instead of on the Linux-only CI.
MACOS_APPKIT_TEST='cargo test -p float-plugin-sandbox --test mac_appkit_lifecycle'
WINDOWS_COMMANDS=(
  "$MACOS_CHECK"
  'DESKTOP cargo test -p float-plugin-sandbox --lib native_editor::windows_computer::tests::input_is_local_unicode_capable_and_rejects_foreign_focus -- --exact --test-threads=1'
  'cargo test -p float-runtime --lib acp::executable::tests::windows_npm_can_start_in_a_login_terminal -- --exact --ignored --test-threads=1'
  'cargo test -p float-engine --lib service::export_artifact_provenance_tests -- --test-threads=1'
  'cargo build -p float-self-clap'
  'cargo test -p float-plugin --test clap_scanner -- --test-threads=1'
  'cargo test -p float-clap-host-adapter -- --test-threads=1'
  'cargo test -p float-plugin-sandbox --test clap_child -- --test-threads=1'
  'VST3_DEGRADE cargo test -p float-vst3 --lib native_callback_degrade_tests::native_callbacks_reject_without_sdk_and_preserve_dimensions -- --exact'
)

if [ "$run_macos" = 1 ]; then
  if [ "$(uname -s)" != Darwin ]; then
    echo "macOS checks must run on macOS; use --windows-only elsewhere." >&2
    exit 2
  fi
  for command in "$MACOS_CHECK" "$MACOS_APPKIT_TEST"; do
    echo "==> macOS: $command"
    if [ "$dry_run" = 0 ]; then
      $command
    fi
  done
fi

[ "$run_windows" = 1 ] || exit 0

sha=$(git rev-parse --verify "$ref^{commit}")
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "warning: local tracked changes are not part of $sha; Windows checks the committed tree only." >&2
fi
case "$remote_repo$remote_worktree" in
  *"'"*) echo "remote paths must not contain single quotes" >&2; exit 2 ;;
esac

ps_commands=''
for command in "${WINDOWS_COMMANDS[@]}"; do
  if [ "${command#VST3_DEGRADE }" != "$command" ]; then
    command=${command#VST3_DEGRADE }
    ps_commands+="\$env:STEINBERG_VST3_SDK_DIR = 'missing-vst3-sdk-for-degrade-test'
Invoke-Step '$command' { $command }
Remove-Item Env:STEINBERG_VST3_SDK_DIR
"
  elif [ "${command#DESKTOP }" != "$command" ]; then
    command=${command#DESKTOP }
    ps_commands+="Invoke-DesktopStep '$command'
"
  else
    ps_commands+="Invoke-Step '$command' { $command }
"
  fi
done

ps_script="\$ErrorActionPreference = 'Continue'
\$ProgressPreference = 'SilentlyContinue'
function Say([string]\$Text) { [Console]::Out.WriteLine(\$Text) }
\$repo = '$remote_repo'
\$worktree = '$remote_worktree'
\$sha = '$sha'
function Invoke-Step([string]\$Label, [scriptblock]\$Block) {
  Say \"==> windows: \$Label\"
  & \$Block
  if (\$LASTEXITCODE -ne 0) { Say \"FAILED (\$LASTEXITCODE): \$Label\"; exit 1 }
}
# SendInput/focus tests fail with OperationFailed outside an interactive desktop.
function Invoke-DesktopStep([string]\$Command) {
  Say \"==> windows (desktop session): \$Command\"
  if (-not (Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue |
      Where-Object { \$_.UserName -like \"*\\\$env:USERNAME\" })) {
    Say \"FAILED: \$env:USERNAME must be signed in to the Windows desktop for: \$Command\"; exit 1
  }
  \$base = Join-Path \$env:TEMP 'float-platform-desktop'
  \$log = \"\$base.log\"; \$done = \"\$base.done\"; \$bat = \"\$base.cmd\"; \$task = 'FloatPlatformDesktopCheck'
  Remove-Item -LiteralPath \$log, \$done -ErrorAction SilentlyContinue
  Set-Content -Encoding ASCII -LiteralPath \$bat -Value @(
    '@echo off', \"cd /d \`\"\$worktree\`\"\", \"\$Command > \`\"\$log\`\" 2>&1\", \"echo %ERRORLEVEL% > \`\"\$done\`\"\")
  schtasks /Create /F /TN \$task /SC ONCE /ST 23:59 /IT /RU \$env:USERNAME /TR \$bat | Out-Null
  schtasks /Run /TN \$task | Out-Null
  for (\$i = 0; \$i -lt 720 -and -not (Test-Path -LiteralPath \$done); \$i++) { Start-Sleep -Seconds 5 }
  schtasks /Delete /F /TN \$task | Out-Null
  Get-Content -LiteralPath \$log -ErrorAction SilentlyContinue | ForEach-Object { Say \$_ }
  \$code = (Get-Content -LiteralPath \$done -ErrorAction SilentlyContinue | Select-Object -First 1)
  if (\$null -eq \$code -or \$code.Trim() -ne '0') { Say \"FAILED (\$code): \$Command\"; exit 1 }
}
Invoke-Step 'git fetch origin $sha' { git -C \$repo fetch --no-tags origin \$sha }
if (Test-Path -LiteralPath \$worktree) {
  \$dirty = git -C \$worktree status --porcelain
  if (\$LASTEXITCODE -ne 0) { Say \"not a git worktree: \$worktree\"; exit 1 }
  if (\$dirty) { Say \"refusing to touch uncommitted changes in \$worktree\"; \$dirty; exit 1 }
  Invoke-Step 'git checkout --detach $sha' { git -C \$worktree checkout --quiet --detach \$sha }
} else {
  Invoke-Step 'git worktree add --detach' { git -C \$repo worktree add --detach \$worktree \$sha }
}
Set-Location -LiteralPath \$worktree
Invoke-Step 'verify HEAD' { if ((git rev-parse HEAD) -ne \$sha) { cmd /c exit 1 } }
$ps_commands
Say \"windows platform checks passed for \$sha\"
"

if [ "$dry_run" = 1 ]; then
  printf '==> windows (%s, dry run):\n%s' "$host" "$ps_script"
  exit 0
fi

encoded=$(printf '%s' "$ps_script" | python3 -c 'import base64,sys; print(base64.b64encode(sys.stdin.read().encode("utf-16-le")).decode())')
echo "==> windows: $host checks $sha in $remote_worktree"
ssh -o BatchMode=yes -o ServerAliveInterval=30 -o ServerAliveCountMax=20 "$host" "powershell -NoProfile -NonInteractive -EncodedCommand $encoded"
