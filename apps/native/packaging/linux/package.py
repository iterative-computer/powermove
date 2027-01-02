#!/usr/bin/env python3
"""Build a relocatable folder from the app and shader compiler built on Ubuntu 24.04."""
import argparse
import json
import lzma
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
APP = "com.zellzoi.powermove"
# The system supplies glibc, its loader and hardware drivers.
SYSTEM = re.compile(r"lib(c|m|mvec|dl|pthread|rt|util|resolv|anl)\.so\.|lib(nvidia-|cuda\.)")

# What the graphics driver and the sound plugins load too. Theirs may need a
# newer one than ours, and whichever is loaded first serves both: the system's
# own goes first, ours only stands in for what it hasn't got (the launcher).
# Fontconfig, with what it loads, reads the system's configuration: an older
# one than that was written for complains about every line it doesn't know.
SHARED = re.compile(
    r"lib(stdc\+\+|gcc_s|z|expat|ffi|drm|gbm|EGL|GLdispatch|vulkan|asound|X11|Xau|Xdmcp|Xext|xcb|bsd|md"
    r"|fontconfig|freetype|png16|brotli(dec|common)|bz2|wayland-(client|server|egl))\.so\.")


def command(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs)


def copy(source, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)
    dest.chmod(0o755 if os.access(source, os.X_OK) else 0o644)


def dependencies(binary, env):
    for line in command("ldd", binary, env=env).splitlines():
        if "not found" in line:
            if "libcuda.so.1" in line and binary.name.startswith("libOpenImageDenoise_device_cuda"):
                continue
            raise SystemExit(f"{binary.name}: {line.strip()}")
        match = re.match(r"\s*(\S+) => (/.*) \(0x", line)
        if match and not SYSTEM.match(match[1]):
            yield match[1], Path(match[2])


def strip(binary, debug, names=False):
    """Takes names and line numbers out of a program. `debug` keeps them for
    reading a crash log of this build (tools/linux/trace.py). With `names` the
    functions' names stay in the program, 4 MB of the download: a hang or a
    panic names its calls as it is caught, and nobody can add them to a hang's
    report afterwards."""
    if debug:
        if " .debug_line " not in command("readelf", "-SW", binary):
            raise SystemExit(f"{binary.name} was built without line numbers (README.md)")
        debug.mkdir(parents=True, exist_ok=True)
        command("objcopy", "--only-keep-debug", "--compress-debug-sections", binary, debug / f"{binary.name}.debug")
    command("strip", "--strip-debug" if names else "--strip-unneeded", binary)


def speech_runtime(root, runtime):
    """Keep the dynamically discovered CPU and Vulkan modules by libtranscribe."""
    folder = root / "lib/transcribe"
    contract = json.loads((runtime / "contract.json").read_text())
    spec = json.loads((HERE.parent / "release-inputs.json").read_text())["transcribe"]["spec"]
    if contract["version"] != spec.rsplit("@", 1)[1] or set(contract["backends"]) != {"cpu", "vulkan"}:
        raise SystemExit("Wrong transcribe.cpp version or backends")
    libraries = sorted(runtime.glob("libggml-cpu*.so"))
    if not libraries:
        raise SystemExit("Missing transcription CPU backend")
    libraries.extend(runtime / name for name in (
        "libtranscribe.so", "libggml.so", "libggml-base.so", "libggml-vulkan.so",
    ))
    copy(runtime / "contract.json", folder / "contract.json")
    for license in ("LICENSE", "LICENSE.ggml", "LICENSE.miniz", "LICENSE.silero_vad"):
        copy(runtime / "licenses" / license, root / "share/doc/powermove/transcribe" / license)
    for library in libraries:
        copy(library, folder / library.name)
    return [folder / library.name for library in libraries]


def version(app, local, number):
    """The package's version, with the commit the app itself reports."""
    commit = os.environ.get("PM_BUILD_COMMIT", "dev")
    if not local and (commit == "dev" or commit.encode() not in app.read_bytes()):
        raise SystemExit(f"{app.name} was not built as PM_BUILD_COMMIT={commit} (README.md)")
    return f"Version: {number}+{commit}\n"


def describe(number, release=False, feed=None, key=None):
    """What the package says about itself, by the names of the Mac's Info.plist.
    With an identifier it is the Powermove given out, whose app then reports
    its use and crashes while the person shares them (docs/telemetry.md). With
    a feed and the key that signs it the app updates itself."""
    if not re.fullmatch(r"\d+\.\d+\.\d+", number):
        raise SystemExit("The version must be x.y.z")
    if bool(feed) != bool(key):
        raise SystemExit("A feed and its key belong together")
    info = {"CFBundleShortVersionString": number}
    if release:
        info["CFBundleIdentifier"] = APP
    if feed:
        mac = runpy.run_path(str(HERE.parent / "package.py"))
        info.update(SUFeedURL=mac["feed_url"](feed, "cutover" if release else "dev"), SUPublicEDKey=mac["public_key"](key))
    return info


