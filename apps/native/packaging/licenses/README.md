# Licence sources

The packager uses the files in the installed dependencies first. These
are texts missing from the installed trees. When updating a dependency,
compare its notices with these copies.

* FFmpeg, zlib, Opus, dav1d, libvpx and zimg come from the archives named and
  hashed in `engine/third_party/ffmpeg/sources.lock`. OpenEXR, Imath and
  libjpeg-turbo come from `engine/crates/pm-media/native/sources.lock`.
  The headers of OpenH264 and Vulkan come from the Linux lock below; OpenH264
  itself is not in the package.
  The NVIDIA header notices are the opening comments of the files in
  `include/ffnvcodec` from `engine/tools/linux/sources.lock`.
* Rust licences come from the repository root at the revision recorded
  in the crate's `.cargo_vcs_info.json`. The SIMD crates share one, as do
  the XIM crates. The Oxc and oxc-index-vec texts match. For SeaHash,
  see [Redox's licence](https://gitlab.redox-os.org/redox-os/seahash/-/raw/master/LICENSE).
  The [boolbase licence](https://github.com/fb55/boolbase/blob/master/LICENSE)
  is also missing from the published package.
* The V8 folder is keyed by the Rust binding version. The engine licence
  and third-party files come from [V8 15.2.124.1](https://github.com/v8/v8/tree/15.2.124.1)
  and its `third_party` directory, [ICU 78.2](https://github.com/unicode-org/icu/blob/release-78.2/LICENSE),
  [LLVM libc++](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/libcxx/LICENSE.TXT)
  and [libc](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/libc/LICENSE.TXT),
  [Highway](https://github.com/google/highway/blob/master/LICENSE),
  [fast_float](https://github.com/fastfloat/fast_float/blob/main/LICENSE-MIT)
  and [simdutf](https://github.com/simdutf/simdutf/blob/master/LICENSE-MIT).
