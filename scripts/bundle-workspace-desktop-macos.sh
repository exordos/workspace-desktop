#!/bin/sh
set -eu

project_dir=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
executable=${1:-"$project_dir/target/debug/workspace-desktop"}

if [ "$(uname -s)" != Darwin ] || [ ! -x "$executable" ]; then
    printf '%s\n' 'Соберите приложение на macOS командой cargo build -p workspace-desktop --bin workspace-desktop.' >&2
    exit 1
fi

desktop_dir="$project_dir/crates/workspace-desktop"
plist="$desktop_dir/macos/Info.plist"
icon_file=app-icon.icns
icon="$desktop_dir/assets/branding/$icon_file"
dark_icon="$desktop_dir/assets/branding/app-icon-dark.icns"
if [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIconFile' "$plist")" != "$icon_file" ]; then
    printf '%s\n' 'Info.plist должен ссылаться на app-icon.icns.' >&2
    exit 1
fi
for image in "$icon" "$dark_icon"; do
    sips -g pixelWidth -g pixelHeight "$image" >/dev/null
done

app=$(dirname -- "$executable")'/Workspace Desktop.app'
resources="$app/Contents/Resources"
emoji_licenses="$resources/licenses/emoji"
runtime="$app/Contents/Frameworks"
mkdir -p "$app/Contents/MacOS" "$emoji_licenses"
cp "$executable" "$app/Contents/MacOS/workspace-desktop"
cp "$plist" "$app/Contents/Info.plist"
cp "$desktop_dir/assets/emoji/"*.txt "$emoji_licenses/"
cp "$icon" "$dark_icon" "$resources/"
arch=$(lipo -archs "$executable")
python3 "$project_dir/scripts/prepare-dictation-runtime.py" "$runtime" --macos-arch "$arch"
mv "$runtime"/ONNXRuntime-* "$resources/licenses/"
codesign --force --sign - "$runtime/libonnxruntime.dylib" >&2
codesign --force --sign - "$app" >&2
"$app/Contents/MacOS/workspace-desktop" --check-dictation-runtime
printf '%s\n' "$app"
