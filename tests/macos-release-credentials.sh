#!/bin/bash
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
cd "$tmp"
mkdir macos-builds
touch macos-builds/workspace-desktop-macos-{x86_64,arm64}.zip

sign_release() {
  bash "$repo_dir/scripts/sign-workspace-desktop-macos.sh" macos-builds release-macos v0.1.5
}

# Releases used to succeed and publish the ad hoc ZIPs when every secret was absent.
unset MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD
unset APPLE_API_PRIVATE_KEY_P8_BASE64 APPLE_API_KEY_ID APPLE_API_ISSUER_ID
if sign_release > diagnostics 2>&1; then
  echo 'Release signing accepted absent credentials' >&2
  exit 1
fi
grep -q 'Missing macOS release secret: MACOS_CERTIFICATE_P12_BASE64' diagnostics
grep -q 'Missing macOS release secret: APPLE_API_ISSUER_ID' diagnostics
test ! -e release-macos

if MACOS_CERTIFICATE_P12_BASE64=fixture sign_release > diagnostics 2>&1; then
  echo 'Release signing accepted incomplete credentials' >&2
  exit 1
fi
grep -q 'Missing macOS release secret: MACOS_CERTIFICATE_PASSWORD' diagnostics
test ! -e release-macos
