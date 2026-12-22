"""Release reuse must fail closed before any signing or publication."""
import hashlib
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

SOURCE = Path(__file__).resolve().parents[1] / "release_artifacts.py"
spec = importlib.util.spec_from_file_location("release_artifacts", SOURCE)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)

REPO = "owner/project"
SHA = "1" * 40
RUN = {
    "id": 123, "head_branch": "main", "head_sha": SHA,
    "head_repository": {"full_name": REPO}, "status": "completed",
    "conclusion": "success", "path": ".github/workflows/release-v2.yml",
    "event": "workflow_dispatch",
}
PREBUILD = dict(RUN, path=".github/workflows/prebuild-v2.yml", event="push")


def artifact(name, expired=False):
    return {"id": 45, "name": name, "expired": expired}


class ReleaseArtifactsTests(unittest.TestCase):
    def test_main_prebuild_matches_exact_commit_or_compiles_locally(self):
        item = artifact(f"native-{SHA}")
        with patch.object(release, "api", side_effect=[
            {"workflow_runs": [PREBUILD]}, {"artifacts": [item]},
        ]):
            self.assertEqual(release.prebuild(REPO, "main", SHA), item)
        with patch.object(release, "api", side_effect=[
            {"workflow_runs": [PREBUILD]}, {"artifacts": [dict(item, expired=True)]},
        ]):
            self.assertIsNone(release.prebuild(REPO, "main", SHA))
        with patch.object(release, "api", return_value={"workflow_runs": []}):
            self.assertIsNone(release.prebuild(REPO, "main", SHA))
        with patch.object(release, "api") as api:
            self.assertIsNone(release.prebuild(REPO, "feature", SHA))
            api.assert_not_called()

    def test_never_reuse_a_different_source_or_an_unfinished_run(self):
        for mismatch in [
            {"head_branch": "other"}, {"event": "pull_request"},
            {"head_repository": {"full_name": "fork/project"}}, {"head_sha": "2" * 40},
            {"path": ".github/workflows/other.yml"}, {"status": "in_progress"},
            {"conclusion": "cancelled"}, {"conclusion": "failure"},
        ]:
            with self.subTest(mismatch=mismatch):
                with patch.object(release, "api", return_value=dict(RUN, **mismatch)):
                    with self.assertRaises(ValueError):
                        release.candidate(REPO, "main", SHA, "123", "2.3.4")
                with patch.object(release, "api", return_value={
                    "workflow_runs": [dict(PREBUILD, **mismatch)],
                }):
                    self.assertIsNone(release.prebuild(REPO, "main", SHA))

    def test_explicit_reuse_prefers_notarized_outputs_and_supports_dry_runs(self):
        signed = artifact("signed-app-2.3.4")
        ready = artifact("prepared-2.3.4")
        for items, expected in [([signed], ("signed-app", signed)),
                                ([signed, ready], ("prepared", ready))]:
            with patch.object(release, "api", side_effect=[RUN, {"artifacts": items}]):
                self.assertEqual(release.candidate(REPO, "main", SHA, "123", "2.3.4"), expected)
        with patch.object(release, "api", side_effect=[RUN, {"artifacts": [
            artifact("prepared-2.3.3"), dict(signed, expired=True),
        ]}]):
            with self.assertRaises(ValueError):
                release.candidate(REPO, "main", SHA, "123", "2.3.4")
        with self.assertRaises(ValueError):
            release.candidate(REPO, "main", SHA, "../123", "2.3.4")

    def test_archive_is_verified_before_extracting_only_expected_files(self):
        raw = io.BytesIO()
        with zipfile.ZipFile(raw, "w") as files:
            files.writestr("native.tar", b"test")
        data = raw.getvalue()
        item = dict(artifact("native"), digest="sha256:" + hashlib.sha256(data).hexdigest())
        with tempfile.TemporaryDirectory() as temp, patch.object(
            release.subprocess, "run", side_effect=lambda args, stdout, check: stdout.write(data)
        ):
            out = Path(temp) / "download"
            with self.assertRaises(ValueError):
                release.download(REPO, dict(item, digest="wrong"), out, ["native.tar"])
            with self.assertRaises(ValueError):
                release.download(REPO, item, out, ["signed-app.zip"])
            self.assertFalse(out.exists())
            release.download(REPO, item, out, ["native.tar"])
            self.assertEqual((out / "native.tar").read_bytes(), b"test")

    def test_reject_stale_versions_and_mismatched_update_settings(self):
        release.check_version("2.1.10", "v2.1.9")
        for version in ("2.1.9", "2.1.8", "2.1.010", "../../2.1.10"):
            with self.assertRaises(ValueError):
                release.check_version(version, "v2.1.9")
        info = {
            "CFBundleVersion": "2.1.10", "CFBundleShortVersionString": "2.1.10",
            "SUFeedURL": f"https://github.com/{REPO}/releases/latest/download/appcast.xml",
            "SUPublicEDKey": "expected",
        }
        release.verify_app(info, "2.1.10", REPO, "expected")
        for field in info:
            with self.assertRaises(ValueError):
                release.verify_app(dict(info, **{field: "wrong"}), "2.1.10", REPO, "expected")
