"""Linux contract tests: subprocess calls are recorded, never actually signed/submitted."""
import base64
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import shutil
import tempfile
import unittest
import unittest.mock
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / "package.py"
spec = importlib.util.spec_from_file_location("packaging_commands", SOURCE)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


class PackagingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        # Every build input is synthetic or vendored in this owned test tree.
        # Canonicalizing also avoids macOS's root-owned /var and /tmp aliases.
        repo = self.root / "fixture-repo"
        native = repo / "apps/native"
        shutil.copytree(SOURCE.parent / "tests/fixtures/Assets.xcassets", native / "bundle/Assets.xcassets")
        for name in ("icon.icns", "document.icns"):
            (native / "bundle" / name).write_bytes(b"synthetic icon input")
        self.addCleanup(patch.stopall)
        patch.object(package, "ROOT", repo).start()
        patch.object(package, "NATIVE", native).start()
        self.binary = self.root / "native"
        self.binary.write_bytes(bytes.fromhex("cffaedfe") + b"synthetic native binary")
        self.binary.chmod(0o755)
        for helper in package.HELPERS:
            (self.root / helper).write_bytes(self.binary.read_bytes())
            (self.root / helper).chmod(0o755)
        self.ffmpeg_dir = self.root / "ffmpeg-out"
        (self.ffmpeg_dir / "bin").mkdir(parents=True)
        for tool in ("ffmpeg", "ffprobe"):
            shutil.copy2(self.binary, self.ffmpeg_dir / "bin" / tool)
        (self.ffmpeg_dir / "lib").mkdir()
        shutil.copy2(self.binary, self.ffmpeg_dir / "lib/libavformat.63.1.102.dylib")
        (self.ffmpeg_dir / "lib/libavformat.63.dylib").symlink_to("libavformat.63.1.102.dylib")
        (self.ffmpeg_dir / "lib/libavformat.dylib").symlink_to("libavformat.63.1.102.dylib")
        patch.dict(os.environ, {"PM_FFMPEG_DIR": str(self.ffmpeg_dir)}).start()
        self.app = self.root / "Powermove.app"

    def test_media_tools_are_bundled_and_relocated(self):
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.bundle(self.binary, self.app, "cutover", "2.0.0", "12")
        for tool in ("ffmpeg", "ffprobe"):
            target = self.app / "Contents/MacOS" / tool
            self.assertEqual(target.read_bytes(), self.binary.read_bytes())
            self.assertTrue(os.access(target, os.X_OK))
            run.assert_any_call(["install_name_tool", "-rpath", "@executable_path/../lib",
                "@executable_path/../Frameworks", target])
            self.assertIn(target, package.nested_code(self.app))

    def test_ffmpeg_libraries_travel_under_their_install_names(self):
        with patch.object(package, "macos"), patch.object(package, "run") as run, \
                patch.object(package, "rpaths", return_value=["/build/ffmpeg/out/lib", "@executable_path/../Frameworks"]):
            package.bundle(self.binary, self.app, "cutover", "2.0.0", "12")
        frameworks = self.app / "Contents/Frameworks"
        self.assertEqual(sorted(p.name for p in frameworks.iterdir()), ["libavformat.63.dylib"])
        self.assertFalse((frameworks / "libavformat.63.dylib").is_symlink())
        self.assertIn(frameworks / "libavformat.63.dylib", package.nested_code(self.app))
        run.assert_any_call(["install_name_tool", "-delete_rpath", "/build/ffmpeg/out/lib",
                             self.app / "Contents/MacOS/Powermove"])
        self.assertNotIn(["install_name_tool", "-delete_rpath", "@executable_path/../Frameworks",
                          self.app / "Contents/MacOS/Powermove"], [c.args[0] for c in run.call_args_list])

    def test_missing_media_tool_refuses_bundle(self):
        (self.ffmpeg_dir / "bin/ffprobe").unlink()
        with self.assertRaises((ValueError, FileNotFoundError)):
            self.bundle()

    def bundle(self, channel="cutover", **kwargs):
        return package.bundle(self.binary, self.app, channel, "2.0.0", "12",
                              compile_assets=False, **kwargs)

    def test_bundle_layout_and_shipped_production_associations(self):
        self.bundle()
        info = plistlib.loads((self.app / "Contents/Info.plist").read_bytes())
        self.assertEqual(info["CFBundleIdentifier"], "com.zellzoi.powermove")
        self.assertEqual(info["CFBundleURLTypes"][0]["CFBundleURLSchemes"], ["powermove"])
        document = info["CFBundleDocumentTypes"][0]
        self.assertFalse(document["LSTypeIsPackage"])
        self.assertEqual(document["CFBundleTypeRole"], "Editor")
        self.assertEqual(document["LSItemContentTypes"], ["com.zellzoi.powermove.project"])
        self.assertEqual(info["UTExportedTypeDeclarations"][0]["UTTypeConformsTo"], ["public.data"])
        self.assertEqual(info["LSMinimumSystemVersion"], "26.0")
        self.assertEqual(info["NSAccentColorName"], "AccentColor")
        self.assertEqual((self.app / "Contents/MacOS/Powermove").read_bytes(), self.binary.read_bytes())
        self.assertEqual((self.app / "Contents/PkgInfo").read_bytes(), b"APPL????")
        for name in ("icon.icns", "document.icns"):
            self.assertTrue((self.app / "Contents/Resources" / name).is_file())
        self.assertFalse((self.app / "Contents/Resources/Assets.car").exists())
        self.assertNotIn("SUFeedURL", info)

    def test_mcp_runs_outside_macos_with_its_sibling_tools(self):
        self.bundle()
        contents = self.app / "Contents"
        entry = contents / "Helpers/pm-mcp"
        self.assertEqual(os.readlink(entry), "../MacOS/Powermove")
        self.assertTrue(entry.samefile(contents / "MacOS/Powermove"))
        for name in (*package.HELPERS, "ffmpeg", "ffprobe"):
            self.assertTrue((entry.parent / name).samefile(contents / "MacOS" / name))
        self.assertNotIn(entry, package.nested_code(self.app))

    def test_helpers_and_agent_runtimes_land_where_discovery_reads_them(self):
        vendor = self.root / "vendor"
        (vendor / "bin").mkdir(parents=True)
        shutil.copy2(self.binary, vendor / "bin" / "codex")
        self.bundle(glsl_compiler=self.binary, claude_runtime=self.binary, codex_vendor=vendor)
        for path in ("MacOS/pm-glsl-compiler", "Resources/claude/bin/claude",
                     "Resources/codex/bin/codex"):
            self.assertTrue(os.access(self.app / "Contents" / path, os.X_OK), path)

    def test_accent_catalog_matches_the_existing_opus_owned_catalog_byte_for_byte(self):
        self.bundle()
        source = package.NATIVE / "bundle/Assets.xcassets"
        for path in source.rglob("*"):
            if path.is_file():
                copied = self.app / "Contents/Resources/Assets.xcassets" / path.relative_to(source)
                self.assertEqual(copied.read_bytes(), path.read_bytes())

    def test_beta_and_dev_do_not_take_production_protocol_or_document_ownership(self):
        for channel in ("beta", "dev"):
            info = package.info(channel, "2.0.0", "12")
            self.assertEqual(info["CFBundleIdentifier"], package.IDS[channel])
            self.assertNotIn("CFBundleDocumentTypes", info)
            self.assertNotIn("CFBundleURLTypes", info)

    def test_preview_is_its_own_app_without_scheme_documents_or_updates(self):
        info = package.info("preview", "2.1.0", "2.1.0")
        self.assertEqual(info["CFBundleIdentifier"], "com.powermove.native.preview")
        self.assertEqual(info["CFBundleName"], "Powermove Preview")
        self.assertEqual(info["CFBundleDisplayName"], "Powermove Preview")
        self.assertEqual(info["CFBundleIconName"], "PowermovePreview")
        for key in ("CFBundleURLTypes", "CFBundleDocumentTypes", "UTExportedTypeDeclarations",
                    "SUFeedURL", "CFBundleIconFile"):
            self.assertNotIn(key, info)
        key = base64.b64encode(bytes(32)).decode()
        with self.assertRaises(ValueError):
            package.info("preview", "2.1.0", "1", "https://updates.invalid/native/appcast.xml", key)
        # The shipping app is untouched by Preview's channel.
        self.assertEqual(package.info("cutover", "2.1.0", "1")["CFBundleURLTypes"][0]["CFBundleURLSchemes"],
                         ["powermove"])

    def test_preview_icon_tints_only_the_background(self):
        source = SOURCE.parent.parent / "bundle/Powermove.icon"
        made = package.tinted_icon(source, self.root / "PowermovePreview.icon", package.PREVIEW_FILLS)
        original = json.loads((source / "icon.json").read_text())
        tinted = json.loads((made / "icon.json").read_text())
        self.assertEqual(tinted["groups"], original["groups"])
        self.assertNotEqual(tinted["fill-specializations"], original["fill-specializations"])
        for asset in (source / "Assets").iterdir():
            self.assertEqual((made / "Assets" / asset.name).read_bytes(), asset.read_bytes())

    KEY = base64.b64encode(bytes(32)).decode()
    CLOUD = "https://cloud.example"

    def test_staging_is_its_own_app_that_updates_from_its_own_cloud(self):
        info = package.info("staging", "2.1.0", "1234", self.CLOUD + "/v1/updates/appcast.xml", self.KEY)
        shipped = package.info("cutover", "2.1.0", "2.1.0", "https://github.com/a/b/appcast.xml", self.KEY)
        for key in ("CFBundleIdentifier", "CFBundleName", "CFBundleDisplayName", "CFBundleIconName", "CFBundleURLTypes", "SUFeedURL"):
            self.assertNotEqual(info[key], shipped[key], key)
        self.assertEqual(info["CFBundleURLTypes"][0]["CFBundleURLSchemes"], ["powermove-staging"])
        for key in ("CFBundleDocumentTypes", "UTExportedTypeDeclarations", "CFBundleIconFile"):
            self.assertNotIn(key, info)
        self.assertEqual(info["SUScheduledCheckInterval"], 3600)
        # Its write guard lets it start no launchd job, so Sparkle's service does.
        self.assertIs(info["SUEnableInstallerLauncherService"], True)
        self.assertNotIn("SUEnableInstallerLauncherService", shipped)
        self.assertNotIn("SUScheduledCheckInterval", shipped)

    def finished(self, channel, holds=b"", feed=None):
        """A bundle as the packager leaves it, whose executable holds `holds`."""
        app = self.root / f"{channel}-{len(list(self.root.iterdir()))}.app"
        (app / "Contents/MacOS").mkdir(parents=True)
        (app / "Contents/MacOS/Powermove").write_bytes(b"code\0" + holds + b"\0code")
        feed = feed or (self.CLOUD + "/v1/updates/appcast.xml" if channel == "staging" else "https://github.com/a/b/appcast.xml")
        (app / "Contents/Info.plist").write_bytes(plistlib.dumps(package.info(channel, "2.1.0", "12", feed, self.KEY)))
        return app

    def test_a_bundle_holds_one_environments_names(self):
        cloud = self.CLOUD.encode()
        package.environment(self.finished("staging", cloud))
        package.environment(self.finished("cutover", b"https://cloud.trypowermove.com powermove://"))
        # What staging may hold, and why, is listed; the same beside it isn't.
        package.environment(self.finished("staging", cloud + b"\0com.zellzoi.powermove.native-beta\0library@users.trypowermove.com"))
        for holds in (b"https://cloud.trypowermove.com", b"com.zellzoi.powermove\0", b"a@users.trypowermove.com",
                      b"https://github.com/iterative-computer/powermove/releases/latest/download/appcast.xml"):
            with self.assertRaisesRegex(ValueError, "another environment"):
                package.environment(self.finished("staging", cloud + b"\0" + holds))
        for holds in (b"powermove-staging://", b"com.powermove.staging", b"Powermove Staging", b"X-Powermove-Update-Key"):
            with self.assertRaisesRegex(ValueError, "another environment"):
                package.environment(self.finished("cutover", holds))
        # One built without its cloud, or for another than it updates from.
        for holds in (b"https://powermove-staging.invalid", b"https://elsewhere.example"):
            with self.assertRaises(ValueError):
                package.environment(self.finished("staging", holds))
        with self.assertRaises(ValueError):
            package.environment(self.finished("cutover", feed=self.CLOUD + "/v1/updates/appcast.xml"))
        # Beside the executable counts too.
        app = self.finished("cutover")
        (app / "Contents/Resources").mkdir()
        (app / "Contents/Resources/panel.js").write_bytes(b"fetch('powermove-staging')")
        with self.assertRaisesRegex(ValueError, "panel.js"):
            package.environment(app)

    def test_what_a_merge_brought_is_said_instead_of_the_merge(self):
        said = {"--first-parent": "c3\tc2 b2\tMerge branch 'b'\nc2\tc1\tTwo\n", "--no-merges": "From b\nAlso from b\n"}

        def git(args, **_):
            return unittest.mock.Mock(stdout=said[args[2]])
        self.assertEqual(package.changes(run=git), [{"commit": "c3", "titles": ["From b", "Also from b"]}, {"commit": "c2", "titles": ["Two"]}])

    def test_only_dev_bundles_take_their_own_lane_id(self):
        self.assertEqual(package.info("dev", "2.0.0", "1", bundle_id="com.powermove.native.dev.w122")
                         ["CFBundleIdentifier"], "com.powermove.native.dev.w122")
        for channel, value in (("cutover", "com.powermove.native.dev.w122"), ("dev", "com.zellzoi.powermove"),
                               ("dev", "com.powermove.native.dev")):
            with self.assertRaises(ValueError):
                package.info(channel, "2.0.0", "1", bundle_id=value)

    def test_invalid_bundle_version_build_and_channel_fail(self):
        for channel, version, build in (("unknown", "2.0.0", "1"), ("cutover", "2.0.0-beta.1", "1"),
                                        ("cutover", "2.0.0", "-1"), ("cutover", "x", "1")):
            with self.assertRaises(ValueError):
                package.info(channel, version, build)

    def test_existing_bundle_and_linked_destination_are_preserved(self):
        self.bundle()
        before = (self.app / "Contents/Info.plist").read_bytes()
        with self.assertRaises(ValueError):
            self.bundle()
        self.assertEqual((self.app / "Contents/Info.plist").read_bytes(), before)
        link = self.root / "link"
        link.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(ValueError):
            package.new_destination(link / "new.app")

    def test_a_missing_worker_helper_fails_instead_of_packaging_a_broken_app(self):
        (self.root / "pm-store-helper").unlink()
        with self.assertRaisesRegex(ValueError, "pm-store-helper"):
            self.bundle()

    def test_non_native_or_linked_executable_is_rejected(self):
        self.binary.write_bytes(b"#!/bin/sh\nexec node main.js\n")
        with self.assertRaises(ValueError):
            self.bundle()
        self.binary.unlink()
        self.binary.symlink_to(package.HERE / "package.py")
        with self.assertRaises(ValueError):
            self.bundle()
        self.assertFalse(self.app.exists())

    def test_sparkle_needs_framework_feed_and_key_together(self):
        key = "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU="
        with self.assertRaises(ValueError):
            self.bundle(sparkle_feed="https://updates.invalid/appcast.xml", sparkle_key=key)
        self.assertFalse(self.app.exists())
        with self.assertRaises(ValueError):
            package.info("cutover", "2.0.0", "1", "https://updates.invalid/native/appcast.xml")

    def test_sparkle_checks_daily_downloads_in_the_background_and_requires_signed_feed(self):
        key = "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU="
        info = package.info("cutover", "2.0.0", "1", "https://updates.invalid/native/appcast.xml", key)
        self.assertEqual(info["SUPublicEDKey"], key)
        self.assertTrue(info["SUEnableAutomaticChecks"])
        # Updates download in the background by default (Settings › General).
        self.assertTrue(info["SUAutomaticallyUpdate"])
        self.assertTrue(info["SUVerifyUpdateBeforeExtraction"])
        self.assertTrue(info["SURequireSignedFeed"])

    def test_shipping_feeds_are_https_and_dev_feeds_are_loopback_only(self):
        key = "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU="
        for url in ("http://updates.invalid/a", "https://u:p@updates.invalid/a", "https://updates.invalid/a?q=1",
                    "https://updates.invalid/a#x", "https://updates.invalid/latest-mac.yml",
                    "http://127.0.0.1:8765/appcast.xml"):
            with self.assertRaises(ValueError):
                package.info("cutover", "2.0.0", "1", url, key)
        # A dev or lane build never names the real feed.
        for url in ("https://github.com/iterative-computer/powermove/releases/latest/download/appcast.xml",
                    "http://localhost.invalid/appcast.xml", "http://u:p@127.0.0.1/appcast.xml"):
            with self.assertRaises(ValueError):
                package.info("dev", "2.0.0", "1", url, key)
        for url in ("http://127.0.0.1:8765/appcast.xml", "http://[::1]:8765/appcast.xml"):
            self.assertEqual(package.info("dev", "2.0.0", "1", url, key)["SUFeedURL"], url)

    def test_release_resources_and_transcribe_runtime_are_bundled(self):
        runtime = self.root / "transcribe"
        runtime.mkdir()
        (runtime / "contract.json").write_text("{}")
        (runtime / "libtranscribe.dylib").write_bytes(self.binary.read_bytes())
        for name, source in package.RESOURCES.items():
            path = package.NATIVE / source
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"synthetic " + name.encode())
        self.bundle(transcribe_runtime=runtime)
        resources = self.app / "Contents/Resources"
        self.assertTrue((resources / "transcribe/contract.json").is_file())
        self.assertIn(resources / "transcribe/libtranscribe.dylib", package.nested_code(self.app))
        for name in package.RESOURCES:
            self.assertTrue((resources / name).is_file(), name)

    def test_assets_compile_uses_existing_accent_and_minimum_os(self):
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.bundle(self.binary, self.app, "cutover", "2.0.0", "12")
        command = [str(x) for x in run.call_args.args[0]]
        self.assertEqual(command[:2], ["xcrun", "actool"])
        self.assertIn("AccentColor", command)
        self.assertIn("26.0", command)

    def test_signing_requires_compiled_assets_and_runtime_identity(self):
        self.bundle()
        with patch.object(package, "macos"), patch.dict(os.environ, {}, clear=True), patch.object(package, "run") as run:
            with self.assertRaises(ValueError):
                package.sign(self.app)
            with self.assertRaises(ValueError):
                package.sign(self.app, "-")
            with self.assertRaises(ValueError):
                package.sign(self.app, "synthetic identity selector")
            run.assert_not_called()

    def test_signs_nested_code_inside_out_and_verifies_all_architectures(self):
        self.bundle()
        resources = self.app / "Contents/Resources"
        (resources / "Assets.car").write_bytes(b"synthetic catalog")
        helper = self.app / "Contents/Helpers/helper"
        helper.write_bytes(self.binary.read_bytes())
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.sign(self.app, "synthetic identity selector")
        calls = [[str(x) for x in c.args[0]] for c in run.call_args_list]
        nested = [c[-1] for c in calls[:-2]]
        self.assertIn(str(helper), nested)  # inside out: nested code before the app
        self.assertIn(str(self.app / "Contents/Frameworks/libavformat.63.dylib"), nested)
        self.assertEqual(calls[-2][-1], str(self.app))
        self.assertIn("--entitlements", calls[-2])
        self.assertIn("--all-architectures", calls[-1])
        self.assertTrue(all("--deep" not in c for c in calls[:-1]))
        self.assertTrue(all("runtime" in c for c in calls[:-1]))
        self.assertTrue(all("requirements" not in arg for c in calls for arg in c))

    def test_store_helper_gets_jit_entitlement_while_other_helpers_do_not(self):
        self.bundle()
        (self.app / "Contents/Resources/Assets.car").write_bytes(b"synthetic catalog")
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.sign(self.app, "synthetic identity selector")
        calls = {c[-1]: c for c in ([str(x) for x in call.args[0]] for call in run.call_args_list[:-1])}
        store_helper = calls[str(self.app / "Contents/MacOS/pm-store-helper")]
        self.assertIn("--entitlements", store_helper)
        self.assertEqual(
            store_helper[store_helper.index("--entitlements") + 1],
            str(package.HERE / "entitlements/store-helper.plist"),
        )
        self.assertIn("--preserve-metadata=identifier", store_helper)
        self.assertNotIn("--preserve-metadata=identifier,entitlements", store_helper)
        for name in ("pm-glsl-compiler", "ffmpeg", "ffprobe"):
            other = calls[str(self.app / "Contents/MacOS" / name)]
            self.assertNotIn("--entitlements", other)
            self.assertIn("--preserve-metadata=identifier,entitlements", other)

    def test_verify_helpers_checks_entitlements_and_seatbelt_ready_frame(self):
        self.bundle()
        entitlements = (package.HERE / "entitlements/store-helper.plist").read_bytes()
        ready = json.dumps({"v": 1, "kind": "ready", "confinement": {"platform": "macos", "seatbelt": True}}).encode()
        ready_frame = package.struct.pack("<I", len(ready)) + ready

        def ok_run(argv, **_):
            if argv[0] == "codesign":
                return unittest.mock.Mock(returncode=0, stdout=entitlements)
            if argv[0] == "otool":
                return unittest.mock.Mock(returncode=0, stdout="")
            return unittest.mock.Mock(returncode=1, stdout=ready_frame)

        with patch.object(package, "macos"), patch.object(package.subprocess, "run", side_effect=ok_run):
            package.verify_helpers(self.app)

        def missing_jit_run(argv, **_):
            if argv[0] == "codesign":
                return unittest.mock.Mock(returncode=0, stdout=b"")
            return unittest.mock.Mock(returncode=1, stdout=ready_frame)

        with patch.object(package, "macos"), patch.object(package.subprocess, "run", side_effect=missing_jit_run):
            with self.assertRaisesRegex(ValueError, "entitlements mismatch"):
                package.verify_helpers(self.app)

        def crashed_helper_run(argv, **_):
            if argv[0] == "codesign":
                return unittest.mock.Mock(returncode=0, stdout=entitlements)
            return unittest.mock.Mock(returncode=-5, stdout=b"")

        with patch.object(package, "macos"), patch.object(package.subprocess, "run", side_effect=crashed_helper_run):
            with self.assertRaisesRegex(ValueError, "failed to start"):
                package.verify_helpers(self.app)

    def test_signing_refuses_file_and_directory_symlinks_escaping_the_app(self):
        self.bundle()
        for directory in (False, True):
            link = self.app / "Contents/Resources/link"
            target = self.root if directory else self.binary
            link.symlink_to(target, target_is_directory=directory)
            with self.assertRaises(ValueError):
                package.nested_code(self.app)
            link.unlink()

    def test_dmg_is_create_dmgs_window_signed_and_keeps_existing_output(self):
        self.bundle()
        destination = self.root / "Powermove.dmg"

        def fake_run(command, *_, **__):
            command = [str(x) for x in command]
            if any(c.startswith("create-dmg@") for c in command):
                (Path(command[-1]) / "Powermove.dmg").write_bytes(b"dmg")

        with patch.object(package, "macos"), patch.object(package, "run", side_effect=fake_run) as run, \
                patch.dict(package.os.environ, {"PM_CODESIGN_IDENTITY": "Developer ID Application: Test (TEAM)"}):
            package.dmg(self.app, destination)
            calls = [[str(x) for x in c.args[0]] for c in run.call_args_list]
            create = next(c for c in calls if any(x.startswith("create-dmg@") for x in c))
            self.assertIn("--no-code-sign", create)
            self.assertEqual(create[-2], str(self.app.resolve()))
            self.assertEqual(calls[-1][:2], ["codesign", "--force"])
            self.assertEqual(calls[-1][-1], str(destination))
            self.assertEqual(destination.read_bytes(), b"dmg")
            with self.assertRaises(ValueError):
                package.dmg(self.app, destination)
        other = self.root / "Other.dmg"
        other.write_bytes(b"retained existing DMG")
        with patch.object(package, "macos"), self.assertRaises(ValueError):
            package.dmg(self.app, other)
        self.assertEqual(other.read_bytes(), b"retained existing DMG")

    def test_transition_zip_is_full_keep_parent_archive_after_signature_verification(self):
        self.bundle()
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.transition_zip(self.app, self.root / "Powermove.zip")
        calls = [[str(x) for x in c.args[0]] for c in run.call_args_list]
        self.assertEqual(calls[0][0], "codesign")
        self.assertEqual(calls[1][:4], ["ditto", "-c", "-k", "--sequesterRsrc"])
        self.assertIn("--keepParent", calls[1])

    def test_notarization_uses_existing_keychain_profile_only_and_is_explicit(self):
        artifact = self.root / "Powermove.dmg"
        artifact.write_bytes(b"synthetic DMG")
        with patch.object(package, "macos"), patch.dict(os.environ, {}, clear=True), patch.object(package, "run") as run:
            with self.assertRaises(ValueError):
                package.notarize(artifact)
            run.assert_not_called()
            package.notarize(artifact, "synthetic-keychain-profile")
        calls = [[str(x) for x in c.args[0]] for c in run.call_args_list]
        self.assertEqual(calls[0][:3], ["xcrun", "notarytool", "submit"])
        self.assertIn("--keychain-profile", calls[0])
        with patch.object(package, "macos"), patch.dict(os.environ, {"PM_NOTARY_KEY": str(artifact),
                "PM_NOTARY_KEY_ID": "KEYID", "PM_NOTARY_ISSUER": "issuer"}, clear=True), \
                patch.object(package, "run") as api:
            package.notarize(artifact)
        submit = [str(x) for x in api.call_args_list[0].args[0]]
        self.assertEqual(submit[submit.index("--key") + 1], str(artifact))
        self.assertNotIn("--keychain-profile", submit)
        self.assertEqual(calls[1][:3], ["xcrun", "stapler", "staple"])
        self.assertEqual(calls[2][:3], ["xcrun", "stapler", "validate"])
        self.assertEqual(calls[3][0], "spctl")
        self.assertTrue(all("--password" not in c and "--apple-id" not in c for c in calls))

    def test_notarize_app_archives_for_submission_then_staples_app(self):
        self.bundle()
        with patch.object(package, "macos"), patch.object(package, "run") as run:
            package.notarize(self.app, "synthetic-keychain-profile")
        calls = [[str(x) for x in c.args[0]] for c in run.call_args_list]
        self.assertEqual(calls[1][0], "ditto")
        self.assertTrue(calls[2][3].endswith(".notary.zip"))
        self.assertEqual(calls[3][-1], str(self.app))
        self.assertEqual(calls[-1][1:5], ["--assess", "--type", "execute", str(self.app)])

    def test_sparkle_framework_version_pin_is_required_before_copying(self):
        framework = self.root / "Sparkle.framework"
        (framework / "Resources").mkdir(parents=True)
        path = framework / "Resources/Info.plist"
        path.write_bytes(plistlib.dumps({"CFBundleShortVersionString": "0.0.0"}))
        sparkle = dict(sparkle_framework=framework, sparkle_feed="https://updates.invalid/appcast.xml",
                       sparkle_key="BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=")
        with self.assertRaises(ValueError):
            self.bundle(**sparkle)
        self.assertFalse(self.app.exists())
        pin = json.loads((package.HERE / "sparkle-pin.json").read_text())
        path.write_bytes(plistlib.dumps({"CFBundleShortVersionString": pin["version"]}))
        self.bundle(**sparkle)
        self.assertTrue((self.app / "Contents/Frameworks/Sparkle.framework/Resources/Info.plist").is_file())

    def test_upstream_sparkle_archive_digest_is_checked_without_extracting(self):
        archive = self.root / "sparkle.tar.xz"
        archive.write_bytes(b"synthetic archive")
        with self.assertRaises(ValueError):
            package.verify_sparkle_archive(archive)
        pin = {"sha256": package.hashlib.sha256(archive.read_bytes()).hexdigest()}
        original = Path.read_text
        with patch.object(Path, "read_text", lambda path, *a, **kw: json.dumps(pin) if path.name == "sparkle-pin.json" else original(path, *a, **kw)):
            package.verify_sparkle_archive(archive)
        self.assertEqual(archive.read_bytes(), b"synthetic archive")

    def test_entitlements_are_minimal_and_have_no_broad_keychain_or_memory_bypass(self):
        app = plistlib.loads((package.HERE / "entitlements/app.plist").read_bytes())
        helper = plistlib.loads((package.HERE / "entitlements/helper.plist").read_bytes())
        store_helper = plistlib.loads((package.HERE / "entitlements/store-helper.plist").read_bytes())
        # The microphone is a comment recording's (comment_recording.rs).
        self.assertEqual(app, {"com.apple.security.cs.allow-jit": True, "com.apple.security.device.audio-input": True})
        self.assertEqual(helper, {})
        self.assertEqual(store_helper, {"com.apple.security.cs.allow-jit": True})


