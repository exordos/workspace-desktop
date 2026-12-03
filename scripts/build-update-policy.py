#!/usr/bin/env python3
"""Собирает стабильный снимок политики из готовых релизных пакетов."""

import argparse
import datetime as dt
import hashlib
import json
import plistlib
import re
import sys
import tempfile
import zipfile
from pathlib import Path

PAYLOAD_TYPE = "application/vnd.workspace-desktop.update-policy.v1+json"
PLATFORMS = {
    "macos-x86_64": "workspace-desktop-macos-x86_64.zip",
    "macos-aarch64": "workspace-desktop-macos-arm64.zip",
    "windows-x86_64": "workspace-desktop-windows-x64.msi",
    "linux-x86_64": "workspace-desktop-linux-x64.tar.gz",
}
SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
UTC = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
MAX_SEMVER_COMPONENT = (1 << 64) - 1


def fail(message):
    raise ValueError(message)


def exact_keys(value, expected, where):
    if not isinstance(value, dict):
        fail(f"{where} must be an object")
    extra = set(value) - set(expected)
    missing = set(expected) - set(value)
    if extra or missing:
        fail(f"{where} has unknown fields {sorted(extra)} or missing fields {sorted(missing)}")


def semver(value, where):
    if not isinstance(value, str) or not SEMVER.fullmatch(value):
        fail(f"{where} must be a stable SemVer without v")
    components = tuple(map(int, value.split(".")))
    if any(component > MAX_SEMVER_COMPONENT for component in components):
        fail(f"{where} has a SemVer component outside the supported range")
    return components


def reject_duplicate_fields(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            fail(f"duplicate JSON field: {key}")
        result[key] = value
    return result


def timestamp(value, where):
    if not isinstance(value, str) or not UTC.fullmatch(value):
        fail(f"{where} must be a UTC timestamp ending in Z")
    try:
        return dt.datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=dt.timezone.utc)
    except ValueError:
        fail(f"{where} is not a valid UTC timestamp")


def validate_policy(policy, release_version):
    exact_keys(policy, {"schemaVersion", "defaults", "overrides"}, "policy")
    if type(policy["schemaVersion"]) is not int or policy["schemaVersion"] != 1:
        fail("schemaVersion must be 1")
    defaults = policy["defaults"]
    exact_keys(defaults, {"offer", "requiredUpdate"}, "defaults")

    def offer(value, where, partial=False):
        fields = {"priority", "systemNotice"}
        if partial:
            if not isinstance(value, dict) or set(value) - fields:
                fail(f"{where} has unknown fields")
        else:
            exact_keys(value, fields, where)
        if "priority" in value and value["priority"] not in ("optional", "recommended"):
            fail(f"{where}.priority is invalid")
        if "systemNotice" in value and value["systemNotice"] not in ("off", "oncePerRelease", "eachLaunch"):
            fail(f"{where}.systemNotice is invalid")

    required_fields = {"minimumVersion", "enforceAt", "expiresAt", "reason", "systemNotice"}

    def required(value, where, partial=False):
        if value is None:
            return
        if partial:
            if not isinstance(value, dict) or set(value) - required_fields:
                fail(f"{where} has unknown fields")
            return
        exact_keys(value, required_fields, where)
        if semver(value["minimumVersion"], f"{where}.minimumVersion") > semver(release_version, "release tag"):
            fail(f"{where}.minimumVersion exceeds release version")
        if timestamp(value["enforceAt"], f"{where}.enforceAt") >= timestamp(value["expiresAt"], f"{where}.expiresAt"):
            fail(f"{where}.enforceAt must precede expiresAt")
        if value["reason"] not in ("security", "compatibility", "stability", "other"):
            fail(f"{where}.reason is invalid")
        if value["systemNotice"] not in ("off", "oncePerRelease", "eachLaunch"):
            fail(f"{where}.systemNotice is invalid")

    offer(defaults["offer"], "defaults.offer")
    required(defaults["requiredUpdate"], "defaults.requiredUpdate")
    overrides = policy["overrides"]
    if not isinstance(overrides, dict) or set(overrides) - set(PLATFORMS):
        fail("overrides must use known platform keys")
    for key, value in overrides.items():
        if not isinstance(value, dict) or set(value) - {"offer", "requiredUpdate"}:
            fail(f"overrides.{key} has unknown fields")
        if "offer" in value:
            offer(value["offer"], f"overrides.{key}.offer", partial=True)
        effective_offer = dict(defaults["offer"])
        effective_offer.update(value.get("offer", {}))
        offer(effective_offer, f"effective policy for {key}.offer")
        req = value.get("requiredUpdate", defaults["requiredUpdate"])
        if "requiredUpdate" in value:
            required(req, f"overrides.{key}.requiredUpdate", partial=True)
        if req is not None:
            effective = dict(defaults["requiredUpdate"] or {})
            effective.update(value.get("requiredUpdate") or {})
            required(effective, f"effective policy for {key}")
    return policy


def minimum_macos_version(archive):
    with zipfile.ZipFile(archive) as zf:
        matches = [name for name in zf.namelist() if name.endswith(".app/Contents/Info.plist")]
        if len(matches) != 1:
            fail(f"{archive}: expected exactly one app Info.plist")
        with tempfile.TemporaryDirectory() as td:
            plist = Path(td) / "Info.plist"
            plist.write_bytes(zf.read(matches[0]))
            info = plistlib.loads(plist.read_bytes())
            value = info.get("LSMinimumSystemVersion")
            if value is None:
                fail(f"{archive}: LSMinimumSystemVersion is missing")
    if not re.fullmatch(r"\d+(?:\.\d+){0,2}", value):
        fail(f"{archive}: invalid LSMinimumSystemVersion")
    return value


def package_records(directory):
    records = {}
    for platform, name in PLATFORMS.items():
        path = directory / name
        if not path.is_file() or path.stat().st_size == 0:
            fail(f"missing or empty package: {name}")
        digest = hashlib.sha256()
        with path.open("rb") as package:
            for chunk in iter(lambda: package.read(1024 * 1024), b""):
                digest.update(chunk)
        record = {"assetName": name, "sizeBytes": path.stat().st_size,
                  "sha256": digest.hexdigest()}
        if platform.startswith("macos-"):
            record["minimumOsVersion"] = minimum_macos_version(path)
        records[platform] = record
    return records


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--policy", type=Path, default=Path("packaging/update-policy.json"))
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--output", type=Path, default=Path("update-policy.json"))
    args = parser.parse_args()
    if not re.fullmatch(r"v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", args.tag):
        fail("tag must be a stable vMAJOR.MINOR.PATCH tag")
    version = args.tag[1:]
    semver(version, "release tag")
    policy = json.loads(args.policy.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_fields)
    validate_policy(policy, version)
    payload = {"product": "workspace-desktop", "channel": "stable", "releaseVersion": version,
               "schemaVersion": policy["schemaVersion"], "defaults": policy["defaults"],
               "overrides": policy["overrides"], "packages": package_records(args.packages)}
    args.output.write_text(json.dumps(payload, separators=(",", ":"), ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Created stable policy: {args.output}")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, json.JSONDecodeError, zipfile.BadZipFile) as exc:
        print(f"update-policy: {exc}", file=sys.stderr)
        sys.exit(1)
