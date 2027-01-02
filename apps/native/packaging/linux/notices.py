"""Collect notices from the same sources and installed packages as the binaries."""
from collections import defaultdict
import ctypes
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess

PACKAGING = Path(__file__).resolve().parents[1]
NATIVE = PACKAGING.parent
ROOT = NATIVE.parents[1]
ENGINE = ROOT / "engine"
LICENSES = PACKAGING / "licenses"
COMMON = Path("/usr/share/common-licenses")


def output(*command, cwd=None):
    return subprocess.check_output(command, cwd=cwd, text=True).strip()


def libraries(sources, ffmpeg, oidn, dest):
    """Resolve ownership before the original library paths are lost to stripping."""
    packages = {}
    for name, source in sorted(sources.items()):
        if source.is_relative_to(ffmpeg.resolve()):
            yield f"{name} — FFmpeg"
        elif source.is_relative_to(oidn.resolve()):
            yield f"{name} — Open Image Denoise and oneTBB (../oidn/)"
        else:
            package = output("dpkg-query", "-S", source).split(":")[0]
            if package not in packages:
                packages[package] = output("dpkg-query", "-W", "-f=${Version}", package)
                shutil.copyfile(Path("/usr/share/doc") / package / "copyright",
                                dest / f"{package}.txt")
            yield f"{name} — {package} {packages[package]} (system/{package}.txt)"


def media(dest, ffmpeg):
    """The Linux build takes a subset of the Mac lock plus the media libraries."""
    folder = ENGINE / "third_party/ffmpeg"
    sources = []
    for lock, components in [
        (folder / "sources.lock", ("ffmpeg", "zlib", "libvpx", "opus", "dav1d", "zimg")),
        (ENGINE / "crates/pm-media/native/sources.lock", ("libjpeg-turbo", "openexr", "imath")),
        (ENGINE / "tools/linux/sources.lock", ("nv-codec-headers", "vulkan-headers", "openh264")),
    ]:
        entries = {row[0]: row for line in lock.read_text().splitlines()
                   if (row := line.split()) and not line.startswith("#")}
        for name in components:
            _, version, sha, _, license, *files, url = entries[name]
            source = LICENSES / f"{name}-{version}"
            for file in files[0].split(",") if files else ():
                if not (source / Path(file).name).is_file():
                    raise ValueError(f"Missing licence for {name} {version}: {file}")
            shutil.copytree(source, dest / source.name)
            entry = dict(name=name, version=version, sha256=sha, license=license, url=url)
            if lock.parent == folder:
                sources.append(dict(entry, role="shipped"))
            else:
                yield f"{name} {version}  {license}\n  {url}\n  SHA-256 {sha}"
    yield "This software is based in part on the work of the Independent JPEG Group."
    expected_version = next(s["version"] for s in sources if s["name"] == "ffmpeg")
    notice = runpy.run_path(str(folder / "notice.py"))["notice"]
    yield notice(sources, build="tools/linux/libs.sh", licenses="media/")
    # Query the actual library even on builds without the command line tools.
    av = ctypes.CDLL(str(ffmpeg / "lib/libavutil.so"))
    for function in (av.avutil_license, av.av_version_info, av.avutil_configuration):
        function.restype = ctypes.c_char_p
    license = av.avutil_license().decode()
    version = av.av_version_info().decode()
    if license != "LGPL version 2.1 or later" or version != expected_version:
        raise ValueError(f"Check the notice for this build of FFmpeg {version} ({license})")
    flags = av.avutil_configuration().decode()
    yield "FFmpeg configuration\n" + re.sub(r"--prefix=\S+", "--prefix=<install directory>", flags)


def texts(folder):
    for path in sorted(folder.iterdir()):
        if path.is_file() and re.match(r"(un)?licen[cs]e|copying|copyright|notice|patents", path.name, re.I):
            yield path
        elif path.name.lower() == "licenses" and path.is_dir():
            yield from sorted(p for p in path.rglob("*") if p.is_file())


