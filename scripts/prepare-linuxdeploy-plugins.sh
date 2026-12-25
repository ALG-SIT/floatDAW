#!/usr/bin/env bash
# Tauri CLI 2.11.2 otherwise downloads both scripts from mutable raw URLs.
set -euo pipefail
cache=${XDG_CACHE_HOME:-$HOME/.cache}/tauri
mkdir -p "$cache"
stage=$(mktemp -d "$cache/.linuxdeploy.XXXXXX")
trap 'rm -rf "$stage"' EXIT
fetch() {
  local plugin=$1 ref=$2 digest=$3
  local name="linuxdeploy-plugin-$plugin"
  curl --fail --silent --show-error --retry 3 --max-time 60 \
    --header 'Accept: application/vnd.github.raw+json' \
    "https://api.github.com/repos/tauri-apps/$name/contents/$name.sh?ref=$ref" \
    --output "$stage/$name.sh"
  (cd "$stage" && printf '%s  %s.sh\n' "$digest" "$name" | sha256sum --check)
  chmod 755 "$stage/$name.sh"
  mv -fT "$stage/$name.sh" "$cache/$name.sh"
}
fetch gtk dda522bce37387f1b853d9095713bfaa924c8423 \
  7804c9eef13e59bf2783aad9882ef9db8f3f3f9e8d631874b1d348d550a3693f
fetch gstreamer 2a2e67491c32995a3f279ad0ecbe77abd512b42a \
  c107b49d84edbffc6ab226ed1007e0626a4f7aa2c3a36b7782bef62351d49e94
