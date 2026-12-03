#!/usr/bin/env python3
"""Check that the signed macOS application declares audio input for dictation."""
import plistlib
import subprocess
import sys


entitlements = subprocess.check_output(
    ["codesign", "--display", "--entitlements", "-", "--xml", sys.argv[1]],
)
if plistlib.loads(entitlements).get("com.apple.security.device.audio-input") is not True:
    sys.exit("The signed app does not have the audio input entitlement.")