class AdhocProofSafetyTests(unittest.TestCase):
    def test_adhoc_cannot_sign_production_or_owner_bundle(self):
        with tempfile.TemporaryDirectory() as temp:
            app = Path(temp).resolve() / "Production.app"
            (app / "Contents/Resources").mkdir(parents=True)
            (app / "Contents/Info.plist").write_bytes(plistlib.dumps({"CFBundleIdentifier": "com.zellzoi.powermove"}))
            (app / "Contents/Resources/Assets.car").write_bytes(b"synthetic")
            with patch.object(package, "macos"), patch.object(package, "run") as calls:
                with self.assertRaises(ValueError):
                    package.sign(app, adhoc_proof=True)
                calls.assert_not_called()

    def test_adhoc_proof_never_uses_identity_or_timestamp_service(self):
        with tempfile.TemporaryDirectory() as temp:
            app = Path(temp).resolve() / "Synthetic.app"
            (app / "Contents/Resources").mkdir(parents=True)
            (app / "Contents/Info.plist").write_bytes(plistlib.dumps({"CFBundleIdentifier": "com.powermove.signature-proof"}))
            (app / "Contents/Resources/Assets.car").write_bytes(b"synthetic")
            with patch.object(package, "macos"), patch.object(package, "run") as calls:
                package.sign(app, identity="must-never-use", adhoc_proof=True)
                sign = calls.call_args_list[0].args[0]
                self.assertIn("--timestamp=none", sign)
                self.assertNotIn("runtime", sign)
                self.assertEqual(sign[sign.index("--sign") + 1], "-")


