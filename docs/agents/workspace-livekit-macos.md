# Проверка звонков на macOS

Нужны свободное место для сборки, Xcode Command Line Tools и действующий сертификат подписи. Используй отдельный checkout с изменениями звонков. Rust SDK загружает WebRTC при первой сборке. При медленной загрузке можно скачать официальный архив для версии из `webrtc-sys-build` и передать путь к распакованному каталогу через `LK_CUSTOM_WEBRTC`.

Из корня checkout собери приложение с включёнными звонками.

```sh
cargo build --locked -p workspace-desktop --features livekit-calls --bin workspace-desktop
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

Выбери тестовый Workspace и аккаунт. Разреши доступ к микрофону и камере при запросе macOS. Открой обычную тему и нажми кнопку звонка. Камера включается в окне звонка. На втором устройстве открой карточку той же встречи. Проверь звук и видео в обе стороны, выключение устройств и выход. Для защищённых тем сохраняется маршрут Jitsi. Если сервер не публикует карточку встречи, вход со второго клиента через историю недоступен.

После выхода из приложения удали созданный временный каталог, когда он больше не нужен. Обычный `cargo dev` сохраняет прежний режим запуска.
