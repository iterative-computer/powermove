#!/usr/bin/env bash
# Builds the C libraries the engine's frame renderer links on Linux, inside
# the image of this folder: FFmpeg from third_party/ffmpeg/sources.lock (the
# Mac's version and rules: LGPL parts only, no ProRes encoder, no ProRes RAW)
# and dav1d, OpenEXRCore and libjpeg-turbo from pm-media/native/sources.lock.
# Beside them Open Image Denoise, for 3D, with its licence and its notices.
#
# What the footage reader opens comes from strangers, so FFmpeg is built with
# the containers and decoders Powermove supports (required-components.tsv) and
# the `file` protocol, and nothing else: of the parsers those that go with them.
# H.264 and HEVC use NVENC or Vulkan Video. H.264 on the processor is Cisco's
# OpenH264, which the app fetches: none of it is built or shipped (openh264.c).
#
#   libs.sh <out> <work>     out/ffmpeg, out/media and out/oidn, for
#                            PM_FFMPEG_DIR, PM_MEDIA_NATIVE_DIR and OIDN_DIR;
#                            <work> keeps the downloads
#
# PM_LOSSLESS=1 adds FFV1, for pm-export's `lossless` tests. Never ship that.
# PM_PROGRAMS=1 adds what the app has beside it and the cloud has not: ffmpeg
# and ffprobe over the same libraries, for a video's picture, its filmstrip,
# what an agent sees and hears of a file, and proxies (pm-proxy), which zimg
# scales. They encode pictures, raw frames and PCM. zimg takes autoconf, automake
# and libtool, which the app's image has. Both together add what the app's walk
# makes its clips with.
# PM_TESTS=1 gives the tests what the Mac's have: beside the libraries above,
# an ffmpeg and ffprobe with everything FFmpeg itself has, to make their clips
# and to compare with. They stand in the place of PM_PROGRAMS'. Never ship them.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENGINE="$HERE/../.."
OUT="$1" WORK="$2"
JOBS="${CARGO_BUILD_JOBS:-4}"
ARCH="$(uname -m)"
FFMPEG_LOCK="$ENGINE/third_party/ffmpeg/sources.lock"
MEDIA_LOCK="$ENGINE/crates/pm-media/native/sources.lock"
LINUX_LOCK="$HERE/sources.lock"
OIDN=("oidn-$ARCH")
[[ "$ARCH" == x86_64 ]] || OIDN+=("ispc-$ARCH")
ZIMG="${PM_PROGRAMS:-}${PM_TESTS:-}"
COMPONENTS="$ENGINE/third_party/ffmpeg/required-components.tsv"

[[ "$(uname -s)" == Linux ]] || { echo "builds on Linux only" >&2; exit 1; }
STAMP="$( { cat "$FFMPEG_LOCK" "$MEDIA_LOCK" "$LINUX_LOCK" "$COMPONENTS" "$HERE/openh264.c" "${BASH_SOURCE[0]}"; echo "$ARCH ${PM_LOSSLESS:-}${PM_PROGRAMS:+ programs}${PM_TESTS:+ tests}"; } | sha256sum | cut -d' ' -f1)"
if [[ "$(cat "$OUT/stamp" 2>/dev/null)" == "$STAMP" ]]; then exit 0; fi

rm -rf "$WORK/src" "$WORK/build" "$WORK/prefix" "$WORK/log" "$OUT"
mkdir -p "$WORK/downloads" "$WORK/src" "$WORK/build" "$WORK/prefix" "$WORK/log" "$OUT"
export LC_ALL=C TZ=UTC CC=clang CXX=clang++ PKG_CONFIG_LIBDIR="$WORK/prefix/lib/pkgconfig"
P="$WORK/prefix"
FLAGS="-O2 -fPIC -ffile-prefix-map=$WORK=/pm"

# source_of <name>: fetches, checks and unpacks one line of a lock into src/<name>.
source_of() {
  local lock line sha url file
  for lock in "$FFMPEG_LOCK" "$MEDIA_LOCK" "$LINUX_LOCK"; do
    line="$(awk -v n="$1" '$1 == n { print $3, $NF; exit }' "$lock")"
    [[ -n "$line" ]] && break
  done
  read -r sha url <<<"$line"
  file="$WORK/downloads/$1-$sha"
  if ! sha256sum --status -c <<<"$sha  $file" 2>/dev/null; then
    curl -fsSL --retry 3 --proto '=https' --tlsv1.2 -o "$file.partial" "$url"
    sha256sum --status -c <<<"$sha  $file.partial" || { echo "checksum mismatch for $1" >&2; exit 1; }
    mv "$file.partial" "$file"
  fi
  mkdir "$WORK/src/$1"
  tar -xf "$file" -C "$WORK/src/$1" --strip-components=1 --no-same-owner
}

