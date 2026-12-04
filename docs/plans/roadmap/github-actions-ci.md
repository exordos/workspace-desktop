# Сборки Workspace Desktop в GitHub Actions

## Первый этап

[Workflow CI](../../../.github/workflows/ci.yml) запускается при push в `main`, при pull request в `main`, при push тега версии и вручную. Он выполняет `cargo check-architecture` в отдельном задании. Сборки и тесты используют Rust stable и версии зависимостей из `Cargo.lock`.

Проверку форматирования можно включить после отдельного прогона `cargo fmt` по репозиторию. На исходном `main` проверка форматирования завершалась с ошибкой.

| ОС | x86-64 | ARM64 | Что проверяем |
| --- | --- | --- | --- |
| macOS | — | `macos-15` | Release-сборка приложения, проверка архитектуры и подписи пакета, запуск бинарника с `--help`. |
| Linux | `ubuntu-24.04` | — | Переносимые тесты, release-сборка приложения и `tar.gz`. |
| Windows | `windows-2025` | — | Release-сборка, упаковка в MSI, проверка запуска без консоли. |

В успешном прогоне на странице Actions доступны ZIP с `Workspace Desktop.app` для Apple Silicon, установщик `workspace-desktop-windows-x64.msi` и архив `workspace-desktop-linux-x64.tar.gz`. Скрипт упаковки macOS использует ad hoc подпись. Срок хранения — 14 дней. Команда `--help` проверяет запуск процесса. Команда `--check-dictation-runtime` проверяет загрузку ONNX Runtime из каждого пакета клиента. Проверка окна, входа и системных уведомлений описана в [критериях выпуска](gpui-ui-parity-release.md).

