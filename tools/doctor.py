#!/usr/bin/env python3
"""Check the local Forge build prerequisites and print actionable fixes."""

from __future__ import annotations

import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def run(command: list[str], cwd: Path | None = None) -> tuple[int, str]:
    try:
        out = subprocess.run(
            command,
            cwd=cwd or ROOT,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=15,
            check=False,
        )
        return out.returncode, out.stdout.strip()
    except (OSError, subprocess.TimeoutExpired) as e:
        return 1, str(e)


class Doctor:
    def __init__(self) -> None:
        self.failures: list[str] = []
        self.warnings: list[str] = []

    def ok(self, message: str) -> None:
        print(f"ok      {message}")

    def warn(self, message: str, fix: str) -> None:
        self.warnings.append(message)
        print(f"warn    {message}\n        fix: {fix}")

    def fail(self, message: str, fix: str) -> None:
        self.failures.append(message)
        print(f"fail    {message}\n        fix: {fix}")

    def check_platform(self) -> None:
        if sys.platform == "darwin" and platform.machine() == "arm64":
            self.ok("macOS on Apple silicon")
        else:
            self.fail(
                f"unsupported host {sys.platform}/{platform.machine()}",
                "build on macOS 14 or later on Apple silicon",
            )
        code, version = run(["sw_vers", "-productVersion"])
        if code == 0:
            try:
                major = int(version.split(".", 1)[0])
                if major >= 14:
                    self.ok(f"macOS {version}")
                else:
                    self.fail(f"macOS {version} is too old", "upgrade to macOS 14 or later")
            except ValueError:
                self.warn(f"could not parse macOS version {version!r}", "check `sw_vers` manually")

    def check_commands(self) -> None:
        required = {
            "git": "install Xcode Command Line Tools: xcode-select --install",
            "python3": "install Xcode Command Line Tools or python3",
            "cmake": "brew install cmake",
            "ninja": "brew install ninja",
            "pkg-config": "brew install pkg-config",
            "autoconf": "brew install autoconf",
            "automake": "brew install automake",
            "libtool": "brew install libtool",
            "xz": "brew install xz",
        }
        for command, fix in required.items():
            if shutil.which(command):
                self.ok(f"{command} found")
            else:
                self.fail(f"{command} missing", fix)

    def check_rust(self) -> None:
        if not shutil.which("rustup"):
            self.fail("rustup missing", "install rustup from https://rustup.rs")
            return
        self.ok("rustup found")
        code, out = run(["rustup", "toolchain", "list"])
        installed = "1.96.1-aarch64-apple-darwin" in out or re.search(r"^1\.96\.1(?:\s|$)", out, re.M)
        if code == 0 and installed:
            self.ok("Rust 1.96.1 toolchain installed")
        else:
            self.fail(
                "Rust 1.96.1 toolchain missing",
                "rustup toolchain install 1.96.1 --target aarch64-apple-darwin",
            )

    def check_bun(self) -> None:
        package = json.loads((ROOT / "package.json").read_text())
        wanted = package.get("packageManager", "").split("@")[-1]
        if not shutil.which("bun"):
            self.fail("bun missing", f"install bun {wanted}; see https://bun.sh")
            return
        code, version = run(["bun", "--version"])
        if code == 0 and version == wanted:
            self.ok(f"bun {version}")
        elif code == 0:
            self.warn(
                f"bun {version} found, repository pins {wanted}",
                f"use bun {wanted} so lockfiles and build-time bundling are reproducible",
            )
        else:
            self.fail("could not execute bun", "repair the bun installation")
        if (ROOT / "node_modules").exists():
            self.ok("root JavaScript dependencies installed")
        else:
            self.warn("root JavaScript dependencies missing", "bun install --frozen-lockfile")
        missing = [d for d in ("v4", "compat", "remote-dom") if not (ROOT / "apps/native/js" / d / "node_modules").exists()]
        if missing:
            self.warn(
                "native JavaScript dependencies missing for " + ", ".join(missing),
                "for d in v4 compat remote-dom; do (cd apps/native/js/$d && bun install); done",
            )
        else:
            self.ok("native JavaScript dependencies installed")

    def check_native_dependencies(self) -> None:
        ffmpeg = os.environ.get("PM_FFMPEG_DIR")
        if not ffmpeg:
            candidates = [
                ROOT / "engine/third_party/ffmpeg/out",
                Path.home() / "Library/Caches/powermove-engine/ffmpeg/out",
                Path.home() / ".cache/powermove/ffmpeg",
            ]
            found = next((p for p in candidates if p.exists()), None)
            ffmpeg = str(found) if found else None
        if ffmpeg and Path(ffmpeg).exists():
            self.ok(f"FFmpeg dependency tree found at {ffmpeg}")
        else:
            self.warn(
                "pinned FFmpeg tree not found",
                "source engine/env.sh && PM_FFMPEG_OUT=\"$PM_FFMPEG_DIR\" engine/third_party/ffmpeg/build.sh",
            )
        zig_home = Path(os.environ.get("PM_ZIG_HOME", Path.home() / ".cache/powermove/zig"))
        if zig_home.exists():
            self.ok(f"pinned Zig cache found at {zig_home}")
        else:
            self.warn("pinned Zig cache missing", "apps/native/vendor/fx/install-zig.sh")
        archive = os.environ.get("RUSTY_V8_ARCHIVE")
        binding = os.environ.get("RUSTY_V8_SRC_BINDING_PATH")
        missing = []
        if not archive or not Path(archive).exists():
            missing.append("RUSTY_V8_ARCHIVE")
        if not binding or not Path(binding).exists():
            missing.append("RUSTY_V8_SRC_BINDING_PATH")
        if missing:
            self.warn(
                "sandboxed rusty_v8 artifacts missing: " + ", ".join(missing),
                "build the Native V8 sandbox workflow artifact and export both paths",
            )
        else:
            self.ok("sandboxed rusty_v8 artifact paths set")

    def check(self) -> int:
        self.check_platform()
        self.check_commands()
        self.check_rust()
        self.check_bun()
        self.check_native_dependencies()
        print()
        print(f"{len(self.failures)} failure(s), {len(self.warnings)} warning(s)")
        if self.failures:
            return 1
        return 0 if not self.warnings else 0


if __name__ == "__main__":
    raise SystemExit(Doctor().check())
