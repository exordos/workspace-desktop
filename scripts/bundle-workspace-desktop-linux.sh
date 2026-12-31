#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 || $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    echo 'Usage on Linux x86_64: bash scripts/bundle-workspace-desktop-linux.sh EXECUTABLE OUTPUT.tar.gz' >&2
    exit 1
fi

executable=$1
output=$2
if [[ ! -x "$executable" || "$output" != *.tar.gz ]]; then
    echo 'Expected a built executable and a .tar.gz output path.' >&2
    exit 1
fi

staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT
package=workspace-desktop-linux-x64
project_dir=$(cd -- "$(dirname -- "$0")/.." && pwd)
app_id=com.exordos.workspace-desktop
branding="$project_dir/crates/workspace-desktop/assets/branding"
package_dir="$staging/$package"
emoji_licenses=( "$project_dir/crates/workspace-desktop/assets/emoji/"*.txt )
mkdir -p "$package_dir/licenses/xattr" "$package_dir/licenses/emoji"
install -m 755 -- "$executable" "$package_dir/workspace-desktop"
install -m 755 -- "$project_dir/packaging/linux/install-desktop-entry.sh" "$package_dir/"
install -m 644 -- "$project_dir/packaging/linux/$app_id.desktop" "$package_dir/"
install -D -m 644 -- "$branding/app-icon.svg" "$package_dir/icons/hicolor/scalable/apps/$app_id.svg"
for size in 16 32 48 64 128 256 512; do
    install -D -m 644 -- "$branding/app-icon-$size.png" "$package_dir/icons/hicolor/${size}x$size/apps/$app_id.png"
done
install -m 644 "$project_dir/third_party/xattr-0.2.3/"LICENSE-* "$package_dir/licenses/xattr/"
install -m 644 "${emoji_licenses[@]}" "$package_dir/licenses/emoji/"
python3 "$project_dir/scripts/prepare-dictation-runtime.py" "$package_dir"
mv "$package_dir"/ONNXRuntime-* "$package_dir/licenses/"
cat > "$package_dir/README.txt" <<'EOF'
Workspace Desktop for Linux x86_64

Extract the archive and run ./workspace-desktop from a Wayland or X11 session.
To add the launcher and icon to your applications menu, run
./install-desktop-entry.sh from the extracted archive. Run the script again if
you move the extracted directory.

The build targets Ubuntu 24.04 and uses Vulkan and Secret Service. For a minimal
Ubuntu desktop, install the runtime dependencies if they are missing:

  sudo apt install libasound2t64 libdbus-1-3 libfontconfig1 libfreetype6 libglib2.0-0t64 libvulkan1 \
    mesa-vulkan-drivers libwayland-client0 libwayland-cursor0 libx11-6 \
    libx11-xcb1 libxcb1 libxkbcommon0 libxkbcommon-x11-0 gnome-keyring

Signing in and restoring accounts requires a running, unlocked Secret Service
in the desktop session, such as GNOME Keyring or KDE Wallet.

This is a preview build. Native notifications, tray, HEIF preview and video
playback are still pending on Linux.
EOF

tar -czf "$output" -C "$staging" "$package"
verify_dir="$staging/verify package"
mkdir "$verify_dir"
tar -xzf "$output" -C "$verify_dir"
for license in "${emoji_licenses[@]}"; do
    cmp -- "$license" "$verify_dir/$package/licenses/emoji/${license##*/}"
done
binary="$verify_dir/$package/workspace-desktop"
header=$(LC_ALL=C readelf -h "$binary")
if [[ "$header" != *'Advanced Micro Devices X86-64'* ]]; then
    echo 'Expected an x86-64 ELF binary.' >&2
    exit 1
fi
"$binary" --check-dictation-runtime
help=$("$binary" --help)
[[ "$help" == 'Usage: workspace-desktop '* ]]

verify_data="$staging/xdg data"
XDG_DATA_HOME="$verify_data" "$verify_dir/$package/install-desktop-entry.sh"
entry="$verify_data/applications/$app_id.desktop"
grep -Fxq -- 'Exec=/usr/bin/env ./workspace-desktop' "$entry"
grep -Eq '^Path=/.*/verify\\spackage/workspace-desktop-linux-x64$' "$entry"
grep -Fxq -- "Icon=$app_id" "$entry"
grep -Fxq -- "StartupWMClass=$app_id" "$entry"
diff -r -- "$package_dir/icons" "$verify_data/icons"
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$entry"
fi
