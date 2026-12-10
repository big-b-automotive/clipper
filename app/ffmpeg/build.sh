#!/usr/bin/env bash
# Cross-compiles the minimal ffmpeg.exe that Clipper ships (static, stripped, win64, GPL).
#
# Host: Ubuntu 22.04 or newer with
#   sudo apt-get install -y --no-install-recommends build-essential git nasm pkg-config \
#       gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64
# Output (dist/): ffmpeg.exe, ffmpeg.exe.sha256, the exact source tarballs, license texts and
# BUILDINFO.txt. Shipping the tarballs next to the binary is how we meet the GPL.
#
# Only what Clipper runs is compiled in. The list below comes from every ffmpeg argument list in
# clipper-recorder/src/saver.rs, clipper-app/src/export.rs and clipper-app/src/trim.rs. When one
# of them needs something new, add it here: the build fails if configure drops a component, but
# a missing one only shows up at run time.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=versions.sh
. "$here/versions.sh"

work=${WORK:-$here/work}
dist=${DIST:-$here/dist}
host=x86_64-w64-mingw32

die() { echo "build.sh: $*" >&2; exit 1; }

for tool in git nasm make pkg-config "$host-gcc" "$host-strip" "$host-objdump"; do
  command -v "$tool" >/dev/null || die "missing tool: $tool"
done

# A fixed time and locale keep the output the same from one run to the next.
export LC_ALL=C TZ=UTC

# fetch_src <dir> <ref> <commit> <url>...   Only <commit> is trusted; <ref> just narrows the fetch.
fetch_src() {
  local dir=$1 ref=$2 want=$3 url
  shift 3
  rm -rf "$dir"
  git init -q "$dir"
  for url in "$@"; do
    git -C "$dir" fetch -q --depth 1 "$url" "$ref" 2>/dev/null || continue
    if git -C "$dir" cat-file -e "$want^{commit}" 2>/dev/null; then break; fi
  done
  if ! git -C "$dir" cat-file -e "$want^{commit}" 2>/dev/null; then
    # Some servers refuse a shallow fetch of a bare hash; take everything instead.
    for url in "$@"; do
      git -C "$dir" fetch -q --tags "$url" '+refs/heads/*:refs/remotes/origin/*' || continue
      if git -C "$dir" cat-file -e "$want^{commit}" 2>/dev/null; then break; fi
    done
  fi
  git -C "$dir" cat-file -e "$want^{commit}" 2>/dev/null || die "commit $want not found for $ref"
  git -C "$dir" checkout -q --detach "$want"
  [ "$(git -C "$dir" rev-parse HEAD)" = "$want" ] || die "checkout of $dir is not $want"
}

# archive <dir> <prefix> <file>   Same commit gives the same tarball: git uses the commit time.
archive() {
  git -C "$1" -c core.autocrlf=false archive --format=tar --prefix="$2/" HEAD | gzip -n -9 >"$3"
}

