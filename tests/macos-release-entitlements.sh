#!/bin/bash
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo_dir=$(cd "$(dirname "$0")/.." && pwd)

cat > "$tmp/codesign" <<'STUB'
#!/bin/bash
if [[ " $* " != *' --xml '* ]]; then
  printf '%s\n' 'Entitlements: [Dict]'
  exit 0
fi
printf '<plist version="1.0"><dict><key>com.apple.security.device.audio-input</key><%s/></dict></plist>\n' "$AUDIO_ENTITLEMENT"
STUB
chmod +x "$tmp/codesign"
export PATH="$tmp:$PATH"

verify() {
  python3 "$repo_dir/scripts/verify-workspace-desktop-macos-entitlements.py" 'Workspace Desktop.app'
}

AUDIO_ENTITLEMENT=true verify
if AUDIO_ENTITLEMENT=false verify > "$tmp/diagnostics" 2>&1; then
  echo 'Verification accepted a disabled audio entitlement' >&2
  exit 1
fi
grep -q 'does not have the audio input entitlement' "$tmp/diagnostics"