class ReleaseFeedTests(unittest.TestCase):
    """The feeds V1's electron-updater and V2's Sparkle read, from one ZIP."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.zip = self.root / "Powermove-2.0.0-mac-arm64.zip"
        self.zip.write_bytes(b"synthetic signed app archive")
        self.signed = []

    def feeds(self, **kwargs):
        def sign(tool, key, path, *extra):
            self.signed.append((Path(path).name, extra))
            return "c2ln" if extra == ("-p",) else ""
        with patch.object(package, "sparkle_sign", sign), patch.object(package, "verify_ed25519") as verify:
            out = package.feeds(self.zip, self.root / "feeds", "2.0.0", "2.0.0", "v2.0.0",
                                "iterative-computer/powermove", "sign_update", "key",
                                "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=",
                                date=package.datetime(2026, 11, 27, 9, 30, tzinfo=package.timezone.utc), **kwargs)
        verify.assert_called_once()
        return out

    def test_electron_feed_matches_what_electron_updater_reads(self):
        out = self.feeds()
        digest = package.base64.b64encode(package.hashlib.sha512(self.zip.read_bytes()).digest()).decode()
        latest = (out / "latest-mac.yml").read_text()
        self.assertEqual(latest, (out / "beta-mac.yml").read_text())
        self.assertEqual(latest, f"""version: 2.0.0
