# The Linux build of the engine's frame renderer: Rust, the C toolchain for
# FFmpeg, the media libraries and the denoiser, and Mesa's software Vulkan
# (llvmpipe).
# No fonts: a letter that nobody sent has nothing to fall back to. musl is for
# what holds the renderer, which needs nothing of the machine it is on.
FROM rust:1.96.1-slim-trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
      clang libclang-dev lld cmake ninja-build nasm make perl pkg-config python3 xz-utils curl ca-certificates \
      libvulkan1 mesa-vulkan-drivers vulkan-tools libtbb-dev musl-tools \
    && rustup target add "$(uname -m)-unknown-linux-musl" \
    && rm -rf /var/lib/apt/lists/* \
    && ! find / -xdev \( -name '*.ttf' -o -name '*.otf' -o -name '*.ttc' \) | grep .
ENV VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
