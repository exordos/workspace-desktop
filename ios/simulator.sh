#!/bin/bash
# Запускает приложение или тесты на доступном iPhone без открытия редактора Xcode.
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-run}" in
    run) action=build ;;
    test) action=test ;;
    *) echo "Использование: ios/simulator.sh [run|test]" >&2; exit 2 ;;
esac

device="${SIMULATOR_UDID:-}"
if [[ -z "$device" ]]; then
    device=$(xcrun simctl list devices available --json | python3 -c '
import json, sys
phones = []
for runtime, devices in json.load(sys.stdin)["devices"].items():
    if ".iOS-" not in runtime:
        continue
    version = tuple(map(int, runtime.split(".iOS-")[1].split("-")))
    for device in devices:
        if version >= (17,) and device["name"].startswith("iPhone"):
            phones.append((device["state"] == "Booted", version, device["udid"]))
if not phones:
    sys.exit("В Xcode нужен симулятор iPhone с iOS 17 или новее")
print(max(phones, key=lambda phone: phone[:2])[2])
')
fi

build="$PWD/target/xcode"
xcodebuild "$action" -quiet -project ios/Workspace/Workspace.xcodeproj \
    -scheme Workspace -configuration Debug -derivedDataPath "$build" \
    -destination "platform=iOS Simulator,id=$device"
if [[ "$action" == build ]]; then
    app="$build/Build/Products/Debug-iphonesimulator/Workspace.app"
    xcrun simctl bootstatus "$device" -b
    open -a Simulator --args -CurrentDeviceUDID "$device"
    xcrun simctl install "$device" "$app"
    xcrun simctl launch --terminate-running-process "$device" \
        "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Info.plist")"
fi
