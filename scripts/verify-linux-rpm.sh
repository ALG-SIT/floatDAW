#!/usr/bin/env bash
# Run as root in a fresh, disposable Fedora 44 container. Never use on a workstation.
set -euo pipefail
usage="usage: $0 [--install-only] <float-daw.rpm> [adelay.vst3 fixture]"
install_only=0
if [[ ${1:-} == --install-only ]]; then
  install_only=1
  shift
fi
rpm_file=$(realpath "${1:?$usage}")
fixture=${2:-}
((install_only)) || fixture=$(realpath "${fixture:?$usage}")
scripts=$(cd "$(dirname "$0")" && pwd)

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
# shellcheck disable=SC1091
source /etc/os-release
[[ $EUID == 0 && $ID == fedora && $VERSION_ID == 44 && (-e /run/.containerenv || -e /.dockerenv) ]] ||
  fail 'run inside a disposable Fedora 44 container as root'
[[ $(rpm -qp --queryformat '%{NAME} %{ARCH}' "$rpm_file") == 'float-daw x86_64' ]] ||
  fail 'expected x86_64 float-daw RPM'
if rpm -q float-daw || [[ -e '/usr/lib/Float DAW' ]]; then
  fail 'float-daw is already present; use a clean container'
fi
# The product transaction happens first: installing GUI/test libraries ahead
# of time would hide missing RPM Requires or missing MIME/desktop triggers.
dnf -y --setopt=install_weak_deps=False install "$rpm_file"
rpm -q float-daw
files=$(rpm -ql float-daw)
bash "$scripts/verify-linux-native-payload.sh" --layout /usr
for name in float-desktop float-headless floatctl float-plugin-host float-vst3-scanner float-mp3-encoder; do
  dependencies=$(ldd "/usr/bin/$name")
  printf '%s dependencies:\n%s\n' "$name" "$dependencies"
  [[ $dependencies != *'not found'* ]] || fail "dependencies unresolved for $name"
done

# Utilities for the test itself, after native payload and dependency checks.
dnf -y --setopt=install_weak_deps=False install util-linux python3 python3-gobject-base
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
chown nobody "$work"
export HOME=$work XDG_DATA_HOME=$work/data XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache
export XDG_CURRENT_DESKTOP=GNOME
as_user() { runuser -u nobody -- env HOME="$work" "$@"; }
as_user bash "$scripts/verify-linux-file-association.sh" --system-rpm
if ((!install_only)); then
  as_user bash "$scripts/verify-linux-native-payload.sh" /usr "$fixture"
fi

dnf -y --setopt=clean_requirements_on_remove=False remove float-daw
if rpm -q float-daw; then
  fail 'float-daw remains registered in the RPM database'
fi
while IFS= read -r path; do
  [[ ! -e $path && ! -L $path ]] || fail "RPM left behind: $path"
done <<<"$files"
sample="$work/removed.floatproj"
printf '{}' >"$sample"
[[ $(as_user xdg-mime query filetype "$sample") != application/x-floatdaw-project ]] ||
  fail 'old MIME type is still registered after removal'
[[ -z $(as_user xdg-mime query default application/x-floatdaw-project || true) ]] ||
  fail 'old default application is still registered after removal'
echo 'Fedora 44 RPM dependency resolution, association and removal verified'