def crates(workspace, executable):
    # Build tools, tests, proc macros and packages for other targets stay out.
    tree = output("cargo", "tree", "--frozen", "-p", executable, "--prefix", "none",
                  "--edges", "normal,no-proc-macro", "--format", "{p}", cwd=workspace)
    names = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    metadata = output("cargo", "metadata", "--frozen", "--format-version", "1",
                      "--filter-platform", "x86_64-unknown-linux-gnu", cwd=workspace)
    for crate in json.loads(metadata)["packages"]:
        key = (crate["name"], "v" + crate["version"])
        if key in names:
            names.remove(key)
            yield crate
    if names:
        raise ValueError(f"Missing Cargo metadata for {sorted(names)}")


def crate_texts(crate):
    name = crate["name"]
    folder = Path(crate["manifest_path"]).parent
    files = list(texts(folder))
    if crate["license_file"]:
        files.append(folder / crate["license_file"])
    if name in ("wgsl-rs", "wgsl-rs-ir"):
        files.append(folder.parents[1] / "LICENSE")
    if not files:
        if "Apache-2.0" in (crate["license"] or ""):
            files.append(COMMON / "Apache-2.0")
        elif crate["license"] == "CC0-1.0":
            files.append(COMMON / "CC0-1.0")
        else:
            # Some published crates leave the licence in their repository root.
            aliases = {"vsimd": "base64-simd", "xim-parser": "xim-ctext"}
            if crate["repository"] in ("https://github.com/oxc-project/oxc",
                                       "https://github.com/oxc-project/oxc-index-vec"):
                name = "oxc_allocator"
            files.append(LICENSES / "rust" / (aliases.get(name, name) + ".txt"))
    if name == "zstd-sys":
        files.append(folder / "zstd/LICENSE")
    if name == "libmimalloc-sys":
        files.extend((folder / "c_src/mimalloc").glob("*/LICENSE"))
    if name == "glslang-sys":
        glslang = folder / "native/glslang"
        files.append(glslang / "LICENSE.txt")
        yield header(glslang / "glslang/MachineIndependent/gl_types.h", "*/")
    if name == "v8":
        for file in sorted((LICENSES / ("v8-" + crate["version"])).iterdir()):
            yield file.stem + "\n" + file.read_text()
        yield header(folder / "v8/src/codegen/assembler.h", "\n#ifndef")
        yield header(folder / "v8/src/base/ieee754.cc", "\n#include")
        yield header(folder / "v8/third_party/valgrind/valgrind.h", "*/")
        yield header(folder / "third_party/dragonbox/src/include/dragonbox/dragonbox.h", "\n#ifndef")
    for file in files:
        yield file.read_text()


def header(path, end):
    text, separator, _ = path.read_text().partition(end)
    if not separator or "Copyright" not in text:
        raise ValueError(f"Check licence header in {path}")
    return path.name + "\n" + text + ("*/" if end == "*/" else "")


def javascript(folder, seen):
    package = json.loads((folder / "package.json").read_text())
    for name in package.get("dependencies", {}):
        path = next(root / "node_modules" / name for root in [folder, *folder.parents]
                    if (root / "node_modules" / name / "package.json").exists())
        if path in seen:
            continue
        seen.add(path)
        dep = json.loads((path / "package.json").read_text())
        label = f"{name} {dep['version']}"
        files = list(texts(path)) or [LICENSES / "javascript" / f"{name}-{dep['version']}.txt"]
        yield f"{label}  {dep.get('license', '')}", [p.read_text() for p in files]
        yield from javascript(path, seen)


def dependencies():
    for workspace, app in [(NATIVE, "pm-native-app"), (ENGINE, "pm-glsl")]:
        for crate in crates(workspace, app):
            if crate["name"].startswith("pm-") and crate["source"] is None:
                continue
            label = f"{crate['name']} {crate['version']}  {crate['license'] or ''}"
            yield label, crate_texts(crate)
    for name in ["v4", "compat", "remote-dom"]:
        yield from javascript(NATIVE / "js" / name, set())