В [Workspace UI](https://github.com/exordos/workspace_ui/blob/d2935e8a42cfc3d6c29527eb4da1f6274d604c89/.github/workflows/ci.yml) проверки отделены от сборок, а артефакты хранятся 14 дней. Конфигурация Electron задаёт обе архитектуры на трёх ОС. В опубликованном релизе `0.9.13` пакет Linux есть для x86-64. [Цели Electron](https://github.com/exordos/workspace_ui/blob/d2935e8a42cfc3d6c29527eb4da1f6274d604c89/packages/electron/electron-builder.yml) · [Релиз](https://github.com/exordos/workspace_ui/releases/tag/0.9.13)

В Workspace Native сборки macOS и Windows идут на отдельных нативных раннерах для каждой архитектуры. Сборка Linux использует Ubuntu 24.04 x86-64. [macOS и Windows](https://github.com/exordos/workspace_native/blob/4c21dafbe7424ab313c9dfb61d8c128b118feb14/.github/workflows/desktop-platform-packages.yml) · [Linux](https://github.com/exordos/workspace_native/blob/4c21dafbe7424ab313c9dfb61d8c128b118feb14/.github/workflows/linux-release.yml)

## Приложение для Linux и Windows

Windows и Linux используют общий оконный клиент GPUI. CI запускает переносимые тесты на Ubuntu x64 с `--no-default-features`. Утилита `workspace-auth` пока использует Keychain macOS.

### Локальный запуск на Windows x64

Для приёмки на Windows 11 x64 запустите `workspace-desktop-windows-x64.msi`. Установщик для текущего пользователя создаёт ярлык **Workspace Desktop** в меню «Пуск». Откройте клиент с ярлыка и убедитесь, что появляется окно без консоли. Затем закройте клиент, установите более свежий MSI и снова откройте приложение. Зарегистрированная версия должна обновиться, а сохранённый профиль должен открыться снова. Удаление выполняется через «Установленные приложения». Windows-пакет пока публикуется без подписи Authenticode.

Для разработки команда из корня репозитория собирает клиент с консолью для журналов и запускает его с изолированным профилем.

```powershell
$env:WORKSPACE_AUTH_STATE_DIR = Join-Path ([System.IO.Path]::GetTempPath()) ('workspace-desktop-' + [guid]::NewGuid().ToString())
cargo run --locked -p workspace-desktop --bin workspace-desktop
```

Для сборки нужны Rust stable для `x86_64-pc-windows-msvc`, Visual Studio Build Tools с компонентами C++ и Windows SDK. Запускаем команду из Developer PowerShell для x64. Для `cargo build --release` GPUI 0.2.2 дополнительно вызывает `fxc.exe` из SDK. Если GPUI не находит его автоматически, передаём полный путь через `GPUI_FXC_PATH`. [Настройка Rust в Windows](https://learn.microsoft.com/en-us/windows/dev-environment/rust/setup) · [Скрипт сборки GPUI 0.2.2](https://docs.rs/crate/gpui/0.2.2/source/build.rs)

MSI хранит файлы программы в `%LOCALAPPDATA%/Programs/Workspace Desktop`. Профиль Windows находится в `%LOCALAPPDATA%/Workspace Desktop/auth` и сохраняется при переходе с ZIP, обновлении через MSI и удалении приложения. Токены и ключи чатов сохраняются в файлах профиля, зашифрованных DPAPI для текущего пользователя. Приёмка после первого открытия окна включает вход с сохранением сессии и повторный запуск. [Границы модулей](../workspace-desktop-architecture.md#модули-и-ответственность) · [Авторизация](../modules/auth.md)

### Локальный запуск на Linux x64

Архив для первого предварительного выпуска собирается на Ubuntu 24.04 x64 с бэкендами X11 и Wayland. Для входа нужен Secret Service в графической сессии. Профиль хранится в `$XDG_DATA_HOME/workspace-desktop/auth`, а при отсутствии абсолютного `XDG_DATA_HOME` — в `$HOME/.local/share/workspace-desktop/auth`. В первый предварительный выпуск входят проверки сборки, распаковки и запуска процесса в CI. Проверки окна, входа, повторного запуска и отправки сообщения выполняются в графической сессии. [Критерии выпуска](gpui-ui-parity-release.md#кандидат-к-выпуску) · [Возможности GPUI 0.2.2](https://docs.rs/crate/gpui/0.2.2/features)

### Артефакты CI и релиз

Первые архивы приложения собираются нативно для x64. Сборка использует `cargo build --locked --release -p workspace-desktop --bin workspace-desktop`. [Скрипт упаковки Linux](../../../scripts/bundle-workspace-desktop-linux.sh) принимает готовый бинарник и выполняет те же проверки локально и в Actions.

- Перед загрузкой пакета в Actions проверяем архитектуру и запускаем распакованный бинарник с `--help`. На Windows [скрипт упаковки](../../../scripts/bundle-workspace-desktop-windows.ps1) использует WiX 3.14 и извлекает файлы через Windows Installer. Затем он проверяет контрольную сумму бинарника, графическую подсистему и вывод `--help`.
- Для предварительных сборок Windows и Linux ещё нужны нативные уведомления, трей, вставка файлов из буфера, предпросмотр HEIF и воспроизведение видео. Сборки для ARM64 остаются отдельным этапом.

## Публикация в GitHub Releases

Для релизов используется окружение `macos-release` с доступом для тегов версий `v*`. Чтобы включить подпись Apple, добавьте все пять секретов под теми же именами, что в [окружении Workspace UI](https://github.com/exordos/workspace_ui/blob/d2935e8a42cfc3d6c29527eb4da1f6274d604c89/docs/MACOS_SIGNING.md#step-5-cicd-signing-github-actions).

| Секрет | Значение |
| --- | --- |
| `MACOS_CERTIFICATE_P12_BASE64` | Экспорт сертификата `Developer ID Application` с приватным ключом в `.p12`, закодированный в Base64. |
| `MACOS_CERTIFICATE_PASSWORD` | Пароль экспорта `.p12`. |
| `APPLE_API_PRIVATE_KEY_P8_BASE64` | Ключ команды App Store Connect в `.p8`, закодированный в Base64. |
| `APPLE_API_KEY_ID` | ID ключа App Store Connect. |
| `APPLE_API_ISSUER_ID` | Issuer ID команды App Store Connect. |

После успешного прогона на `main` поставьте тег новой версии на проверенный коммит. Подготовьте описание выпуска в Markdown и укажите файл при создании аннотированного тега.

```sh
git tag -a v0.1.0 -F release-notes.md <проверенный-SHA>
git push origin refs/tags/v0.1.0
```

Для предварительного выпуска используйте суффикс, например `v0.1.0-rc.1`. Для легковесного тега GitHub сгенерирует заметки по истории изменений.

Стабильный MSI может обновить предварительную сборку с тем же номером. После установки стабильной версии MSI предварительной сборки с тем же номером отклоняется.

По новому тегу CI собирает пакеты macOS для Apple Silicon, Linux x64 и Windows x64. Для публикации macOS нужны все пять секретов окружения `macos-release`: `MACOS_CERTIFICATE_P12_BASE64`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_API_PRIVATE_KEY_P8_BASE64`, `APPLE_API_KEY_ID` и `APPLE_API_ISSUER_ID`. Их формат совпадает с Workspace UI. GitHub предоставляет их только заданию релизного тега.

CI подписывает `.app` сертификатом Developer ID Application с Hardened Runtime и защищённой меткой времени, отправляет ZIP на нотариализацию Apple и прикрепляет полученный билет к `.app`. Из финального ZIP CI проверяет архитектуру, подпись, билет и допуск Gatekeeper. Отсутствие любого секрета или ошибка любой из проверок останавливает публикацию. [Нотариализация ZIP](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)

GitHub публикует подписанные DMG и ZIP для Apple Silicon. Для установки откройте DMG и перетащите Workspace Desktop в Applications. CI отдельно нотариализирует образ и проверяет его подпись, билет Apple и содержимое после монтирования. В выпуск также входят архив для Linux и MSI для Windows. [Последний стабильный выпуск](https://github.com/exordos/workspace-desktop/releases/latest)

### Получение обновлений в клиенте

При сборке по тегу CI передаёт этот тег клиенту. Страница «О приложении» показывает версию выпуска и запускает проверку вручную. Клиент также проверяет последний стабильный выпуск при запуске и каждые шесть часов. Когда опубликована более новая версия с пакетом для текущей системы, Workspace Desktop показывает уведомление и кнопку «Скачать». Кнопка открывает пакет из GitHub Releases в браузере. Пользователь сам запускает установку.

Для перехода с выпуска, в котором проверки ещё нет, нужно один раз скачать свежий пакет со страницы последнего стабильного выпуска. На Windows после установки открывайте клиент через меню «Пуск». Обычный профиль используется и переносимой, и установленной сборкой.
