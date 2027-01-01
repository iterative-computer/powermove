set -e; export DEBIAN_FRONTEND=noninteractive
printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d; chmod +x /usr/sbin/policy-rc.d
apt-get update -q
apt-get install -y -q --no-install-recommends "${@:-locales}" \
  gnome-shell gjs gnome-shell-extension-ubuntu-dock ubuntu-settings ubuntu-session gnome-session-common mutter mutter-common-bin gnome-settings-daemon gnome-session-bin nautilus gnome-text-editor \
  xdg-desktop-portal xdg-desktop-portal-gnome xdg-desktop-portal-gtk xdg-desktop-portal-kde \
  kwin-wayland kwin-x11 plasma-desktop plasma-workspace plasma-workspace-wayland dolphin breeze kde-cli-tools kde-config-gtk-style libkf5config-bin qdbus-qt5 \
  xvfb xserver-xorg-core xwayland xfwm4 xfce4-session xfce4-panel xfce4-settings xfdesktop4 xfconf openbox xterm xdotool wmctrl x11-utils x11-xserver-utils x11-apps xclip xinput \
  librsvg2-common python3-xlib xsel patchelf binutils xkb-data libasound2t64 libxkbcommon-x11-0 libwayland-egl1 libwayland-server0 libxcb-xkb1 libcap2-bin \
  dbus dbus-x11 dbus-user-session python3-gi python3-dbus python3-dbusmock gir1.2-glib-2.0 pipewire wireplumber wl-clipboard wlr-randr \
  mesa-vulkan-drivers libgl1-mesa-dri libegl-mesa0 libgbm1 vulkan-tools libvulkan1 imagemagick python3-pil adwaita-icon-theme yaru-theme-icon fonts-cantarell fonts-noto-core shared-mime-info desktop-file-utils tesseract-ocr tesseract-ocr-eng ffmpeg gsettings-desktop-schemas dconf-cli libglib2.0-bin procps locales
apt-get clean
# A container may not raise its own priority, as these files ask.
for file in kwin_wayland sway; do setcap -r "$(command -v $file)" || true; done
