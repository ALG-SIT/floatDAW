#!/bin/sh
set -eu

cargo build -p float-self-clap
case "$(uname -s)" in
  Darwin) binary="$PWD/target/debug/libfloat_self_clap.dylib" ;;
  Linux) binary="$PWD/target/debug/libfloat_self_clap.so" ;;
  MINGW*|MSYS*|CYGWIN*) binary="$PWD/target/debug/float_self_clap.dll" ;;
  *) echo "unsupported platform" >&2; exit 1 ;;
esac
FLOAT_SELF_CLAP_PATH="$binary" \
  cargo test -p float-self-clap --test host_roundtrip -- --exact --nocapture
