set -e
dnf -y -q --setopt=install_weak_deps=False --setopt=keepcache=False install "${@:-which}" \
  gnome-shell mutter gnome-settings-daemon gnome-session nautilus gnome-text-editor \
  xdg-desktop-portal xdg-desktop-portal-gnome xdg-desktop-portal-gtk xdg-desktop-portal-kde \
  kwin plasma-desktop plasma-workspace dolphin plasma-breeze kde-cli-tools kde-gtk-config kf6-kconfig qt6-qttools \
  librsvg2 rsvg-pixbuf-loader glycin-loaders libcap \
  dbus-daemon dbus-x11 dbus-tools python3-gobject python3-dbus python3-dbusmock pipewire wireplumber wl-clipboard \
  mesa-vulkan-drivers mesa-dri-drivers mesa-libEGL mesa-libgbm vulkan-tools ImageMagick python3-pillow adwaita-icon-theme google-noto-sans-fonts shared-mime-info desktop-file-utils tesseract ffmpeg-free dconf glib2 procps-ng xorg-x11-server-Xwayland sway grim
dnf clean all -q
# A container may not raise its own priority, as these files ask.
for file in kwin_wayland sway; do setcap -r "$(command -v $file)" || true; done
