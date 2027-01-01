# The image the walk runs in: the desktop of the folder above with a file
# chooser, a sound server, FFmpeg to make and check files, and Tesseract, which
# reads what the window says.
#
#   docker build -t powermove-linux-walk apps/native/tools/linux/walk
FROM powermove-linux
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      xdg-desktop-portal xdg-desktop-portal-gtk dbus-x11 libglib2.0-bin \
      pipewire wireplumber pipewire-pulse pipewire-alsa pulseaudio-utils \
      ffmpeg tesseract-ocr tesseract-ocr-eng \
    && rm -rf /var/lib/apt/lists/*
