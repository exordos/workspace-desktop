# Проверка звонков на macOS

Нужны свободное место для сборки, Xcode Command Line Tools и действующий сертификат подписи. Используй отдельный checkout с изменениями звонков. Rust SDK загружает WebRTC при первой сборке. При медленной загрузке можно скачать официальный архив для версии из `webrtc-sys-build` и передать путь к распакованному каталогу через `LK_CUSTOM_WEBRTC`.

Из корня checkout собери приложение с включёнными звонками.

```sh
cargo build --locked -p workspace-desktop --bin workspace-desktop
```

Собери отдельный пакет и подпиши его постоянным dev-сертификатом. Укажи действующую identity из Keychain в `WORKSPACE_DEV_SIGN_IDENTITY`. Если используешь нестандартную связку, добавь `--keychain` к команде codesign.

```sh
: "${WORKSPACE_DEV_SIGN_IDENTITY:?Укажи сертификат подписи}"
staging=$(mktemp -d "${TMPDIR:-/tmp}/workspace-calls-app.XXXXXX")
cp target/debug/workspace-desktop "$staging/workspace-desktop"
scripts/bundle-workspace-desktop-macos.sh "$staging/workspace-desktop"
app="$staging/Workspace Desktop.app"
/usr/libexec/PlistBuddy -c 'Set :CFBundleIdentifier com.exordos.workspace-desktop.dev' "$app/Contents/Info.plist"
codesign --force --sign "$WORKSPACE_DEV_SIGN_IDENTITY" --identifier com.exordos.workspace-desktop.dev --entitlements crates/workspace-desktop/macos/Release.entitlements "$app"
codesign --verify --strict "$app"
open -n "$app"
```

Выбери тестовый Workspace и аккаунт. Разреши доступ к микрофону и камере при запросе macOS. В обычной теме нажми кнопку звонка и открой карточку встречи на втором устройстве. В защищённой теме нажми кнопку звонка и выбери активную встречу, если их несколько. Старые ссылки открываются в системном браузере.

Проверь звук и видео в обе стороны. Выключи микрофон и камеру и убедись, что системные индикаторы записи и камеры погасли. Включи устройства снова, затем выйди из звонка и проверь, что индикаторы погасли. Повтори проверку при смене аккаунта.

После выхода из приложения удали созданный временный каталог, когда он больше не нужен. Обычный `cargo dev` сохраняет прежний режим запуска.
