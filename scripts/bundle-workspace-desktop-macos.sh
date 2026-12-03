#!/bin/sh
set -eu

project_dir=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
executable=${1:-"$project_dir/target/debug/workspace-desktop"}

if [ "$(uname -s)" != Darwin ] || [ ! -x "$executable" ]; then
    printf '%s\n' 'Соберите приложение на macOS командой cargo build -p workspace-desktop --bin workspace-desktop.' >&2
    exit 1
fi

app=$(dirname -- "$executable")'/Workspace Desktop.app'
emoji_licenses="$app/Contents/Resources/licenses/emoji"
mkdir -p "$app/Contents/MacOS" "$emoji_licenses"
cp "$executable" "$app/Contents/MacOS/workspace-desktop"
cp "$project_dir/crates/workspace-desktop/macos/Info.plist" "$app/Contents/Info.plist"
cp "$project_dir/crates/workspace-desktop/assets/emoji/"*.txt "$emoji_licenses/"
codesign --force --sign - "$app" >&2
printf '%s\n' "$app"
