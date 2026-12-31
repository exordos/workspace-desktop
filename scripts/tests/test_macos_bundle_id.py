import pathlib
import plistlib
import re
import unittest


class MacOSBundleIDTests(unittest.TestCase):
    def test_release_and_updater_use_the_shared_apple_identifier(self):
        root = pathlib.Path(__file__).resolve().parents[2]
        desktop = root / "crates/workspace-desktop"
        with (desktop / "macos/Info.plist").open("rb") as stream:
            app = plistlib.load(stream)
        bundle_id = app["CFBundleIdentifier"]
        self.assertEqual(bundle_id, "com.exordos.workspace.desktop")
        self.assertEqual(app["CFBundleURLTypes"][0]["CFBundleURLSchemes"], ["ew"])
        project = root / "ios/Workspace/Workspace.xcodeproj/project.pbxproj"
        ids = re.findall(
            r"PRODUCT_BUNDLE_IDENTIFIER = ([^;]+);",
            project.read_text(encoding="utf-8"),
        )
        self.assertCountEqual(ids, [bundle_id, bundle_id + ".tests"] * 2)
        updater = desktop / "src/gpui_client/client/updates/package/macos.rs"
        self.assertIn(
            f'identifier "{bundle_id}" and anchor apple generic',
            updater.read_text(encoding="utf-8"),
        )
