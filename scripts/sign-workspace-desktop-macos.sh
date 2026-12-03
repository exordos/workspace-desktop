#!/bin/bash
set -euo pipefail

secret_names=(MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD
  APPLE_API_PRIVATE_KEY_P8_BASE64 APPLE_API_KEY_ID APPLE_API_ISSUER_ID)
missing_secrets=()
for name in "${secret_names[@]}"; do
  if [[ -z "${!name:-}" ]]; then
    missing_secrets+=("$name")
  fi
done
if (( ${#missing_secrets[@]} > 0 )); then
  printf '::error::Missing macOS release secret: %s\n' "${missing_secrets[@]}"
  exit 1
fi

builds=$1
output=$2
release_version=${3#v}
release_version=${release_version%%-*}
[[ "$release_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
entitlements="$(dirname "$0")/../crates/workspace-desktop/macos/Release.entitlements"

umask 077
signing_dir=$(mktemp -d "$RUNNER_TEMP/workspace-signing.XXXXXX")
keychain="$signing_dir/signing.keychain-db"
mount_dir=
cleanup() {
  if [[ -n "$mount_dir" ]]; then
    hdiutil detach "$mount_dir" -force >/dev/null 2>&1 || true
  fi
  security delete-keychain "$keychain" 2>/dev/null || true
  rm -rf "$signing_dir"
}
trap cleanup EXIT
keychain_password=$(openssl rand -hex 32)
printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 -D > "$signing_dir/certificate.p12"
printf '%s' "$APPLE_API_PRIVATE_KEY_P8_BASE64" | base64 -D > "$signing_dir/AuthKey.p8"
security create-keychain -p "$keychain_password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"
security import "$signing_dir/certificate.p12" -f pkcs12 -k "$keychain" \
  -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -k "$keychain_password" "$keychain"
security list-keychains -d user -s "$keychain"
identity=$(security find-identity -v -p codesigning "$keychain" |
  awk '/"Developer ID Application: / { print $2 }')
if [[ ! "$identity" =~ ^[[:xdigit:]]{40}$ ]]; then
  echo '::error::The P12 must contain exactly one valid Developer ID Application identity'
  exit 1
fi

notarize() {
  xcrun notarytool submit "$1" --wait --output-format json \
    --key "$signing_dir/AuthKey.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" \
    | tee "$signing_dir/notary.json"
  jq -e '.status == "Accepted"' "$signing_dir/notary.json" > /dev/null
}

mkdir "$output"
for arch in x86_64 arm64; do
  archive="workspace-desktop-macos-$arch.zip"
  app="$signing_dir/$arch/Workspace Desktop.app"
  ditto -x -k "$builds/$archive" "$signing_dir/$arch"
  info="$app/Contents/Info.plist"
  plutil -replace CFBundleShortVersionString -string "$release_version" "$info"
  plutil -replace CFBundleVersion -string "$release_version" "$info"
  # Библиотека должна получить ту же подпись разработчика, что и клиент с Hardened Runtime.
  codesign --force --keychain "$keychain" --sign "$identity" --options runtime --timestamp \
    "$app/Contents/Frameworks/libonnxruntime.dylib"
  codesign --force --keychain "$keychain" --sign "$identity" --options runtime --timestamp \
    --entitlements "$entitlements" "$app"
  codesign --verify --deep --strict "$app"
  ditto -c -k --keepParent "$app" "$signing_dir/$archive"
  notarize "$signing_dir/$archive"
  xcrun stapler staple "$app"

  ditto -c -k --keepParent "$app" "$output/$archive"
  ditto -x -k "$output/$archive" "$signing_dir/verified/$arch"
  verified_app="$signing_dir/verified/$arch/Workspace Desktop.app"
  executable="$verified_app/Contents/MacOS/workspace-desktop"
  test -x "$executable"
  for icon in app-icon.icns app-icon-dark.icns; do
    cmp "$app/Contents/Resources/$icon" "$verified_app/Contents/Resources/$icon"
  done
  test "$(lipo -archs "$executable")" = "$arch"
  codesign --verify --deep --strict "$verified_app"
  info="$verified_app/Contents/Info.plist"
  test "$(plutil -extract CFBundleShortVersionString raw "$info")" = "$release_version"
  python3 "$(dirname "$0")/verify-workspace-desktop-macos-entitlements.py" "$verified_app"
  signature=$(codesign -dvvv "$verified_app" 2>&1)
  grep -q '^Authority=Developer ID Application:' <<< "$signature"
  grep -Eq '^CodeDirectory .*flags=.*runtime' <<< "$signature"
  grep -q '^Timestamp=' <<< "$signature"
  xcrun stapler validate "$verified_app"
  spctl --assess --type execute --verbose=4 "$verified_app"

  image_source="$signing_dir/image-$arch"
  mkdir "$image_source"
  ditto "$verified_app" "$image_source/Workspace Desktop.app"
  ln -s /Applications "$image_source/Applications"

  image="$output/workspace-desktop-macos-$arch.dmg"
  # Оставляем запас для метаданных файловой системы и копирования подписанного приложения.
  image_source_kib=$(du -Ask "$image_source" | cut -f1)
  image_kib=$((image_source_kib + image_source_kib / 4 + 65536))
  hdiutil create -srcfolder "$image_source" -size "${image_kib}k" \
    -volname 'Workspace Desktop' -format UDZO -o "$image"
  bundle_id=$(plutil -extract CFBundleIdentifier raw "$info")
  codesign --keychain "$keychain" --sign "$identity" --timestamp \
    --identifier "$bundle_id.dmg.$arch" "$image"
  notarize "$image"
  xcrun stapler staple "$image"
  xcrun stapler validate "$image"
  codesign --verify --strict "$image"
  spctl --assess --type open --context context:primary-signature --verbose=4 "$image"

  mount_dir="$signing_dir/mounted-$arch"
  mkdir "$mount_dir"
  hdiutil attach -readonly -nobrowse -mountpoint "$mount_dir" "$image"
  test "$(readlink "$mount_dir/Applications")" = /Applications
  mounted_app="$mount_dir/Workspace Desktop.app"
  codesign --verify --deep --strict "$mounted_app"
  xcrun stapler validate "$mounted_app"
  cmp "$executable" "$mounted_app/Contents/MacOS/workspace-desktop"
  hdiutil detach "$mount_dir"
  mount_dir=
done