def document(icon):
    """A project's icon: a page with the app's icon on it, as on the Mac."""
    icon = icon.replace('width="1024" height="1024"', 'x="35" y="50" width="56" height="56"', 1)
    return (HERE / "document.svg").read_text().replace("<!-- package.py puts the app's icon here -->", icon)


def bundle(root, debug, app, compiler, helper, ffmpeg, oidn, info, *, local=False):
    lib = root / "lib"
    lib.mkdir(parents=True)
    binaries = [root / "bin/powermove-native.bin", root / "bin/pm-glsl-compiler", root / "bin/pm-store-helper"]
    copy(app, binaries[0])
    copy(compiler, binaries[1])
    copy(helper, binaries[2])
    # The editor looks for the matched pair beside its own executable.
    # Some development builds of FFmpeg contain only its shared libraries.
    tools = [ffmpeg / "bin" / name for name in ("ffmpeg", "ffprobe")]
    if any(tool.is_file() for tool in tools):
        for tool in tools:
            if not tool.is_file() or not os.access(tool, os.X_OK):
                raise SystemExit(f"Missing executable: {tool}")
            binaries.append(root / "bin" / tool.name)
            copy(tool, binaries[-1])
    # It loads the system's WebKitGTK and what that needs, where there is one:
    # no library of ours may come before those. libgcc_s is there with them.
    viewer = root / "bin/pm-visual-helper"
    copy(app.with_name(viewer.name), viewer)
    for name, _ in dependencies(viewer, dict(os.environ, LD_LIBRARY_PATH="")):
        if not name.startswith("libgcc_s."):
            raise SystemExit(f"{viewer.name} may not need {name}")
    strip(viewer, None if local else debug)
    # OIDN loads the selected device at run time, outside DT_NEEDED.
    devices = list((oidn / "lib").glob("libOpenImageDenoise_device_*.so.*"))
    if not devices or not (ffmpeg / "lib/libavcodec.so").exists():
        raise SystemExit("Missing OIDN devices or FFmpeg shared libraries")
    # Keep the original paths until the package manager has identified
    # each library, including the ones moved to stand-in below.
    sources = {}

    def library(name, source):
        sources[name] = source.resolve()
        copy(source, lib / name)

    for device in devices:
        library(device.name, device)
    # GPUI and wgpu use dlopen. A bare system may have the GPU driver
    # without the loader, Wayland client or X libraries the driver needs.
    cache = command("ldconfig", "-p")
    for name in (
        "libvulkan.so.1", "libXext.so.6", "libEGL.so.1", "libgbm.so.1", "libdrm.so.2",
        "libwayland-client.so.0", "libwayland-server.so.0", "libwayland-egl.so.1",
    ):
        source = re.search(rf"^\s*{re.escape(name)} \([^)]*x86-64[^)]*\) => (/.+)$", cache, re.M)
        if not source:
            raise SystemExit(f"Missing runtime library: {name}")
        library(name, Path(source[1]))
    runtime = os.environ.get("PM_TRANSCRIBE_RUNTIME")
    if runtime:
        binaries.extend(speech_runtime(root, Path(runtime)))
    elif not local:
        raise SystemExit("Set PM_TRANSCRIBE_RUNTIME to the output of engine/tools/linux/transcribe.sh")
    speech = (lib / "transcribe").resolve()
    env = dict(os.environ, LD_LIBRARY_PATH=os.pathsep.join(map(str, [lib, ffmpeg / "lib", oidn / "lib"])))
    for binary in binaries + list(lib.glob("*.so*")):
        for name, source in dependencies(binary, env):
            # The native speech bundle already contains its own ggml libraries.
            if source.resolve().parent != speech and not (lib / name).exists():
                library(name, source)

    for binary in binaries + list(lib.glob("*.so*")):
        strip(binary, debug if binary in binaries[:3] and not local else None, names=binary == binaries[0])
        versions = re.findall(r"GLIBC_(\d+)\.(\d+)", command("readelf", "-V", binary))
        newest = max(((int(a), int(b)) for a, b in versions), default=(0, 0))
        if newest > (2, 39) and not local:
            raise SystemExit(f"{binary.name} requires glibc {newest[0]}.{newest[1]}. Rebuild on Ubuntu 24.04.")
        # RPATH reaches dependencies of the driver loaded by Vulkan too.
        # RUNPATH alone leaves the driver unable to find libXext on a bare OS.
        rpath = "$ORIGIN" if binary.parent == lib else "$ORIGIN/../lib"
        if binary.parent == lib / "transcribe":
            rpath = "$ORIGIN:$ORIGIN/.."
        command("patchelf", "--force-rpath", "--set-rpath", rpath, binary)

    stand_ins = [file for file in lib.iterdir() if SHARED.match(file.name)]
    for file in stand_ins:
        command("patchelf", "--remove-rpath", file)
        (lib / "stand-in" / file.name).mkdir(parents=True)
        file.rename(lib / "stand-in" / file.name / file.name)

    for binary in binaries + [file for file in lib.iterdir() if file.is_file()]:
        for name, source in dependencies(binary, dict(os.environ, LD_LIBRARY_PATH="")):
            if not SHARED.match(name) and source.resolve().parent not in (lib.resolve(), speech):
                raise SystemExit(f"{binary.name} still loads {name} outside the package")
    copy(HERE / "install-desktop", root / "install-desktop")
    copy(HERE / "README.txt", root / "README.txt")
    (root / "control").write_text(
        version(app, local, info["CFBundleShortVersionString"]) + (HERE / "control").read_text())
    (root / "share/powermove").mkdir(parents=True)
    (root / "share/powermove/info.json").write_text(json.dumps(info, indent=2) + "\n")
    copy(HERE / f"{APP}.desktop", root / f"share/applications/{APP}.desktop")
    copy(HERE / f"{APP}.xml", root / f"share/mime/packages/{APP}.xml")
    copy(HERE / f"{APP}.policy", root / f"share/polkit-1/actions/{APP}.policy")
    icon = HERE.parents[1] / "crates/shell/icons/powermove/powermove.svg"
    copy(icon, root / f"share/icons/hicolor/scalable/apps/{APP}.svg")
    page = root / "share/icons/hicolor/scalable/mimetypes/application-x-powermove.svg"
    page.parent.mkdir(parents=True)
    page.write_text(document(icon.read_text()))
    copy(HERE.parents[1] / "bundle/little-victory-deep.wav",
         root / "share/sounds/powermove/little-victory-deep.wav")
    shutil.copytree(oidn / "share/doc/oidn", root / "share/doc/oidn")
    fonts = HERE.parents[3] / "engine/crates/pm-text/fonts"
    copy(HERE / "powermove-native", root / "bin/powermove-native")
    copy(HERE / "fonts.conf", root / "share/fontconfig/fonts.conf")
    shutil.copytree("/usr/share/X11/xkb", root / "share/X11/xkb")
    copy(Path("/usr/share/doc/xkb-data/copyright"), root / "share/doc/xkb-data/copyright")
    copy(fonts / "inter/InterVariable.ttf", root / "share/fonts/InterVariable.ttf")
    for license_path in fonts.glob("*/*.txt"):
        copy(license_path, root / "share/doc/powermove/fonts" / license_path.relative_to(fonts))
    # Desktop tests can assemble a throwaway folder on a bare system from
    # binaries alone. A distribution archive always needs the full notices.
    if local and not shutil.which("cargo"):
        print("No Cargo on this test desktop. This local folder lacks notices and cannot be distributed.")
    else:
        runpy.run_path(str(HERE / "notices.py"))["write"](root, sources, ffmpeg, oidn)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    kind = parser.add_mutually_exclusive_group()
    kind.add_argument("--local", action="store_true",
                      help="Build a test folder for this system only, without a distribution archive")
    kind.add_argument("--release", action="store_true",
                      help="Build the package that is given out. Any other sends no usage or crash reports")
    parser.add_argument("--version", help="x.y.z. An update has to have a newer one (default: the workspace's)",
                        default=re.search(r'^version = "(.+)"', (HERE.parents[1] / "Cargo.toml").read_text(), re.M)[1])
    parser.add_argument("--feed", help="The appcast this package updates itself from: HTTPS with --release, "
                                       "else on this computer only. Without one it doesn't update itself")
    parser.add_argument("--key", help="The public key that signs the feed and its archives")
    parser.add_argument("app", type=Path)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("helper", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    info = describe(args.version, args.release, args.feed, args.key)
    if args.release and b"https://us.i.posthog.com" not in args.app.read_bytes():
        raise SystemExit(f"{args.app.name} was built without --features telemetry (README.md)")
    args.output.mkdir(parents=True, exist_ok=True)
    dest = args.output / ("Powermove-local" if args.local else "Powermove")
    archive = args.output / "Powermove.tar.xz"
    if dest.exists() or (not args.local and archive.exists()):
        parser.error("Choose an output directory without a previous package")
    with tempfile.TemporaryDirectory(dir=args.output) as work:
        root = Path(work) / dest.name
        debug = Path(work) / "Powermove-debug"
        bundle(root, debug, args.app, args.compiler, args.helper,
               Path(os.environ["PM_FFMPEG_DIR"]), Path(os.environ["OIDN_DIR"]), info, local=args.local)
        if args.local:
            root.rename(dest)
            return
        debug.rename(args.output / debug.name)
        with lzma.open(Path(work) / archive.name, "w", preset=9) as xz, tarfile.open(fileobj=xz, mode="w|") as tar:
            tar.add(root, arcname=root.name)
        root.rename(dest)
        (Path(work) / archive.name).rename(archive)


if __name__ == "__main__":
    main()