build_zlib() {
  cd "$WORK/src/zlib"
  CFLAGS="$FLAGS" ./configure --static --prefix="$P"
  make -j"$JOBS" libz.a
  make install
}
build_libvpx() {
  mkdir "$WORK/build/libvpx" && cd "$WORK/build/libvpx"
  local target=arm64-linux-gcc
  [[ "$ARCH" == x86_64 ]] && target=x86_64-linux-gcc
  CFLAGS="$FLAGS" CXXFLAGS="$FLAGS" "$WORK/src/libvpx/configure" --target="$target" --prefix="$P" \
    --enable-static --disable-shared --enable-pic --enable-vp8 --enable-vp9 --enable-vp9-highbitdepth \
    --enable-runtime-cpu-detect --disable-examples --disable-tools --disable-docs --disable-unit-tests \
    --disable-debug --disable-install-bins --disable-install-srcs
  make -j"$JOBS"
  make install
}
build_opus() {
  cd "$WORK/src/opus"
  CFLAGS="$FLAGS" ./configure --prefix="$P" --libdir="$P/lib" --enable-static --disable-shared --with-pic \
    --disable-doc --disable-extra-programs
  make -j"$JOBS"
  make install
}
build_dav1d() {
  local meson=(python3 -I "$WORK/src/meson/meson.py")
  CFLAGS="$FLAGS" "${meson[@]}" setup "$WORK/build/dav1d" "$WORK/src/dav1d" --prefix="$P" --libdir=lib \
    --buildtype=release --default-library=static --wrap-mode=nofallback -Db_ndebug=true -Db_staticpic=true \
    -Denable_tools=false -Denable_tests=false -Denable_examples=false -Denable_docs=false -Denable_asm=true
  "${meson[@]}" install -C "$WORK/build/dav1d"
}
build_openexr() {
  CFLAGS="$FLAGS" CXXFLAGS="$FLAGS" cmake -S "$WORK/src/openexr" -B "$WORK/build/openexr" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTING=OFF \
    -DOPENEXR_BUILD_TOOLS=OFF -DOPENEXR_BUILD_EXAMPLES=OFF -DOPENEXR_BUILD_PYTHON=OFF -DOPENEXR_INSTALL=OFF \
    -DOPENEXR_FORCE_INTERNAL_DEFLATE=ON -DOPENEXR_FORCE_INTERNAL_ZSTD=ON -DOPENEXR_FORCE_INTERNAL_OPENJPH=ON \
    -DOPENEXR_FORCE_INTERNAL_IMATH=ON -DFETCHCONTENT_FULLY_DISCONNECTED=ON \
    -DFETCHCONTENT_SOURCE_DIR_IMATH="$WORK/src/imath" -DOPENEXR_ENABLE_THREADING=ON
  cmake --build "$WORK/build/openexr" --target OpenEXRCore -j "$JOBS"
}
build_jpeg() {
  CFLAGS="$FLAGS" cmake -S "$WORK/src/libjpeg-turbo" -B "$WORK/build/jpeg" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DENABLE_SHARED=OFF -DENABLE_STATIC=ON \
    -DWITH_TURBOJPEG=ON -DWITH_JAVA=OFF -DWITH_TOOLS=OFF -DWITH_TESTS=OFF -DWITH_SIMD=ON
  cmake --build "$WORK/build/jpeg" --target turbojpeg-static -j "$JOBS"
}
build_zimg() {
  cd "$WORK/src/zimg"
  ./autogen.sh
  STL_LIBS="-lstdc++ -lm" CFLAGS="$FLAGS" CXXFLAGS="$FLAGS" ./configure --prefix="$P" --libdir="$P/lib" \
    --enable-static --disable-shared --with-pic
  make -j"$JOBS"
  make install
}
build_openh264() {
  local from="$WORK/src/openh264" version
  version="$(awk '$1 == "openh264" { print $2 }' "$LINUX_LOCK")"
  mkdir -p "$P/include/wels" "$P/lib/pkgconfig"
  cp "$from"/codec/api/wels/*.h "$P/include/wels/"
  "$CC" $FLAGS -Wall -Werror -I"$P/include" -c "$HERE/openh264.c" -o "$WORK/build/openh264.o"
  ar rcs "$P/lib/libopenh264.a" "$WORK/build/openh264.o"
  sed -e "s;@prefix@;$P;" -e "s;@libdir@;$P/lib;" -e "s;@VERSION@;$version;" -e 's;@LIBS.*@;;' \
    "$from/openh264.pc.in" >"$P/lib/pkgconfig/openh264.pc"
}
build_ffmpeg() {
  export CPATH="$WORK/src/vulkan-headers/include"
  make -C "$WORK/src/nv-codec-headers" PREFIX="$P" install
  cd "$WORK/src/ffmpeg"
  local kinds=() needed=()
  [[ -z "${PM_LOSSLESS:-}" ]] || kinds+=(--enable-encoder=ffv1 --enable-decoder=ffv1)
  # The last line of the filters is what ffmpeg puts in by itself: for a turned
  # video, and for where a stretch begins and ends.
  if [[ -n "${PM_PROGRAMS:-}" ]]; then
    kinds+=(--enable-ffmpeg --enable-ffprobe --enable-protocol=pipe,fd
      --enable-filter=scale,crop,fps,tile,thumbnail,setsar,aresample
      --enable-filter=format,aformat,null,anull,trim,atrim,transpose,rotate,hflip,vflip
      --enable-encoder=png,mjpeg,rawvideo,pcm_s16le,wrapped_avframe
      --enable-muxer=image2,image2pipe,rawvideo,pcm_s16le,null)
    # Proxies: their scaler, their colours, the card, the source's own PCM and
    # the sum that compares it.
    kinds+=(--enable-libzimg --enable-filter=zscale,setparams,hwupload
      --enable-encoder=pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le,pcm_s16be,pcm_s24be,pcm_s32be
      --enable-muxer=hash --enable-demuxer=image2,rawvideo,pcm_f32le)
    needed+=(ZSCALE_FILTER HWUPLOAD_FILTER HASH_MUXER IMAGE2_DEMUXER)
    [[ -z "${PM_LOSSLESS:-}" ]] || kinds+=(--enable-avdevice --enable-indev=lavfi --enable-decoder=wrapped_avframe
      --enable-filter=testsrc2,color,sine,select --enable-encoder=qtrle --enable-muxer=matroska)
  else
    kinds+=(--disable-avfilter)
  fi
  while IFS=$'\t' read -r kind name expect _; do
    [[ "$expect" == present ]] || continue
    case "$kind" in demuxer | decoder) kinds+=("--enable-$kind=${name//-/_}") ;; esac
  done < <(sed 's/libvpx\t/libvpx_vp8\t/; s/msmpeg4\t/msmpeg4v3\t/' "$COMPONENTS")
  # Single film scans, Photoshop composites, Targa images and Core Audio
  # recordings. Targa has no signature and uses the image2 demuxer.
  kinds+=(--enable-decoder=dpx,psd,targa --enable-demuxer=image_dpx_pipe,image_psd_pipe,caf)
  # SMPTE 302M audio in transport streams, elementary AC-3 audio and
  # uncompressed video carried in NUT.
  kinds+=(--enable-decoder=s302m --enable-demuxer=ac3,nut)
  # Every kind of picture and sound above, by the name of its parser.
  local parsers=aac,ac3,av1,bmp,dnxhd,dvaudio,flac,gif,h263,h264,hevc,mjpeg,mpeg4video,mpegaudio,mpegvideo,opus,png,vc1,vorbis,vp8,vp9,webp
  # configure, make (twice for a library) and its shell each read the $ of
  # $ORIGIN once.
  ./configure --prefix="$OUT/ffmpeg" --cc=clang --cxx=clang++ --enable-shared --disable-static \
    --disable-autodetect --enable-pthreads --disable-programs --disable-doc --disable-debug \
    --disable-everything --disable-network --disable-avdevice \
    --enable-protocol=file --enable-parser="$parsers" --enable-bsfs --enable-decoder='pcm_*,hap' "${kinds[@]}" \
    --enable-muxer=webm,mov,mp4 --enable-encoder=libvpx_vp8,libvpx_vp9,libopus,aac \
    --enable-ffnvcodec --enable-nvenc --enable-encoder=h264_nvenc,hevc_nvenc \
    --enable-vulkan --enable-encoder=h264_vulkan,hevc_vulkan --enable-libopenh264 --enable-encoder=libopenh264 \
    --enable-zlib --enable-libvpx --enable-libopus --enable-libdav1d \
    --pkg-config-flags=--static --extra-ldsoflags='-Wl,-rpath,\\\$\$\$\$ORIGIN' \
    --extra-ldexeflags='-Wl,--disable-new-dtags,-rpath,\\\$\$ORIGIN/../lib'
  local forbidden component
  for forbidden in CONFIG_GPL CONFIG_NONFREE CONFIG_LIBX264 CONFIG_LIBX265 CONFIG_PRORES_KS_ENCODER CONFIG_PRORES_RAW_DECODER; do
    grep -qE "^#define $forbidden 0$" config.h config_components.h || { echo "$forbidden is not 0" >&2; exit 1; }
  done
  for component in H264_NVENC_ENCODER HEVC_NVENC_ENCODER H264_VULKAN_ENCODER HEVC_VULKAN_ENCODER \
    LIBOPENH264_ENCODER PRORES_DECODER DPX_DECODER PSD_DECODER TARGA_DECODER IMAGE_DPX_PIPE_DEMUXER IMAGE_PSD_PIPE_DEMUXER CAF_DEMUXER "${needed[@]}"; do
    grep -qE "^#define CONFIG_${component} 1$" config_components.h || { echo "missing $component" >&2; exit 1; }
  done
  make -j"$JOBS"
  make install
  readelf -d "$OUT/ffmpeg/lib/libavformat.so" | grep -qF '[$ORIGIN]' || { echo "the libraries don't look beside them" >&2; exit 1; }
}
build_ffmpeg_tests() {
  cd "$WORK/src/ffmpeg"
  make distclean
  ./configure --prefix="$WORK/tests" --cc=clang --cxx=clang++ --enable-static --disable-shared \
    --disable-autodetect --enable-pthreads --disable-ffplay --disable-doc --disable-debug --disable-network \
    --disable-encoder=prores,prores_aw,prores_ks --disable-decoder=prores_raw \
    --enable-zlib --enable-libvpx --enable-libopus --enable-libdav1d --enable-libzimg --pkg-config-flags=--static
  make -j"$JOBS" ffmpeg ffprobe
  mkdir -p "$OUT/ffmpeg/bin"
  cp ffmpeg ffprobe "$OUT/ffmpeg/bin/"
}
# The processor's part, the one for NVIDIA cards where there is one, and TBB,
# which both take from beside them.
build_oidn() {
  local from="$WORK/src/oidn-$ARCH" lib="$OUT/oidn/lib" notices="$OUT/oidn/share/doc/oidn"
  mkdir -p "$lib" "$notices"
  if [[ "$ARCH" == aarch64 ]]; then
    cmake -S "$from" -B "$WORK/build/oidn" -G Ninja -DCMAKE_BUILD_TYPE=Release -DOIDN_APPS=OFF \
      -DISPC_EXECUTABLE="$WORK/src/ispc-$ARCH/bin/ispc" -DCMAKE_INSTALL_PREFIX="$P/oidn" -DCMAKE_INSTALL_LIBDIR=lib
    cmake --build "$WORK/build/oidn" -j "$JOBS"
    cmake --install "$WORK/build/oidn"
    cp "$from"/{LICENSE.txt,third-party-programs*.txt} "$notices/"
    cp -L /usr/lib/aarch64-linux-gnu/libtbb.so.12 "$lib/"
    from="$P/oidn"
  else
    cp "$from"/doc/{LICENSE.txt,third-party-programs.txt,third-party-programs-oneTBB.txt} "$notices/"
    cp -P "$from"/lib/{libtbb.so.12*,libOpenImageDenoise_device_cuda.so.*} "$lib/"
  fi
  cp -P "$from"/lib/libOpenImageDenoise{.so*,_core.so.*,_device_cpu.so.*} "$lib/"
  cp -R "$from/include" "$OUT/oidn/"
}

for name in zlib libvpx opus dav1d meson openexr imath libjpeg-turbo nv-codec-headers vulkan-headers openh264 ffmpeg ${ZIMG:+zimg} "${OIDN[@]}"; do source_of "$name" & pids+=($!); done
for pid in "${pids[@]}"; do wait "$pid"; done

# Ends at the first command that fails, which `build_x || …` would not.
build() {
  "build_$1" >"$WORK/log/$1" 2>&1 &
  wait $! || { tail -60 "$WORK/log/$1" >&2; echo "$1 failed" >&2; exit 1; }
}
# The small ones beside each other, then FFmpeg over them.
pids=()
for name in zlib libvpx opus dav1d openexr jpeg oidn openh264 ${ZIMG:+zimg}; do
  build "$name" &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done
build ffmpeg
[[ -z "${PM_TESTS:-}" ]] || build ffmpeg_tests

M="$OUT/media"
mkdir -p "$M/lib" "$M/include/openexr/Imath" "$M/include/turbojpeg"
cp "$P/lib/libdav1d.a" "$WORK/build/jpeg/libturbojpeg.a" "$M/lib/"
find "$WORK/build/openexr" -name '*.a' -not -path '*Imath*' -exec cp {} "$M/lib/" \;
cp -R "$P/include/dav1d" "$M/include/"
cp "$WORK/src/libjpeg-turbo/src/turbojpeg.h" "$M/include/turbojpeg/"
cp "$WORK/src/openexr"/src/lib/OpenEXRCore/openexr*.h "$M/include/openexr/"
cp "$WORK/build/openexr/cmake/OpenEXRCore/openexr_version.h" \
  "$WORK/build/openexr/cmake/"{OpenEXRConfig,IlmThreadConfig,IexConfig}.h "$M/include/openexr/"
cp "$WORK/build/openexr/_deps/imath-build/config/ImathConfig.h" "$M/include/openexr/Imath/"

rm -rf "$WORK/src" "$WORK/build" "$WORK/prefix"
echo "$STAMP" >"$OUT/stamp"