def collect(entries):
    """One copy of each identical licence, with all its attributions."""
    groups = defaultdict(set)
    for label, licenses in entries:
        nonempty = {text.strip() for text in licenses if text.strip()}
        if not nonempty:
            raise ValueError(f"Missing licence for {label}")
        for text in nonempty:
            groups[text].add(label.strip())
    for text, labels in sorted(groups.items(), key=lambda item: (min(item[1]), item[0])):
        yield "\n".join(sorted(labels)) + "\n\n" + text


def write(root, sources, ffmpeg, oidn):
    dest = root / "share/doc/powermove"
    (dest / "system").mkdir(parents=True)
    shutil.copytree(COMMON, dest / "common-licenses")
    shutil.copyfile(ROOT / "LICENSE", dest / "LICENSE")
    for name, source in runpy.run_path(str(PACKAGING / "package.py"))["CREDITS"].items():
        shutil.copyfile(NATIVE / source, dest / name)
    for path in [
        "apps/native/crates/app/assets/settings-agent-icons/ATTRIBUTION.md",
        "apps/native/crates/app/assets/settings-agent-icons/LICENSE-OpenCode",
        "apps/native/crates/runtime-v8/compiler/LICENSE.md",
        "apps/native/crates/runtime-v8/checker/LICENSE.txt",
        "apps/native/crates/transcribe/src/subject/LICENSE-BiRefNet",
        "apps/native/crates/transcribe/src/subject/LICENSE-vision.cpp",
        "apps/native/crates/wave/LICENSE",
        "engine/crates/pm-render/src/scene3d/ltc/LICENSE",
        "engine/crates/pm-render/src/three/r180/LICENSE",
        "engine/crates/pm-stretch/vendor/signalsmith-linear/LICENSE.txt",
        "engine/crates/pm-stretch/vendor/signalsmith-stretch/LICENSE.txt",
    ]:
        file = ROOT / path
        shutil.copyfile(file, dest / f"{file.parent.name}-{file.name}")
    rust = Path(output("rustc", "--print", "sysroot")) / "share/doc/rust/COPYRIGHT-library.html"
    shutil.copyfile(rust, dest / "Rust-library.html")
    speech = root / "lib/transcribe/contract.json"
    lines = [
        "Powermove credits and licences",
        "Powermove is distributed under the GNU Affero General Public License, version 3 or later (LICENSE).",
        "Project source and build instructions: https://github.com/iterative-computer/powermove",
        "See Credits.rtf for the app's artwork and theme credits. Their licence texts are beside this file.",
        "This software is based in part on the work of the FreeType Team (https://freetype.org).",
        "Inter and the other bundled fonts: fonts/. Keyboard layouts: ../xkb-data/copyright.",
        "Open Image Denoise and oneTBB: ../oidn/. Rust standard library: Rust-library.html.",
        *([f"transcribe.cpp {json.loads(speech.read_text())['version']} (MIT), ggml, miniz and Silero VAD: transcribe/."]
          if speech.exists() else []),
        "Cut Out Subject finds subjects with BiRefNet by Peng Zheng and others (https://github.com/ZhengPeng7/BiRefNet, MIT),",
        "whose weights it downloads from the author; its network is written after vision.cpp's (MIT): subject-LICENSE-*.",
        "System library copyright files refer to /usr/share/common-licenses. Copies are in common-licenses/.",
        "Rust and JavaScript licences follow below. Crate sources, including MPL-covered files,",
        "are available by name and version at https://crates.io.",
        "", "Shared libraries (including fallbacks)", "",
        *libraries(sources, ffmpeg, oidn, dest / "system"),
        "", "Media libraries", "", *media(dest / "media", ffmpeg),
        "", "Rust crates, their native libraries and JavaScript packages", "",
        *collect(dependencies()),
    ]
    (dest / "NOTICE.txt").write_text("\n".join(lines) + "\n")
