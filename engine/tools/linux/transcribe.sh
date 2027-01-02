#!/usr/bin/env bash
# transcribe.sh <out> <work>  —  sets up <out>/transcribe for PM_TRANSCRIBE_RUNTIME.
# Same transcribe.cpp release as apps/native/packaging/release-inputs.json.
# Use upstream's native bundle target for its contract and relocatable libraries.
# transcribe.patch says what ours has more than upstream.
set -euo pipefail
export CC=clang CXX=clang++
out=$1/transcribe
work=$2/transcribe
version=0.6.0
sha=ae169b69f2406878d61401c2779f7ba33e7de9328b6703362add4aabfcb28253
archive=$work/$sha.tar.gz
mkdir -p "$work"
if ! sha256sum --status -c <<<"$sha  $archive" 2>/dev/null; then
    curl -fsSL --retry 3 --proto '=https' -o "$archive.partial" \
        "https://codeload.github.com/handy-computer/transcribe.cpp/tar.gz/refs/tags/v$version"
    sha256sum -c <<<"$sha  $archive.partial"
    mv "$archive.partial" "$archive"
fi
src=$work/src
rm -rf "$src" "$work/build" "$work/install"
mkdir "$src"
tar -xf "$archive" -C "$src" --strip-components=1 --no-same-owner
# The ceiling: inside another repository, git would skip files that aren't that one's.
patch=$(realpath "$(dirname "${BASH_SOURCE[0]}")/transcribe.patch")
GIT_CEILING_DIRECTORIES=$(realpath "$work") git -C "$src" apply "$patch"
# Load Vulkan separately so a machine without a driver can use the best
# CPU module it supports, including the baseline on machines without AVX.
TRANSCRIBE_WHEEL_LANE=cpu-vulkan cmake -G Ninja -S "$src" -B "$work/build" \
    -DCMAKE_BUILD_TYPE=Release -DSKBUILD=ON -DTRANSCRIBE_GGML_BACKEND_DL=ON \
    -DTRANSCRIBE_VULKAN=ON -DGGML_CPU_ALL_VARIANTS=ON -DTRANSCRIBE_X86_CONSERVATIVE=ON
cmake --build "$work/build" --parallel "${CARGO_BUILD_JOBS:-4}"
cmake --install "$work/build" --component wheel --prefix "$(realpath "$work")/install" --strip
native=$work/install/_native
test -s "$native/libggml-vulkan.so"
mkdir "$native/licenses"
cp "$src/LICENSE" "$native/licenses/"
cp "$src/ggml/LICENSE" "$native/licenses/LICENSE.ggml"
for dep in miniz silero_vad; do
    cp "$src/src/third_party/$dep/LICENSE" "$native/licenses/LICENSE.$dep"
done
mkdir -p "$1"
rm -rf "$out"
mv "$native" "$out"
