# The Linux build of the app: Rust, a C toolchain and the headers GPUI's
# Wayland and X11 windows link against, and what it takes to look at a window
# on a machine without a screen: a headless Wayland compositor (sway), Xvfb,
# screenshots (grim) and made-up keys and pointer moves (wtype, wlrctl,
# xdotool). The engine's own libraries build in it too
# (engine/tools/linux/libs.sh; its zimg takes autoconf, automake and libtool).
# The NVIDIA driver is the machine's: see run.sh.
FROM rust:1.96.1-slim-trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
      clang libclang-dev lld cmake ninja-build nasm make perl pkg-config python3 xz-utils curl git ca-certificates \
      autoconf automake libtool \
      libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev \
      libxcb1-dev libfontconfig-dev libfreetype-dev libasound2-dev libtbb-dev \
      libvulkan-dev glslc spirv-headers vulkan-tools libegl1 libgl1 libgbm1 mesa-vulkan-drivers \
      dbus sway swaybg grim wtype wlrctl wayland-utils xvfb xdotool imagemagick \
      fontconfig fonts-dejavu-core adwaita-icon-theme \
    && rustup component add clippy rustfmt \
    && rm -rf /var/lib/apt/lists/*
# The toolchain by name: rust-toolchain.toml would fetch the Mac's targets.
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" \
    RUSTUP_TOOLCHAIN=1.96.1
