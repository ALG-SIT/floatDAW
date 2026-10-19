#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: build-ffmpeg.sh <source-root> <build-root> <target-triple> <platform>" >&2
  exit 2
fi

SOURCE_ROOT="$(cd "$1" && pwd)"
mkdir -p "$2"
BUILD_ROOT="$(cd "$2" && pwd)"
TARGET_TRIPLE="$3"
PLATFORM="$4"
FFMPEG_VERSION="9.0.2"
LAME_VERSION="3.100"

FFMPEG_SOURCE="$SOURCE_ROOT/ffmpeg-$FFMPEG_VERSION"
LAME_SOURCE="$SOURCE_ROOT/lame-$LAME_VERSION"
BUILD_DIR="$BUILD_ROOT/$TARGET_TRIPLE"
LAME_BUILD="$BUILD_DIR/lame-build"
LAME_PREFIX="$BUILD_DIR/lame-install"
FFMPEG_BUILD="$BUILD_DIR/ffmpeg-build"
INSTALL_DIR="$BUILD_DIR/install"

for source in "$FFMPEG_SOURCE/configure" "$LAME_SOURCE/configure"; do
  if [[ ! -f "$source" ]]; then
    echo "required source tree is missing: $source" >&2
    exit 1
  fi
done

rm -rf "$LAME_BUILD" "$LAME_PREFIX" "$FFMPEG_BUILD" "$INSTALL_DIR"
mkdir -p "$LAME_BUILD" "$LAME_PREFIX" "$FFMPEG_BUILD" "$INSTALL_DIR"

JOBS="${FLOAT_FFMPEG_JOBS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)}"
if [[ ! "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
  echo "FLOAT_FFMPEG_JOBS must be a positive integer" >&2
  exit 2
fi

EXTRA_LDFLAGS="-L$LAME_PREFIX/lib"
EXTRA_CFLAGS="-I$LAME_PREFIX/include"
LAME_HOST=""
FFMPEG_HOST_FLAGS=()
if [[ "$PLATFORM" == "darwin" ]]; then
  MACOS_DEPLOYMENT_TARGET="${FLOAT_MACOS_DEPLOYMENT_TARGET:-11.0}"
  if [[ ! "$MACOS_DEPLOYMENT_TARGET" =~ ^[0-9]+\.[0-9]+$ ]]; then
    echo "FLOAT_MACOS_DEPLOYMENT_TARGET must be a major.minor version" >&2
    exit 2
  fi
  export MACOSX_DEPLOYMENT_TARGET="$MACOS_DEPLOYMENT_TARGET"
  MIN_VERSION_FLAG="-mmacosx-version-min=$MACOS_DEPLOYMENT_TARGET"
  export CFLAGS="${CFLAGS:+$CFLAGS }$MIN_VERSION_FLAG"
  export LDFLAGS="${LDFLAGS:+$LDFLAGS }$MIN_VERSION_FLAG"
  EXTRA_CFLAGS="$EXTRA_CFLAGS $MIN_VERSION_FLAG"
  EXTRA_LDFLAGS="$EXTRA_LDFLAGS $MIN_VERSION_FLAG"
fi
if [[ "$PLATFORM" == "win32" ]]; then
  case "$TARGET_TRIPLE" in
    x86_64-*) ARCH=x86_64 ;;
    aarch64-*) ARCH=aarch64 ;;
    *) echo "unsupported Windows FFmpeg target: $TARGET_TRIPLE" >&2; exit 1 ;;
  esac
  export CC="${CC:-gcc}"
  COMPILER_NAME="$(basename "$CC")"
  if [[ "$COMPILER_NAME" == *-gcc ]]; then
    CROSS_PREFIX="${CC%-gcc}-"
    LAME_HOST="$(basename "${CROSS_PREFIX%-}")"
    export AR="${AR:-${CROSS_PREFIX}ar}"
    export RANLIB="${RANLIB:-${CROSS_PREFIX}ranlib}"
  else
    export AR="${AR:-ar}"
    export RANLIB="${RANLIB:-ranlib}"
  fi
  export PKG_CONFIG="${PKG_CONFIG:-pkgconf}"
  FFMPEG_HOST_FLAGS+=(--target-os=mingw32 --arch="$ARCH" --cc="$CC" --ar="$AR" --ranlib="$RANLIB")
  if [[ -n "$LAME_HOST" ]]; then FFMPEG_HOST_FLAGS+=("--cross-prefix=$CROSS_PREFIX"); fi
  EXTRA_LDFLAGS="$EXTRA_LDFLAGS -static -static-libgcc"
fi

if [[ -n "$LAME_HOST" ]]; then
  (
    cd "$LAME_BUILD"
    "$LAME_SOURCE/configure" \
      --prefix="$LAME_PREFIX" \
      --disable-shared \
      --enable-static \
      --disable-frontend \
      --disable-decoder \
      --host="$LAME_HOST"
    make -j"$JOBS"
    make install
  )
else
  (
    cd "$LAME_BUILD"
    "$LAME_SOURCE/configure" \
      --prefix="$LAME_PREFIX" \
      --disable-shared \
      --enable-static \
      --disable-frontend \
      --disable-decoder
    make -j"$JOBS"
    make install
  )
fi

CONFIGURE_FLAGS=(
  --prefix="$INSTALL_DIR"
  --disable-shared
  --enable-static
  --disable-debug
  --disable-doc
  --disable-autodetect
  --disable-network
  --disable-avdevice
  --disable-swscale
  --disable-gpl
  --disable-version3
  --disable-nonfree
  --disable-x86asm
  --disable-everything
  --disable-programs
  --enable-ffmpeg
  --disable-ffprobe
  --enable-avcodec
  --enable-avformat
  --enable-avfilter
  --enable-swresample
  --enable-avutil
  --enable-decoder=pcm_f32le
  --enable-encoder=aac,flac,libmp3lame
  --enable-demuxer=pcm_f32le
  --enable-muxer=adts,flac,ipod,mp3
  --enable-filter=aresample
  --enable-protocol=file,pipe
  --enable-libmp3lame
  --pkg-config-flags=--static
  --extra-cflags="$EXTRA_CFLAGS"
)
if [[ "$PLATFORM" == "win32" ]]; then CONFIGURE_FLAGS+=("${FFMPEG_HOST_FLAGS[@]}"); fi
CONFIGURE_FLAGS+=("--extra-ldflags=$EXTRA_LDFLAGS")

(
  cd "$FFMPEG_BUILD"
  "$FFMPEG_SOURCE/configure" "${CONFIGURE_FLAGS[@]}"
  make -j"$JOBS"
  make install
)

BIN_NAME=ffmpeg
if [[ "$PLATFORM" == "win32" ]]; then BIN_NAME=ffmpeg.exe; fi
mkdir -p "$BUILD_ROOT/$TARGET_TRIPLE"
cp "$INSTALL_DIR/bin/$BIN_NAME" "$BUILD_ROOT/$TARGET_TRIPLE/$BIN_NAME"
chmod 755 "$BUILD_ROOT/$TARGET_TRIPLE/$BIN_NAME"
