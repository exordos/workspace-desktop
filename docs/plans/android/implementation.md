# Реализация фундамента Android

[План клиента](README.md) · [Дорожная карта](roadmap.md) · [Направления функций](features.md)

## План работ

### AND-001

Собрать минимальный экран организации в `android/Workspace` и провести один вызов существующей операции Rust через Kotlin. Экран содержит поле адреса, явное действие продолжения и состояния результата. Внешний вид сверяем с узлом организации, включая клавиатуру, доступность полей и подсказок. [Контракт дизайна](design.md#первый-экран-организации) · [Мобильный макет](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12094-9340)

1. Подключить тонкий Rust-адаптер Android к `workspace-core` и описать его в Cargo workspace. Экспортировать `normalize_server`, который возвращает нормализованный origin либо типизированную ошибку `InvalidServer`. Kotlin вызывает `normalizeServer` из пакета `uniffi.workspace_android`. Нормализация выполняется `WorkspaceIamHttp`, вызов локальный. Проверяем маппинг результата адаптера тестом. [Core](../../../crates/workspace-core/src/iam_http.rs) · [Адаптер Android](../../../crates/workspace-android/src/lib.rs) · [Мобильный контракт iOS](../../../crates/workspace-ios/src/lib.rs)
2. Собрать Rust `cdylib` через `cargo-ndk` 4.1.2 и NDK `30.0.16248370` для `x86_64` и `arm64-v8a`. Первая ABI нужна эмулятору, вторая позволяет установить ту же сборку на совместимое физическое устройство. Для пробы использовать API 30 и в NDK, и в `minSdk`. Версии Gradle Wrapper, Android Gradle Plugin, Kotlin и Compose закрепить в проекте.
3. Генерировать Kotlin из собранной `.so` той же версией UniFFI 0.31.2, что создала Rust-метаданные. Gradle сборка должна подхватывать сгенерированные исходники и `jniLibs/<abi>/lib<имя>.so`. Зависимости Kotlin-рантайма брать из требований сгенерированных биндингов. Генератор и сборка должны работать из чистого checkout без ручного копирования результатов. [Пример запуска bindgen](../../../crates/workspace-ios/src/bindgen.rs) · [Закреплённая версия iOS](../../../crates/workspace-ios/Cargo.toml)
4. Собрать `assembleDebug`, проверить состав APK, установить на выбранный эмулятор через `adb -s <serial> install -r <apk>` и открыть приложение. `demo.example` даёт `https://demo.example`. `http://demo.example` показывает локализованную ошибку `InvalidServer`. Повторить запуск с закрытым приложением. Успех требует вызова реальной `.so` без `UnsatisfiedLinkError`, а для этого среза сеть и тестовый аккаунт не требуются.

Gradle Wrapper закрепляет Gradle 9.2.1 и SHA-256 дистрибутива. Модуль использует AGP 9.0.1, Kotlin и Compose Compiler 2.3.10, Compose BOM 2025.07.00 и target SDK 36. Для сборки установи SDK-пакеты `platforms;android-36.1`, `build-tools;36.0.0`, `ndk;30.0.16248370` и `platform-tools`. Gradle собирает Rust для каждой ABI и генерирует Kotlin из метаданных `libworkspace_android.so`. [Конфигурация сборки](../../../android/Workspace/app/build.gradle.kts)

Подготовь `cargo-ndk` и Rust targets командами `cargo install cargo-ndk --version 4.1.2 --locked` и `rustup target add x86_64-linux-android aarch64-linux-android`. Настрой оболочку перед запуском. Пути ниже соответствуют проверенной машине с JDK Temurin 21.0.7. Укажи пути к своим SDK, JDK и каталогу сборки Cargo.

```powershell
$env:ANDROID_HOME = 'C:/Android/Sdk'
$env:JAVA_HOME = "$env:USERPROFILE/.gradle/jdks/eclipse_adoptium-21-amd64-windows.2"
$env:CARGO_TARGET_DIR = 'D:/workspace-android-foundation-target'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
rustup target list --installed
cargo ndk --version
& "$env:ANDROID_HOME/platform-tools/adb.exe" devices -l
```

Если линковщик NDK не открывает стандартные библиотеки Rust по пути с кириллицей, создай junction с ASCII-путём и передай его в `--sysroot` только для Android targets.

```powershell
$rustupJunction = 'D:/workspace-android-foundation-rustup'
if (-not (Test-Path -LiteralPath $rustupJunction)) {
    New-Item -ItemType Junction -Path $rustupJunction -Target "$env:USERPROFILE/.rustup"
}
$androidSysroot = "$rustupJunction/toolchains/stable-x86_64-pc-windows-msvc"
$env:CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS = "--sysroot $androidSysroot"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = "--sysroot $androidSysroot"
```

Для запуска зарегистрированного AVD из `C:/Android/AVD` используй `$env:ANDROID_AVD_HOME = 'C:/Android/AVD'` и `& "$env:ANDROID_HOME/emulator/emulator.exe" -avd Workspace_Android_17`. Если эмулятор уже работает, проверь его serial через `adb devices -l`. Из корня checkout запусти сборку и инструментальные тесты.

```powershell
Set-Location android/Workspace
.\gradlew.bat :app:assembleDebug
.\gradlew.bat :app:connectedDebugAndroidTest
```

Проверь отдельный APK в `app/build/outputs/apk/debug/app-debug.apk` командой `adb -s <serial> install -r <apk>`. Для отдельной диагностики Rust из корня checkout укажи SDK/NDK и выполни `cargo ndk -t x86_64 -t arm64-v8a --platform 30 -o <jniLibs> build --locked -p workspace-android --lib`.

### AND-002

Подключить проверку публичных настроек организации после явного действия. Переиспользовать `MessengerSource::organization_settings`, типизированные категории ошибок и нормализованный HTTPS-origin. Выполнять вызов вне главного потока и прекращать показ устаревшего результата после повторной отправки или ухода с экрана. Проверить на управляемых ответах успех, неизвестную организацию, недоступность, плохой ответ и отмену. На стенде сверить подтверждённое имя. Для Android проверить доверенную TLS-цепочку и отклонение недоверенного сертификата или чужого имени хоста. В Core TLS на iOS использует отдельную платформенную ветку, поэтому проверка первой `.so` не подтверждает сетевое поведение Android. [Публичные настройки Core](../../../crates/workspace-core/src/messenger/mod.rs) · [Референс мобильного вызова](../../../crates/workspace-ios/src/organization.rs) · [Выбор маршрута и TLS](../../../crates/workspace-core/src/workspace_direct.rs)

### AND-003

Открыть Android-профиль с общим Auth и Bootstrap, реализацией `SecretStore` через системное хранилище Android и системными путями приватных данных. Подключить вход с выбором проекта, OTP, отмену, список снимков с восстановлением и повтором, выход для текущего поколения. Затем дать оболочке добавить и выбрать организацию, дождаться подтверждённого входа, восстановить выбор при перезапуске и передать его текущему разделу. Вызовы чтения и записи для выбранного владельца используют его `OwnerContext` и `SessionGeneration`, экран отслеживает собственный жизненный цикл и ключ показа. В iOS состав рабочего профиля находится в реализации под `cfg(target_os = "ios")`. Для Android требуется собственное системное подключение. [Контракт Auth](../modules/auth.md) · [Снимки и выбор Core](../../../crates/workspace-core/src/auth/mod.rs) · [Референс профиля iOS](../../../crates/workspace-ios/src/mobile_auth.rs) · [Критерии AND-AUTH и AND-PROFILE](features.md#and-auth)

## Проверки изменений

- Из корня checkout запускать `cargo check-architecture` при затронутых манифестах и границах Rust-модулей. Для Rust-правок проверить формат и затронутые тесты Core/FFI. При изменении общей операции проверить вызовы Desktop и iOS по затронутым контрактам.
- В Android запускать сборку Debug из Gradle Wrapper и модульные или инструментальные проверки нужного среза. Проверять эмулятор с соответствующей ABI и отдельно состояние, которому нужно физическое устройство. Указывать точный serial, API, ABI и путь к артефакту в журнале, когда выполняется проверка.
- Для тестового стенда брать данные из `.env.test.local` основного checkout. Использовать закрытый ввод и не публиковать секреты. Фиксировать категории ошибок, состояние Core и безопасный идентификатор операции. [Диагностические журналы](../workspace-desktop-architecture.md#диагностические-журналы)

## Журнал проверок

| Ревизия и среда | Что подтверждено |
| --- | --- |
| `feat/android-foundation`, `05de451`, Windows | Найдены Android SDK в `C:/Android/Sdk`, Studio JBR в `C:/Android/Studio/jbr` и NDK `30.0.16248370`. `java -version` сообщает `25.0.4.1`. `cargo ndk --version` сообщает `4.1.2`. Установлены Rust targets `x86_64-linux-android` и `aarch64-linux-android`. |
| Тот же checkout, Android Emulator | `adb devices -l` видел `emulator-5560` с устройством `sdk_gphone64_x86_64`. В `C:/Android/AVD` найден `Workspace_Android_17`, его `.ini` указывает `android-37.0`. В SDK найден системный образ `android-37.0/google_apis/x86_64`. |
| AND-001, рабочие изменения поверх `05de451`, Windows | `cargo test -p workspace-android --offline` прошёл, два теста проверили адрес без схемы и ошибку для HTTP. `cargo fmt -p workspace-android -- --check` и `cargo check-architecture` прошли. `cargo fmt --all -- --check` выявил исходные расхождения формата в файлах Core, Desktop и iOS. |
| AND-001, Clippy | `cargo clippy --locked -p workspace-android --features bindgen --all-targets --no-deps --offline -- -D warnings` прошёл. Вариант с зависимостями остановился на 12 существующих предупреждениях `workspace-core`, в том числе в Auth, Mail и Messenger. |
| AND-001, Gradle и Rust NDK, Windows | Gradle Wrapper 9.2.1 с Temurin 21.0.7 выполнил `:app:assembleDebug :app:assembleDebugAndroidTest`. Установлены `platforms;android-36.1` и `build-tools;36.0.0`. Связка Gradle и Cargo собрала UniFFI 0.31.2 для обеих ABI через NDK 30.0.16248370. В `android/Workspace/app/build/outputs/apk/debug/app-debug.apk` подтверждены `libworkspace_android.so` и `libjnidispatch.so` для `arm64-v8a` и `x86_64`. |
| AND-001, Workspace_Android_17, `emulator-5560`, API 37, x86_64 | После финальной правки макета `:app:connectedDebugAndroidTest --offline` прошёл, 3 теста. Проверены нормализация и типизированная ошибка через упакованную Rust-библиотеку, показ результата и локализованной ошибки в Compose, сброс результата при редактировании. Espresso 3.7.0 использует публичный API ввода на Android 17. |
| AND-001, ручная проверка Debug APK | `adb install -r` и холодный запуск прошли. `demo.example` показал `https://demo.example`, `http://demo.example` показал локализованную ошибку. Скриншоты `organization-initial.png`, `organization-normalized.png`, `organization-invalid.png` и JUnit XML `connected-android-test.xml` сохранены в `D:/workspace-android-foundation-artifacts`. |

Проверено на x86_64-эмуляторе. Для arm64-v8a подтверждены сборка и состав APK. Сетевая проверка организации относится к AND-002.
