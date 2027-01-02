"""Select exact-commit GitHub Actions artifacts before signing or publishing."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", path]))


def trusted(run, repo, branch, sha, workflow, event):
    return (
        run.get("path") == ".github/workflows/" + workflow
        and run.get("event") == event
        and run.get("head_branch") == branch
        and run.get("head_sha") == sha
        and (run.get("head_repository") or {}).get("full_name") == repo
        and run.get("status") == "completed"
        and run.get("conclusion") == "success"
    )


def artifacts(repo, run_id):
    rows = api(f"repos/{repo}/actions/runs/{run_id}/artifacts")["artifacts"]
    return {a["name"]: a for a in rows if not a["expired"]}


def prebuild(repo, branch, sha):
    if branch != "main":
        return None
    runs = api(f"repos/{repo}/actions/workflows/prebuild-v2.yml/runs"
               f"?branch=main&event=push&head_sha={sha}&status=success")["workflow_runs"]
    for run in runs:
        if trusted(run, repo, branch, sha, "prebuild-v2.yml", "push"):
            item = artifacts(repo, run["id"]).get(f"native-{sha}")
            if item:
                return item
    return None


def candidate(repo, branch, sha, run_id, version):
    if not re.fullmatch(r"[1-9][0-9]*", run_id):
        raise ValueError("Expected a numeric release run ID")
    run = api(f"repos/{repo}/actions/runs/{run_id}")
    if not trusted(run, repo, branch, sha, "release-v2.yml", "workflow_dispatch"):
        raise ValueError("Use a successful manual release run on this exact branch and commit")
    files = artifacts(repo, run_id)
    for kind in ("prepared", "signed-app"):
        if f"{kind}-{version}" in files:
            return kind, files[f"{kind}-{version}"]
    raise ValueError("No unexpired release artifact for this version")


def download(repo, item, destination, names):
    # Download by immutable ID. Verify the complete GitHub archive before
    # unpacking anything into a fresh directory, with a fixed list of files.
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["gh", "api", f"repos/{repo}/actions/artifacts/{item['id']}/zip"],
                       stdout=archive, check=True)
        archive.seek(0)
        digest = hashlib.sha256()
        for chunk in iter(lambda: archive.read(1024 * 1024), b""):
            digest.update(chunk)
        if item.get("digest") != "sha256:" + digest.hexdigest():
            raise ValueError("Artifact digest mismatch")
        with zipfile.ZipFile(archive) as files:
            if sorted(files.namelist()) != sorted(names):
                raise ValueError("Unexpected files in release artifact")
            destination.mkdir()
            for name in names:
                with files.open(name) as src, (destination / name).open("xb") as dst:
                    shutil.copyfileobj(src, dst)


def check_version(version, latest):
    def parts(value):
        if not re.fullmatch(r"[1-9][0-9]*\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", value):
            raise ValueError("Expected version x.y.z")
        return tuple(map(int, value.split(".")))

    if parts(version) <= max((1, 3, 2), parts(latest.removeprefix("v"))):
        raise ValueError(f"Version {version} must be newer than {latest}")


def verify_app(plist, version, repo, key, feed="appcast.xml"):
    expected = {
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "SUFeedURL": f"https://github.com/{repo}/releases/latest/download/{feed}",
        "SUPublicEDKey": key,
    }
    for name, value in expected.items():
        if not value or plist.get(name) != value:
            raise ValueError(f"Release app has unexpected {name}")


def verify_linux(archive, version, repo, key):
    """The Linux package says the same about itself, and asks its own feed."""
    with tarfile.open(archive, "r:xz") as package:
        info = json.load(package.extractfile("Powermove/share/powermove/info.json"))
    if info.get("CFBundleIdentifier") != "com.zellzoi.powermove":
        raise ValueError("Linux package was made without --release")
    verify_app(dict(info, CFBundleVersion=version), version, repo, key, "appcast-linux.xml")


def main(mode):
    repo = os.environ["GITHUB_REPOSITORY"]
    branch = os.environ["GITHUB_REF_NAME"]
    sha = os.environ["GITHUB_SHA"]
    temp = Path(os.environ["RUNNER_TEMP"])
    if mode == "check":
        if os.environ["RUNNER_ENVIRONMENT"] != "github-hosted" or os.uname().machine != "arm64":
            raise ValueError("Expected an Apple silicon GitHub runner")
        if not os.environ.get("PM_SPARKLE_PUBLIC_KEY"):
            raise ValueError("Set SPARKLE_ED_PUBLIC_KEY")
        version = os.environ["PM_RELEASE_VERSION"]
        check_version(version, api(f"repos/{repo}/releases/latest")["tag_name"])
        if subprocess.run(["gh", "release", "view", f"v{version}", "-R", repo],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            raise ValueError(f"Release v{version} already exists")
        return
    if mode == "verify-app":
        plist = temp / "out/Powermove.app/Contents/Info.plist"
        verify_app(plistlib.loads(plist.read_bytes()), os.environ["PM_RELEASE_VERSION"],
                   repo, os.environ["PM_SPARKLE_PUBLIC_KEY"])
        return
    if mode == "verify-linux":
        version = os.environ["PM_RELEASE_VERSION"]
        verify_linux(temp / f"linux/Powermove-{version}-linux-x86_64.tar.xz", version, repo,
                     os.environ["PM_SPARKLE_PUBLIC_KEY"])
        return
    if mode == "prebuild":
        item = prebuild(repo, branch, sha)
        kind = "compile"
        if item:
            download(repo, item, temp / "prebuild", ["native.tar"])
            kind = "native"
    elif mode == "candidate":
        version = os.environ["PM_RELEASE_VERSION"]
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
            raise ValueError("Invalid release version")
        kind, item = candidate(repo, branch, sha, os.environ["BUILD_RUN_ID"], version)
        if kind == "prepared":
            download(repo, item, temp / "release",
                     [f"Powermove-{version}-mac-arm64.{ext}" for ext in ("dmg", "zip")])
        else:
            download(repo, item, temp / "signed", ["signed-app.zip"])
    else:
        raise ValueError(mode)
    print(f"Release input: {kind} for {sha}")
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"kind={kind}", file=output)


if __name__ == "__main__":
    main(sys.argv[1])
