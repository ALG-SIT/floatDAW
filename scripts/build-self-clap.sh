#!/bin/sh
set -eu

cargo build --release -p float-self-clap
mkdir -p dist
case "$(uname -s)" in
  Darwin) source="target/release/libfloat_self_clap.dylib" ;;
  Linux) source="target/release/libfloat_self_clap.so" ;;
  MINGW*|MSYS*|CYGWIN*) source="target/release/float_self_clap.dll" ;;
  *) echo "unsupported platform" >&2; exit 1 ;;
esac
cp "$source" "dist/FloatDSP.clap"
printf '%s\n' "dist/FloatDSP.clap"