files:
  - url: Powermove-2.0.0-mac-arm64.zip
    sha512: {digest}
    size: {self.zip.stat().st_size}
minimumSystemVersion: 25.0.0
path: Powermove-2.0.0-mac-arm64.zip
sha512: {digest}
releaseDate: '2026-11-27T09:30:00.000Z'
""")
        # electron-updater keeps arm64 files for Apple silicon V1 (MacUpdater.js).
        self.assertIn("arm64", self.zip.name)

    def test_sparkle_appcast_is_signed_and_points_at_the_tagged_archive(self):
        out = self.feeds()
        appcast = (out / "appcast.xml").read_text()
        self.assertIn('url="https://github.com/iterative-computer/powermove/releases/download/v2.0.0/'
                      'Powermove-2.0.0-mac-arm64.zip"', appcast)
        self.assertIn('sparkle:edSignature="c2ln"', appcast)
        self.assertIn(f'length="{self.zip.stat().st_size}"', appcast)
        self.assertIn("<sparkle:version>2.0.0</sparkle:version>", appcast)
        self.assertIn("<sparkle:minimumSystemVersion>26.0</sparkle:minimumSystemVersion>", appcast)
        self.assertEqual(self.signed, [(self.zip.name, ("-p",)), ("appcast.xml", ())])
        import xml.etree.ElementTree as ET
        ET.fromstring(appcast)

    def test_feeds_refuse_wrong_names_tags_and_existing_outputs(self):
        with self.assertRaises(ValueError):
            package.feeds(self.zip, self.root / "a", "2.0.1", "2.0.1", "v2.0.1", "o/r", "s", "k", "x")
        with self.assertRaises(ValueError):
            package.feeds(self.zip, self.root / "a", "2.0.0", "2.0.0", "2.0.0", "o/r", "s", "k", "x")
        self.feeds()
        with self.assertRaises(ValueError):
            self.feeds()

    def test_v1_requirement_is_the_shipped_production_identity(self):
        requirement = package.v1_requirement()
        self.assertTrue(requirement.startswith('identifier "com.zellzoi.powermove" and anchor apple generic'))
        self.assertIn('certificate leaf[subject.OU] = "8JTS5XWJJN"', requirement)
        self.assertEqual(package.IDS["cutover"], "com.zellzoi.powermove")
        self.assertEqual(package.info("cutover", "2.0.0", "2.0.0")["CFBundleIdentifier"], "com.zellzoi.powermove")

    def test_continuity_checks_v1_requirement_identifier_and_arm64(self):
        app = self.root / "Powermove.app"
        (app / "Contents/MacOS").mkdir(parents=True)
        info = {"CFBundleIdentifier": "com.zellzoi.powermove", "CFBundleExecutable": "Powermove"}
        (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
        lipo = unittest.mock.Mock(stdout="arm64\n")
        with patch.object(package, "macos"), patch.object(package.subprocess, "run", return_value=lipo):
            calls = []
            package.continuity(app, run=calls.append)
            self.assertEqual(calls[0][-3:], ["-R", "=" + package.v1_requirement(), app])
            lipo.stdout = "x86_64\n"
            with self.assertRaises(ValueError):
                package.continuity(app, run=calls.append)
            info["CFBundleIdentifier"] = "com.zellzoi.powermove.native-beta"
            (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
            with self.assertRaises(ValueError):
                package.continuity(app, run=calls.append)

    def test_release_script_archive_and_feeds_do_not_require_cargo_target_dir(self):
        script = package.HERE / "release.sh"
        env = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
        env.pop("PM_RELEASE_VERSION", None)
        for command in ("archive", "feeds"):
            result = package.subprocess.run(["bash", str(script), command], env=env, capture_output=True, text=True)
            self.assertNotIn("CARGO_TARGET_DIR", result.stderr)
            self.assertIn("PM_RELEASE_VERSION", result.stderr)

    def test_release_script_builds_with_dist_profile_and_omits_agent_runtimes_by_default(self):
        script = package.HERE / "release.sh"
        log = self.root / "cargo.log"
        fake_cargo = self.root / "fake-cargo"
        fake_cargo.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {str(log)!r}\n")
        fake_cargo.chmod(0o755)
        env = {
            "PATH": os.environ.get("PATH", ""),
            "CARGO_TARGET_DIR": str(self.root / "target"),
            "OIDN_DIR": str(self.root / "oidn"),
            "PM_CARGO": str(fake_cargo),
            "PM_BUILD_COMMIT": "0123456789",
        }
        result = package.subprocess.run(["bash", str(script), "build"], env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = log.read_text().splitlines()
        self.assertEqual(len(lines), 3)
        self.assertIn("pm-engine-service/studio-oidn", lines[0])
        for line in lines:
            self.assertIn("--profile dist", line)
            self.assertNotIn("--release", line)

        # release.sh app must not require PM_CODEX_VENDOR or PM_CLAUDE_RUNTIME and
        # must resolve binaries from $CARGO_TARGET_DIR/dist by default.
        app_env = {
            "PATH": os.environ.get("PATH", ""),
            "PM_RELEASE_VERSION": "2.0.6",
            "CARGO_TARGET_DIR": str(self.root / "target"),
            "SPARKLE_DIR": str(self.root / "sparkle"),
            "PM_SPARKLE_PUBLIC_KEY": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=",
            "PM_FFMPEG_DIR": str(self.root / "ffmpeg"),
            "PM_TRANSCRIBE_RUNTIME": str(self.root / "transcribe"),
        }
        result = package.subprocess.run(
            ["bash", str(script), "app", str(self.root / "out")],
            env=app_env, capture_output=True, text=True,
        )
        self.assertNotIn("PM_CODEX_VENDOR", result.stderr)
        self.assertNotIn("PM_CLAUDE_RUNTIME", result.stderr)

    def test_symbols_reuses_packed_dsym_and_falls_back_to_dsymutil(self):
        binary = self.root / "powermove-native"
        binary.write_bytes(bytes.fromhex("cffaedfe") + b"synthetic native binary")
        binary.chmod(0o755)
        with patch.object(package, "macos"), patch.dict(os.environ, {}, clear=True), \
                patch.object(package, "has_rust_line_tables", return_value=True):
            calls = []
            out_fallback = self.root / "symbols-fallback"
            package.symbols(binary, out_fallback, "2.0.6", "2.0.6", run=calls.append)
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], "dsymutil")

            # Cargo links the packed dSYM beside the binary from deps/.
            packed = self.root / "deps/powermove_native-0123.dSYM"
            (packed / "Contents/Resources/DWARF").mkdir(parents=True)
            (packed / "Contents/Resources/DWARF/powermove_native-0123").write_bytes(b"packed dwarf")
            (self.root / "powermove-native.dSYM").symlink_to(packed)
            calls.clear()
            out_packed = self.root / "symbols-packed"
            package.symbols(binary, out_packed, "2.0.6", "2.0.6", run=calls.append)
            self.assertEqual(calls, [])
            self.assertEqual(
                (out_packed / "powermove-native.dSYM/Contents/Resources/DWARF/powermove-native").read_bytes(),
                b"packed dwarf",
            )

    def test_upload_uses_saved_symbols_and_environment_credentials(self):
        calls = []
        folder = self.root / "symbols"
        (folder / "powermove-native.dSYM").mkdir(parents=True)
        with patch.dict(os.environ, {}, clear=True):
            with self.assertRaisesRegex(ValueError, "POSTHOG_CLI_API_KEY"):
                package.upload_symbols(folder, "2.1.2", "2.1.2", run=calls.append)
            os.environ["POSTHOG_CLI_API_KEY"] = "synthetic"
            package.upload_symbols(folder, "2.1.2", "2.1.2", run=calls.append)
            self.assertEqual(os.environ["POSTHOG_CLI_PROJECT_ID"], package.POSTHOG_PROJECT)
            self.assertEqual(os.environ["POSTHOG_CLI_HOST"], package.POSTHOG_APP_HOST)
        self.assertEqual(calls, [[
            "posthog-cli", "dsym", "upload", "--directory", folder,
            "--main-dsym", "powermove-native.dSYM", "--release-name", "powermove",
            "--release-version", "2.1.2", "--build", "2.1.2", "--skip-on-conflict",
        ]])

    def test_symbols_refuses_a_dsym_without_rust_line_tables(self):
        binary = self.root / "powermove-native"
        binary.write_bytes(bytes.fromhex("cffaedfe") + b"synthetic native binary")
        binary.chmod(0o755)
        with patch.object(package, "macos"), patch.dict(os.environ, {}, clear=True), \
                patch.object(package, "has_rust_line_tables", return_value=False):
            with self.assertRaisesRegex(ValueError, "no Rust line tables"):
                package.symbols(binary, self.root / "symbols", "2.0.6", "2.0.6", run=lambda _: None)
            package.symbols(binary, self.root / "symbols-debug", "2.0.6", "2.0.6",
                            run=lambda _: None, line_tables=False)

    def test_default_bundle_does_not_embed_codex_or_claude_runtimes(self):
        # Verified directly on PackagingTests helper conventions via package.bundle.
        repo = self.root / "fixture-repo"
        native = repo / "apps/native"
        shutil.copytree(package.HERE / "tests/fixtures/Assets.xcassets", native / "bundle/Assets.xcassets")
        for name in ("icon.icns", "document.icns"):
            (native / "bundle" / name).write_bytes(b"synthetic icon input")
        binary = self.root / "bin-native"
        binary.write_bytes(bytes.fromhex("cffaedfe") + b"synthetic native binary")
        binary.chmod(0o755)
        for helper in package.HELPERS:
            (self.root / helper).write_bytes(binary.read_bytes())
            (self.root / helper).chmod(0o755)
        ffmpeg_dir = self.root / "ffmpeg-out"
        (ffmpeg_dir / "bin").mkdir(parents=True)
        for tool in ("ffmpeg", "ffprobe"):
            shutil.copy2(binary, ffmpeg_dir / "bin" / tool)
        (ffmpeg_dir / "lib").mkdir()
        shutil.copy2(binary, ffmpeg_dir / "lib/libavformat.63.dylib")
        app = self.root / "Slim.app"
        with patch.object(package, "ROOT", repo), patch.object(package, "NATIVE", native), \
                patch.dict(os.environ, {"PM_FFMPEG_DIR": str(ffmpeg_dir)}):
            package.bundle(binary, app, "cutover", "2.0.6", "2.0.6", compile_assets=False)
        self.assertFalse((app / "Contents/Resources/codex").exists())
        self.assertFalse((app / "Contents/Resources/claude").exists())

    def test_package_bundles_and_verifies_oidn_runtime_and_rejects_missing_parts(self):
        import json, struct
        app = self.root / "Oidn.app"
        macos_dir = app / "Contents/MacOS"
        fw_dir = app / "Contents/Frameworks"
        res_dir = app / "Contents/Resources"
        macos_dir.mkdir(parents=True)
        fw_dir.mkdir(parents=True)
        (res_dir / "oidn-notices").mkdir(parents=True)
        exe = macos_dir / "Powermove"
        exe.write_bytes(b"macho")
        exe.chmod(0o755)
        for h in package.HELPERS:
            p = macos_dir / h
            p.write_bytes(b"helper")
            p.chmod(0o755)
        for tool in ("ffmpeg", "ffprobe"):
            p = macos_dir / tool
            p.write_bytes(b"tool")
            p.chmod(0o755)
        for dylib in (
            "libOpenImageDenoise.2.5.1.dylib",
            "libOpenImageDenoise_core.2.5.1.dylib",
            "libOpenImageDenoise_device_cpu.2.5.1.dylib",
            "libOpenImageDenoise_device_metal.2.5.1.dylib",
            "libtbb.12.19.dylib",
            "libavformat.63.dylib",
        ):
            (fw_dir / dylib).write_bytes(b"dylib")
        (fw_dir / "libOpenImageDenoise.2.dylib").symlink_to("libOpenImageDenoise.2.5.1.dylib")
        (fw_dir / "libtbb.12.dylib").symlink_to("libtbb.12.19.dylib")
        (res_dir / "oidn-notices/LICENSE.txt").write_text("Apache-2.0\n")

        ready = json.dumps({"kind": "ready", "confinement": {"seatbelt": True}}).encode("utf-8")
        ready_frame = struct.pack("<I", len(ready)) + ready
        ent_plist = (package.HERE / "entitlements/store-helper.plist").read_bytes()
        bad_rpath = [False]

        def fake_run(cmd, *args, **kwargs):
            if cmd[0] == "codesign":
                return package.subprocess.CompletedProcess(cmd, 0, stdout=ent_plist, stderr=b"")
            if Path(cmd[0]).name == "pm-store-helper":
                return package.subprocess.CompletedProcess(cmd, 0, stdout=ready_frame, stderr=b"")
            if cmd[0] == "otool" and cmd[1] == "-L":
                target = Path(cmd[2]).name
                out = "\t@rpath/libOpenImageDenoise.2.dylib (compatibility version 2.0.0)\n" if target == "Powermove" else "\t/usr/lib/libSystem.B.dylib\n"
                return package.subprocess.CompletedProcess(cmd, 0, stdout=out if kwargs.get("text") else out.encode(), stderr="" if kwargs.get("text") else b"")
            if cmd[0] == "otool" and cmd[1] == "-l":
                out = "cmd LC_RPATH\n  path @executable_path/../Frameworks (offset 12)\n"
                if bad_rpath[0]:
                    out += "cmd LC_RPATH\n  path /opt/homebrew/lib (offset 12)\n"
                return package.subprocess.CompletedProcess(cmd, 0, stdout=out if kwargs.get("text") else out.encode(), stderr="" if kwargs.get("text") else b"")
            return package.subprocess.CompletedProcess(cmd, 0, stdout="" if kwargs.get("text") else b"", stderr="" if kwargs.get("text") else b"")

        with patch.object(package.subprocess, "run", side_effect=fake_run):
            # Complete 5-dylib + notices + @executable_path/../Frameworks passes.
            package.verify_helpers(app)
            # Leaked build-machine rpath fails verification.
            bad_rpath[0] = True
            with self.assertRaisesRegex(ValueError, "build-machine rpath"):
                package.verify_helpers(app)
            bad_rpath[0] = False
            # Missing notices fails verification.
            shutil.rmtree(res_dir / "oidn-notices")
            with self.assertRaisesRegex(ValueError, "oidn-notices"):
                package.verify_helpers(app)
            (res_dir / "oidn-notices").mkdir()
            (res_dir / "oidn-notices/LICENSE.txt").write_text("Apache-2.0\n")
            # Missing TBB dylib fails verification.
            (fw_dir / "libtbb.12.19.dylib").unlink()
            (fw_dir / "libtbb.12.dylib").unlink()
            with self.assertRaisesRegex(ValueError, "libtbb"):
                package.verify_helpers(app)

    def test_bundle_invokes_oidn_bundler_scrubs_rpath_and_requires_oidn_dir(self):
        repo = self.root / "fixture-oidn"
        native = repo / "apps/native"
        shutil.copytree(package.HERE / "tests/fixtures/Assets.xcassets", native / "bundle/Assets.xcassets")
        for name in ("icon.icns", "document.icns"):
            (native / "bundle" / name).write_bytes(b"synthetic icon input")
        binary = self.root / "bin-oidn"
        binary.write_bytes(bytes.fromhex("cffaedfe") + b"synthetic native binary")
        binary.chmod(0o755)
        for helper in package.HELPERS:
            (self.root / helper).write_bytes(binary.read_bytes())
            (self.root / helper).chmod(0o755)
        ffmpeg_dir = self.root / "ffmpeg-oidn"
        (ffmpeg_dir / "bin").mkdir(parents=True)
        for tool in ("ffmpeg", "ffprobe"):
            shutil.copy2(binary, ffmpeg_dir / "bin" / tool)
        (ffmpeg_dir / "lib").mkdir()
        shutil.copy2(binary, ffmpeg_dir / "lib/libavformat.63.dylib")
        oidn_dir = self.root / "oidn-2.5.1"
        oidn_dir.mkdir()

        def fake_run(cmd, *args, **kwargs):
            if cmd[0] == "otool" and cmd[1] == "-L":
                out = "\t@rpath/libOpenImageDenoise.2.dylib (compatibility version 2.0.0)\n"
                return package.subprocess.CompletedProcess(cmd, 0, stdout=out if kwargs.get("text") else out.encode(), stderr="" if kwargs.get("text") else b"")
            if cmd[0] == "otool" and cmd[1] == "-l":
                out = "cmd LC_RPATH\n  path /Users/ci/oidn/lib (offset 12)\ncmd LC_RPATH\n  path @executable_path/../Frameworks (offset 12)\n"
                return package.subprocess.CompletedProcess(cmd, 0, stdout=out if kwargs.get("text") else out.encode(), stderr="" if kwargs.get("text") else b"")
            return package.subprocess.CompletedProcess(cmd, 0, stdout="" if kwargs.get("text") else b"", stderr="" if kwargs.get("text") else b"")

        # 1) Missing OIDN_DIR raises ValueError when executable links OIDN.
        app_missing = self.root / "NeedsOidn.app"
        with patch.object(package, "ROOT", repo), patch.object(package, "NATIVE", native), \
                patch.object(package, "run", lambda cmd: None), \
                patch.object(package.subprocess, "run", side_effect=fake_run), \
                patch.dict(os.environ, {"PM_FFMPEG_DIR": str(ffmpeg_dir)}, clear=False):
            os.environ.pop("OIDN_DIR", None)
            with self.assertRaisesRegex(ValueError, "OIDN_DIR"):
                package.bundle(binary, app_missing, "cutover", "2.0.6", "2.0.6", compile_assets=True)

        # 2) Passing oidn_dir invokes bundle-oidn.py --no-sign and scrubs absolute rpath.
        calls = []
        app_ok = self.root / "WithOidn.app"
        with patch.object(package, "ROOT", repo), patch.object(package, "NATIVE", native), \
                patch.object(package, "run", calls.append), \
                patch.object(package.subprocess, "run", side_effect=fake_run), \
                patch.dict(os.environ, {"PM_FFMPEG_DIR": str(ffmpeg_dir)}, clear=False):
            package.bundle(binary, app_ok, "cutover", "2.0.6", "2.0.6", compile_assets=True, oidn_dir=oidn_dir)
        oidn_calls = [c for c in calls if any("bundle-oidn.py" in str(a) for a in c)]
        self.assertEqual(len(oidn_calls), 1)
        self.assertIn("--no-sign", oidn_calls[0])
        self.assertIn(str(oidn_dir), oidn_calls[0])
        scrub_calls = [c for c in calls if c[:2] == ["install_name_tool", "-delete_rpath"]]
        self.assertTrue(any("/Users/ci/oidn/lib" in c for c in scrub_calls))


if __name__ == "__main__":
    unittest.main()
