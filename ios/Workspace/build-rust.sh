#!/bin/bash
# Xcode вызывает скрипт перед компиляцией Swift. Cargo сам определяет, что изменилось.
set -euo pipefail

cd "$SRCROOT/../.."
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:/usr/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/target"
export CARGO_PROFILE_DEV_DEBUG=0
mkdir -p "$WORKSPACE_BINDINGS"
# Генератор и скрипты зависимостей собираются на Mac. Для iOS Rust выберет SDK по цели.
unset SDKROOT CC CXX LD AR
case "$PLATFORM_NAME" in
    iphonesimulator) target=aarch64-apple-ios-sim ;;
    iphoneos) target=aarch64-apple-ios ;;
    *) echo "error: Неизвестная платформа $PLATFORM_NAME" >&2; exit 1 ;;
esac

profile=dev
directory=debug
if [[ "$CONFIGURATION" == Release ]]; then
    profile=release
    directory=release
fi

cargo build --locked -p workspace-mobile --lib --target "$target" --profile "$profile"
library="$CARGO_TARGET_DIR/$target/$directory/libworkspace_mobile.a"
# Для генератора нужен SDK самого Mac, даже когда Xcode собирает симулятор.
export SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
cargo build --locked -p workspace-mobile --features bindgen --bin workspace-bindgen
"$CARGO_TARGET_DIR/debug/workspace-bindgen" generate --library "$library" \
    --language swift --out-dir "$WORKSPACE_BINDINGS" --no-format
# Обе сборки arm64, но библиотеку устройства нельзя использовать в симуляторе.
ln -sf "$library" "$WORKSPACE_BINDINGS/libworkspace_mobile.a"