mkdir -p "$work" "$dist"
work=$(cd "$work" && pwd)
dist=$(cd "$dist" && pwd)
prefix=$work/prefix
rm -f "$dist"/*

echo "== sources"
# shellcheck disable=SC2086  # the URL lists are word-split on purpose
fetch_src "$work/ffmpeg" "refs/tags/$FFMPEG_VERSION" "$FFMPEG_COMMIT" $FFMPEG_URLS
fetch_src "$work/x264" "$X264_COMMIT" "$X264_COMMIT" $X264_URLS
fetch_src "$work/nv-codec-headers" "refs/tags/$NVCH_VERSION" "$NVCH_COMMIT" $NVCH_URLS

SOURCE_DATE_EPOCH=$(git -C "$work/ffmpeg" log -1 --format=%ct)
export SOURCE_DATE_EPOCH

archive "$work/ffmpeg" "ffmpeg-$FFMPEG_VERSION" "$dist/ffmpeg-$FFMPEG_VERSION-src.tar.gz"
archive "$work/x264" "x264-${X264_COMMIT:0:12}" "$dist/x264-${X264_COMMIT:0:12}-src.tar.gz"
archive "$work/nv-codec-headers" "nv-codec-headers-$NVCH_VERSION" \
  "$dist/nv-codec-headers-$NVCH_VERSION-src.tar.gz"

# Paths of this machine must not end up in the binary.
reprod="-ffile-prefix-map=$work=. -fdebug-prefix-map=$work=."

# Resolve only against what we build here, never against the host's libraries.
export PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig
unset PKG_CONFIG_PATH

echo "== nv-codec-headers"
make -C "$work/nv-codec-headers" PREFIX="$prefix" install >/dev/null

echo "== x264"
(
  cd "$work/x264"
  # Win32 threads (no libwinpthread), 8-bit 4:2:0 only (what Clipper writes), no tools.
  ./configure \
    --host="$host" --cross-prefix="$host-" --prefix="$prefix" \
    --enable-static --disable-cli --disable-opencl --disable-avs --disable-swscale \
    --disable-lavf --disable-ffms --disable-gpac --disable-lsmash \
    --bit-depth=8 --chroma-format=420 \
    --extra-cflags="$reprod"
  make -j"$(nproc)"
  make install
)

# ---- FFmpeg components ----------------------------------------------------------------------
# Explicit ones come from the argument lists; the comments say where an implicit one comes from.
encoders=(
  libx264 h264_nvenc   # export, trim
  aac                  # saver, export, trim
  mjpeg                # saver: `.jpg` cover, picked by the image2 muxer
)
decoders=(
  h264                 # saver (raw .h264), export/trim re-encode
  aac                  # export/trim read clips back
  mjpeg                # cover images (also probed when a clip has a cover track)
  pcm_s16le            # saver: `-f s16le` inputs
)
muxers=(
  mp4                  # every output
  image2               # saver: cover.jpg
  null                 # `-f null` for probing
)
demuxers=(
  h264                 # saver: `-f h264`
  mov                  # reads our mp4 files
  pcm_s16le            # saver: `-f s16le`
  image2 image_jpeg_pipe   # saver/trim: cover.jpg as a second input
)
parsers=(
  h264 aac mjpeg       # raw h264 needs one to find frames; the others are set by the demuxers
)
bsfs=(
  extract_extradata    # raw h264 has no avcC; the demuxer asks for SPS/PPS through this
  aac_adtstoasc h264_mp4toannexb null   # added by the mp4 muxer and the copy paths if needed
)
filters=(
  scale                # `scale=`, and the automatic pixel format conversion (-pix_fmt, cover)
  format aformat       # `-pix_fmt`, `-ac`, explicit in the mix graph
  aresample            # inserted automatically when sample rates or layouts differ
  amix alimiter        # the mix and the limiter
  fps                  # `-r`, `-fps_mode cfr`
  null anull copy acopy
  trim atrim setpts asetpts   # ffmpeg inserts these itself for -t and -ss
)
protocols=(file pipe)  # pipe: `-progress pipe:1`

csv() { local IFS=,; echo "$*"; }

args=(
  --prefix="$prefix"
  --arch=x86_64 --target-os=mingw32 --cross-prefix="$host-"
  --pkg-config=pkg-config --pkg-config-flags=--static
  --disable-everything --disable-autodetect
  --enable-gpl --enable-libx264 --enable-ffnvcodec --enable-nvenc
  --enable-static --disable-shared
  --disable-pthreads --enable-w32threads
  --disable-debug --disable-doc --disable-network
  --disable-ffplay --disable-ffprobe --disable-avdevice
  --enable-ffmpeg
  --enable-encoder="$(csv "${encoders[@]}")"
  --enable-decoder="$(csv "${decoders[@]}")"
  --enable-muxer="$(csv "${muxers[@]}")"
  --enable-demuxer="$(csv "${demuxers[@]}")"
  --enable-parser="$(csv "${parsers[@]}")"
  --enable-bsf="$(csv "${bsfs[@]}")"
  --enable-filter="$(csv "${filters[@]}")"
  --enable-protocol="$(csv "${protocols[@]}")"
  --extra-cflags="-I$prefix/include $reprod"
  --extra-ldflags="-L$prefix/lib -static -static-libgcc -Wl,--no-insert-timestamp"
)

echo "== ffmpeg configure"
mkdir -p "$work/ffmpeg-build"
cd "$work/ffmpeg-build"
"$work/ffmpeg/configure" "${args[@]}"

# configure rejects unknown names, but a component whose dependency is missing is dropped with
# only a warning; make sure every one we asked for is really on.
missing=0
want() { # <kind> <names>...
  local kind=$1 n m
  shift
  for n in "$@"; do
    m="CONFIG_${n^^}_${kind^^}"
    grep -q "^#define $m 1" config_components.h || { echo "not enabled: $m" >&2; missing=1; }
  done
}
want encoder "${encoders[@]}"
want decoder "${decoders[@]}"
want muxer "${muxers[@]}"
want demuxer "${demuxers[@]}"
want parser "${parsers[@]}"
want bsf "${bsfs[@]}"
want filter "${filters[@]}"
want protocol "${protocols[@]}"
[ "$missing" = 0 ] || die "configure did not enable every component"

echo "== ffmpeg build"
make -j"$(nproc)" ffmpeg.exe
"$host-strip" --strip-all ffmpeg.exe
cp ffmpeg.exe "$dist/ffmpeg.exe"

# ---- checks ---------------------------------------------------------------------------------
cd "$dist"
# The exe must stand alone: no MinGW runtime DLLs (libwinpthread, libgcc, ...) next to it.
dlls=$("$host-objdump" -p ffmpeg.exe | sed -n 's/^.*DLL Name: //p' | tr 'A-Z' 'a-z' | sort -u)
echo "imports: $(echo "$dlls" | tr '\n' ' ')"
if echo "$dlls" | grep -q '^lib'; then die "ffmpeg.exe imports a non-system DLL"; fi
# Network was disabled; a Winsock import means something re-enabled it.
if echo "$dlls" | grep -q '^ws2_32'; then die "ffmpeg.exe imports Winsock"; fi

# ---- license texts and build record ----------------------------------------------------------
cp "$work/ffmpeg/COPYING.GPLv2" COPYING.GPLv2
cp "$work/x264/COPYING" COPYING.x264
cp "$work/nv-codec-headers/LICENSE" LICENSE.nv-codec-headers 2>/dev/null || true

{
  echo "FFmpeg $FFMPEG_VERSION ($FFMPEG_COMMIT)"
  echo "x264 $X264_COMMIT"
  echo "nv-codec-headers $NVCH_VERSION ($NVCH_COMMIT)"
  echo "Built with: $("$host-gcc" --version | head -1)"
  echo
  echo "License: GPL version 2 or later (FFmpeg built with --enable-gpl and x264)."
  echo "Source: the *-src.tar.gz files next to this file are the exact sources of the binary."
  echo "Build: app/ffmpeg/build.sh in the Clipper repository."
  echo
  echo "configure ${args[*]}"
} >BUILDINFO.txt

sha256sum ffmpeg.exe >ffmpeg.exe.sha256

echo "== done"
ls -l "$dist"
