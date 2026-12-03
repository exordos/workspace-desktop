import hashlib
import json
import pathlib
import subprocess
import tempfile
import unittest
import zipfile


SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "build-update-policy.py"


class BuildUpdatePolicyTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp.name)
        self.packages = self.root / "packages"
        self.packages.mkdir()
        for name in ("workspace-desktop-windows-x64.msi", "workspace-desktop-linux-x64.tar.gz"):
            (self.packages / name).write_bytes(("package:" + name).encode())
        with zipfile.ZipFile(self.packages / "workspace-desktop-macos-arm64.zip", "w") as archive:
            archive.writestr("Workspace Desktop.app/Contents/Info.plist", b"<?xml version='1.0'?><plist version='1.0'><dict><key>LSMinimumSystemVersion</key><string>12.0</string></dict></plist>")
        self.policy = self.root / "policy.json"
        self.policy.write_text(json.dumps({"schemaVersion": 1, "defaults": {"offer": {"priority": "optional", "systemNotice": "off"}, "requiredUpdate": None}, "overrides": {}}))

    def tearDown(self):
        self.temp.cleanup()

    def run_script(self, tag="v1.2.3"):
        return subprocess.run(["python3", str(SCRIPT), "--policy", str(self.policy), "--packages", str(self.packages), "--tag", tag, "--output", str(self.root / "update-policy.json")], capture_output=True, text=True)

    def test_writes_plain_payload_with_verified_packages(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = json.loads((self.root / "update-policy.json").read_text())
        self.assertEqual(set(payload), {"product", "channel", "releaseVersion", "schemaVersion", "defaults", "overrides", "packages"})
        self.assertEqual(payload["product"], "workspace-desktop")
        self.assertEqual(payload["channel"], "stable")
        self.assertEqual(payload["releaseVersion"], "1.2.3")
        self.assertEqual(set(payload["packages"]), {"macos-aarch64", "windows-x86_64", "linux-x86_64"})
        self.assertEqual(payload["packages"]["macos-aarch64"]["minimumOsVersion"], "12.0")
        self.assertNotIn("minimumOsVersion", payload["packages"]["linux-x86_64"])
        for platform, item in payload["packages"].items():
            package = self.packages / item["assetName"]
            self.assertEqual(item["sizeBytes"], package.stat().st_size)
            self.assertEqual(item["sha256"], hashlib.sha256(package.read_bytes()).hexdigest())

    def test_rejects_duplicate_config_fields(self):
        self.policy.write_text('{"schemaVersion":1,"schemaVersion":1,"defaults":{"offer":{"priority":"optional","systemNotice":"off"},"requiredUpdate":null},"overrides":{}}')
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate JSON field", result.stderr)

    def test_requires_the_apple_silicon_package(self):
        (self.packages / "workspace-desktop-macos-arm64.zip").unlink()
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing or empty package: workspace-desktop-macos-arm64.zip", result.stderr)

    def test_rejects_malformed_and_unknown_policy(self):
        policy = json.loads(self.policy.read_text())
        policy["surprise"] = True
        self.policy.write_text(json.dumps(policy))
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown fields", result.stderr)

    def test_accepts_partial_override_and_explicit_null(self):
        policy = json.loads(self.policy.read_text())
        policy["defaults"]["requiredUpdate"] = {"minimumVersion": "1.1.0", "enforceAt": "2026-12-10T09:00:00Z", "expiresAt": "2027-01-10T09:00:00Z", "reason": "security", "systemNotice": "off"}
        policy["overrides"] = {"windows-x86_64": {"requiredUpdate": {"enforceAt": "2026-12-17T09:00:00Z"}}, "macos-aarch64": {"requiredUpdate": None}, "linux-x86_64": {"offer": {"systemNotice": "eachLaunch"}}}
        self.policy.write_text(json.dumps(policy))
        self.assertEqual(self.run_script().returncode, 0)

    def test_rejects_unknown_override_platform_and_enum(self):
        policy = json.loads(self.policy.read_text())
        policy["overrides"] = {"plan9-x86_64": {"requiredUpdate": None}}
        self.policy.write_text(json.dumps(policy))
        self.assertNotEqual(self.run_script().returncode, 0)
        policy["overrides"] = {"windows-x86_64": {"offer": {"priority": "urgent"}}}
        self.policy.write_text(json.dumps(policy))
        self.assertNotEqual(self.run_script().returncode, 0)

    def test_rejects_prerelease_tag(self):
        result = self.run_script(tag="v1.2.3-beta.1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("stable vMAJOR.MINOR.PATCH", result.stderr)

    def test_rejects_cutoff_above_stable_tag(self):
        policy = json.loads(self.policy.read_text())
        policy["defaults"]["requiredUpdate"] = {"minimumVersion": "1.2.4", "enforceAt": "2026-12-10T09:00:00Z", "expiresAt": "2027-01-10T09:00:00Z", "reason": "security", "systemNotice": "off"}
        self.policy.write_text(json.dumps(policy))
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exceeds release version", result.stderr)

    def test_rejects_semver_outside_core_supported_range(self):
        policy = json.loads(self.policy.read_text())
        policy["defaults"]["requiredUpdate"] = {"minimumVersion": "18446744073709551616.0.0", "enforceAt": "2026-12-10T09:00:00Z", "expiresAt": "2027-01-10T09:00:00Z", "reason": "security", "systemNotice": "off"}
        self.policy.write_text(json.dumps(policy))
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("outside the supported range", result.stderr)


if __name__ == "__main__":
    unittest.main()
