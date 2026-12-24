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

Gradle передаёт `cargo` проверку изменений Rust для обеих Android ABI и хостового генератора. Для повторного прогона используй тот же `CARGO_TARGET_DIR` данного checkout. После изменения Rust API дождись записи общего модуля и его UniFFI-обвязки, затем повтори задачу `:app:generateDebugWorkspaceBindings` или сборку Debug. Так обе ABI и хостовый генератор получают одну ревизию исходников. [Задача генерации](../../../android/Workspace/app/build.gradle.kts)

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

Подключить проверку публичных настроек после явного действия. `checkOrganization(address)` вызывает общую операцию Core и возвращает `origin` и `name`. Категории результата — неверный адрес, недоступность и неподходящая публичная конфигурация. Compose отменяет ожидание и отзывает переход при редактировании адреса, повторной отправке или уходе с экрана. Управляемые ответы покрывают успех, ошибку и отмену. На стенде сверяем подтверждённое имя. [Публичная операция Core](../../../crates/workspace-core/src/messenger/organization.rs) · [Адаптер Android](../../../crates/workspace-android/src/organization.rs) · [Адаптер iOS](../../../crates/workspace-ios/src/organization.rs)

Перед сетью приложение передаёт контекст Android системному verifier через JNI. Модуль `WorkspaceRoute` использует его для HTTPS, IAM и WSS. Ошибка инициализации останавливает запрос. На Android отдельно проверяем доверенную TLS-цепочку, отклонение недоверенного сертификата и несовпадение имени сервера. [Маршрут и TLS Core](../../../crates/workspace-core/src/workspace_direct.rs) · [Android JNI](../../../crates/workspace-android/src/tls.rs) · [Настройка системного verifier](https://docs.rs/rustls-platform-verifier/0.7.1/rustls_platform_verifier/#android)

### AND-003

Открыть Android-профиль с общим Auth и Bootstrap, реализацией `SecretStore` через системное хранилище Android и системными путями приватных данных. Подключить вход с выбором проекта, OTP, отмену, список снимков с восстановлением и повтором, выход для текущего поколения. Затем дать оболочке добавить и выбрать организацию, дождаться подтверждённого входа, восстановить выбор при перезапуске и передать его текущему разделу. Вызовы чтения и записи для выбранного владельца используют его `OwnerContext` и `SessionGeneration`, экран отслеживает собственный жизненный цикл и ключ показа. В iOS состав рабочего профиля находится в реализации под `cfg(target_os = "ios")`. Для Android требуется собственное системное подключение. [Контракт Auth](../modules/auth.md) · [Снимки и выбор Core](../../../crates/workspace-core/src/auth/mod.rs) · [Референс профиля iOS](../../../crates/workspace-ios/src/mobile_auth.rs) · [Критерии AND-AUTH и AND-PROFILE](features.md#and-auth)

1. `openProfile` открывает один `WorkspaceProfile` для локального профиля. Rust создаёт `JsonAccountStore` и `Auth`. Kotlin передаёт приватный путь внутри `noBackupFilesDir` и потокобезопасный `AndroidSecretStore`. Этот порт читает, атомарно заменяет и удаляет секреты, использует Android Keystore и стандартное шифрование платформенной библиотекой. Отсутствие записи передаётся отдельно от отказа чтения, записи или удаления. Kotlin-реализация хранится на уровне приложения.
2. `beginLogin` возвращает `LoginAttempt` со списком проектов либо типизированную ошибку, включая запрос OTP и неверный код. `completeLogin` возвращает сохранённое поколение. Диск и блокирующие IAM-вызовы выполняются вне главного потока. Rust отзывает Id попытки, если операция завершилась после отмены ожидания. Kotlin отзывает Id, уже выданный открытой форме. Закрытая форма не совершает переход, когда подтверждённая запись уже завершилась.
3. До `restore` оболочка подписывается через `subscribeToSessions` на полные снимки. Подписку ожидает один Kotlin-цикл с закрытием после освобождения профиля. `preferredAccount`, `savePreferredAccount`, `saveFallbackAccount`, `retrySession` и `logout` используют один `Auth`. Снимки содержат владельца, поколение, статус и отображаемый логин. Пароли, коды и токены не входят в снимки. Кэш данных рабочих разделов и их runtime подключаются к тому же профилю по мере включения разделов.

### Воспроизведение AND-003

Для сборки и проверок из одного checkout настрой SDK, JDK и Rust sysroot по [командам Android](#and-001). Укажи отдельный `CARGO_TARGET_DIR` для этого checkout. Рабочий прогон AND-003 использует `D:/workspace-android-foundation-and003-target`. На эмуляторе проверь установленную Debug-сборку с serial из `adb devices -l`.

```powershell
$env:ANDROID_SERIAL = 'emulator-5560'
Set-Location android/Workspace
.\gradlew.bat :app:assembleDebug :app:connectedDebugAndroidTest
```

Android ViewModel открывает один `WorkspaceProfile`. Подписка на снимки Core создаётся перед `restore` и останавливается при освобождении профиля. При переключении и выходе оболочка передаёт владельца и поколение показанного аккаунта. Рабочие вкладки получают новый ключ показа при смене аккаунта или поколения. Форма входа передаёт пароль и OTP только из памяти открытого экрана. Новый вход и восстановление существующего входа используют разные операции Core. [Корневая навигация](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt) · [Жизненный цикл профиля Android](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceProfileViewModel.kt) · [Профиль Rust](../../../crates/workspace-android/src/profile.rs)

Из корня checkout `cargo test --locked --offline -p workspace-android sections_use_the_confirmed_owner_before_and_after_restore` проверяет профиль на временных данных. Тест создаёт две сессии из фикстуры IAM, использует реальные `JsonAccountStore`, SQLite, Bootstrap и Runtime, а данные разделов получает через локальный TLS. Он проверяет холодное восстановление, выбор A → B → A и выход A с сохранением B. У аккаунтов разные профиль, каталог, переписка, почта и календарь. Для отправки чата подтверждена устойчивая очередь, доставка по WSS требует отдельного прогона. Android-тесты отдельно выполняют операции настоящего Keystore и открывают пустой профиль дважды через UniFFI. Действия форм и переключателя проверяются на управляемых ответах. [Тест профиля Rust](../../../crates/workspace-android/src/profile/tests.rs) · [Проверки Android](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/auth)

Debug-сборка холодно запустилась на `Workspace_Android_17`, `emulator-5560`, API 37, x86_64. Открытие app-private профиля создало `accounts.lock` и `messenger.sqlite3`. После временного сбоя и явного повтора публичный сервер подтвердил название `Exordos Workspace`, приложение перешло на форму ввода учётных данных. Снимок `and003-live-credentials.png` сохранён в `D:/workspace-android-foundation-artifacts`. Проверка входа, OTP, восстановления и переключения двух живых аккаунтов требует тестового стенда и учётных данных. `.env.test.local` и переменные тестового аккаунта отсутствуют в этой среде.

### Границы первого рабочего профиля

- Android хранит метаданные профиля в `JsonAccountStore`, токены в системном хранилище и запускает один Auth, Bootstrap и Runtime. Экранный ключ позволяет отменить переход при смене аккаунта. Вход, OTP, выбор проекта и восстановление используют Core. [Профиль Rust](../../../crates/workspace-android/src/profile.rs) · [Результаты формы Core](../../../crates/workspace-core/src/auth/form.rs)
- Мессенджер читает каталог, темы и историю, догружает историю и записывает обычный текст в устойчивую очередь Core. У неподтверждённой строки пока нет серверного времени. Почта открывает папки и письмо, готовит ответ или пересылку, сохраняет редакцию и сверяет неизвестный результат отправки по прежнему UUID. Календарь читает личную повестку и карточку, создаёт и правит разовые события. [Мессенджер](../../../crates/workspace-android/src/chat_conversation.rs) · [Почта](../../../crates/workspace-android/src/mail_compose.rs) · [Календарь](../../../crates/workspace-android/src/calendar_write.rs)
- Проверка Android/Core/iOS `cargo test --locked --offline -p workspace-android -p workspace-ios -p workspace-core` на Windows прошла, включая сверку Mail после 503 с одним POST. Расширенный тест Android Rust отдельно подтвердил профиль A/B, разные данные разделов по локальному HTTPS, темы и историю, постановку текста в локальную устойчивую очередь и подготовку ответа. В этой фикстуре WebSocket не подтверждает доставку исходящего сообщения, а Keystore проверяется отдельным тестом на эмуляторе. [Локальная фикстура](../../../crates/workspace-android/src/profile/tests.rs)

Первый интегрированный Debug APK для x86_64 и arm64-v8a собран командами `:app:assembleDebug :app:assembleDebugAndroidTest`. Полный `:app:connectedDebugAndroidTest --offline` на `emulator-5560` прошёл, 18 тестов. Подтверждены формы, адресные действия со строками аккаунтов, два открытия пустого профиля через UniFFI, замена и удаление записей в Android Keystore и отказ после утраты ключа. JUnit XML `and003-connected.xml` находится в каталоге артефактов. Для arm64-v8a подтверждена сборка APK, проверка физического устройства не проводилась.

Результат Core, Android FFI и iOS проверен командой `cargo test --locked --offline -p workspace-android -p workspace-ios -p workspace-core`. Расширенный тест A/B повторно прошёл отдельно после обновления фикстуры. `cargo check-architecture` прошёл.

### Границы жизненного цикла Android

Открытие профиля и начало входа получают handle UniFFI до проверки отмены. Если запуск отменён после возврата Core, Kotlin закрывает открытый профиль или отзывает точный идентификатор попытки. Переход Back сразу меняет экран. Сбой чтения выбранного аккаунта оставляет выбор пустым и не прерывает восстановление доступных сессий. В `WorkspaceProfileStartupTest` отмена воспроизводится сразу после готовности нативного профиля, затем тот же каталог открывается снова. Отдельная проверка отзыва подтверждает точный идентификатор отменённой попытки и передачу следующей попытки форме. Если профиль уже начал закрываться, поздний идентификатор не обращается к освобождённому UniFFI-объекту. Это сохраняет исходную отмену и не затрагивает следующий профиль.

Android принимает существующую ссылку `ew://open/org/{org}/project/{project}/stream/{uuid}/topic/{uuid}`, в том числе через повторный Intent в уже открытой Activity. Core проверяет доступность темы для каждого актуального входа. Приложение открывает историю только при одной подходящей сессии, сохраняет переключение для этого показа в памяти и не отправляет команды записи из ссылки. В AndroidManifest оригинального клиента обработчик `ew` не объявлен. HTTPS App Links требуют проверенного домена. [Контракт объектных ссылок](../features/object-links.md)

Текст и эмодзи статуса сохраняют отдельные черновики для текущего владельца и поколения. Изменение присутствия не сбрасывает их. Инструментальный тест проверяет обновление только того исходного значения, которое изменилось на сервере.

### Восстановление исходящего письма

Core хранит номер черновика, ящик и идентификатор попытки в SQLite для исходного владельца. Резерв появляется после подготовки запроса и получения токена под проверкой поколения, непосредственно перед отправкой. После перезапуска Android читает незавершённые резервы доступного входа. Проверка делает запрос исходящего по прежнему UUID и снимает резерв, когда сервер подтвердил тот же UUID и ящик со статусом «В очереди», «Отправлено» или «Не отправлено». Недоступный сервер и пока отсутствующее исходящее оставляют резерв. Явный отказ снимает резерв своего POST после смены входа и сохраняет более новую попытку с тем же UUID. Ответ и ответ всем используют ящик исходного письма, пересылка может использовать другой ящик. [Отправка и сверка Core](../../../crates/workspace-core/src/mail/drafts.rs) · [Android UniFFI](../../../crates/workspace-android/src/mail_recovery.rs)

Android получает список ящиков из доступных папок черновиков. При отключённой отправке черновик открывается для чтения с прежними UUID и полями. `get_draft` возвращает форматированный черновик и черновик папки Workspace. Экран получает обычный текст, число вложений и признак HTML. Ссылка для записи выдаётся только для поддерживаемого обычного текста без незавершённой отправки и с готовым ящиком. [Открытие черновика](../../../crates/workspace-android/src/mail_recovery.rs)

В Windows `cargo test --locked --offline -p workspace-core --test auth_lifecycle mail::drafts` прошёл, 12 тестов. Локальный сервер принял один POST перед остановкой клиента. После открытия той же SQLite другой владелец не увидел резерв, а исходный вход с новым поколением нашёл его. Проверка отсутствующего исходящего и 503 не создала второй POST. При отказе IAM перед отправкой резерва не появилось. Серверный 403 после повторного входа снял прежний резерв, а ответ старого поколения вернул ошибку сессии. Тест SQLite подтвердил миграцию прежнего резерва и сохранение более новой попытки при поздней очистке. [Проверки восстановления](../../../crates/workspace-core/tests/support/mail/drafts.rs) · [Проверка базы](../../../crates/workspace-core/src/storage.rs)

После правок для восстановления черновиков прошли пять тестов Rust Android и 86 тестов Rust iOS. Android-фикстура проверила чтение HTML и папки Workspace через GET черновика, выдачу обычного текста и числа вложений, отсутствие ссылки для редактирования и отказ при подмене ящика. cargo check-architecture прошёл.

`cargo test --locked --offline -p workspace-android -p workspace-ios` прошёл на Windows, 5 тестов Android и 86 тестов iOS. Android-фикстура прочитала HTML-черновики внешнего и внутреннего ящика, проверила текст из HTML, число вложений, точное совпадение ящика и отсутствие ссылки для записи. `cargo check-architecture` прошла. [Android-фикстура](../../../crates/workspace-android/src/profile/tests.rs)

### Финальная сборка AND-003

Gradle Wrapper выполнил `:app:assembleDebug :app:connectedDebugAndroidTest --offline` на `Workspace_Android_17`, `emulator-5560`, API 37, x86_64. Все 27 тестов прошли. Сценарий формы дождался фактического системного IME, проверил видимость кнопки и нажал её касанием. Отправка и сохранение проверены на локальной фикстуре. Также прошли проверки черновика для чтения, отмены после закрытия профиля и сохранения редактируемых полей при смене присутствия. В APK есть нативные библиотеки x86_64 и arm64-v8a.

В `D:/workspace-android-foundation-artifacts` сохранены `and003-final-connected.xml` и `and003-final-app-debug.apk` с SHA-256 `389e175ae6be67117f73b38a817ea4444bb680dd8034cdeef73cac226e449fd0`. Системная настройка IME восстановлена. Вход с живыми учётными данными и проверка физического устройства остаются в дорожной карте.

### Проверки Rust AND-CHAT

Android получает папки вместе с каталогом, применяет поиск Core по названиям и открывает личку по выбранному участнику справочника. Подписка закреплена за владельцем и поколением. Экран передаёт Core UUID действительно показанных строк для отметок о прочтении. Обычный черновик сохраняется с версией одной темы. [Каталог и папки](../../../crates/workspace-android/src/chat_catalog.rs) · [Поиск и лички](../../../crates/workspace-android/src/chat_creation.rs) · [Чтение и черновик](../../../crates/workspace-android/src/chat_conversation/operations.rs)

На Windows прошли `cargo check-architecture`, `cargo check --locked --offline -p workspace-android -p workspace-ios` и четыре теста `cargo test --locked --offline -p workspace-android profile::tests`. Фикстура двух входов A и B проверила возврат черновика после смены аккаунта и перезапуска, сохранение новых полей при отказе отправки и независимость черновика другого разговора. Она также проверила постановку ответа в устойчивую очередь, серверное подтверждение реакции и правки, отказ в действиях над чужой строкой и отсутствие второго DELETE во время сверки. Поздний вызов из предыдущего поколения получил ошибку сессии. Четыре теста `cargo test --locked --offline -p workspace-ios history::reading` прошли после переноса выбора видимых непрочитанных строк в Core. Доставка текста по WSS и создание лички на стенде остаются отдельными проверками. [Фикстура двух входов](../../../crates/workspace-android/src/profile/tests.rs) · [Действия истории](../../../crates/workspace-android/src/chat_conversation/message_actions.rs)

В проверке цитат `cargo test --locked --offline -p workspace-android` прошли восемь тестов. При постановке ответа в очередь подпись берётся из доступного профиля автора. Если справочник не подтвердил имя, Core сохраняет совместимую нейтральную подпись, а Android получает пустое имя для локализованной карточки. Тест проверил отдельное отображаемое тело, сохранение исходного Markdown для правки и отсутствие имени и выдержки, когда оригинала нет в подтверждённом окне. [Разбор цитат](../../../crates/workspace-android/src/chat_conversation/quotes.rs) · [Фикстура двух входов](../../../crates/workspace-android/src/profile/tests.rs)

В каталоге тем Core группирует открытые, приглушённые и завершённые темы, внутри группы использует время подтверждённого последнего сообщения или время обновления темы. В Android приоритет непрочитанного пока выключен. Фото канала и собеседника берутся из каталога и общего ответа справочника. Подписка загружает файл по запросу видимой строки, сверяет владельца, поколение и ссылку на фото до и после чтения. Core ограничивает параллельные загрузки и объединяет запросы одного файла. Событие удаления убирает ссылку из каталога. На Windows `cargo test --locked --offline -p workspace-core -p workspace-android -p workspace-ios catalog` прошёл, 29 тестов. Локальный HTTPS подтвердил изоляцию двух владельцев и отказ после удаления файла, выхода и закрытия подписки. [Порядок тем](../../../crates/workspace-core/src/messenger/catalog.rs) · [Чтение фото](../../../crates/workspace-core/src/messenger/details/avatars.rs) · [Фикстура двух входов](../../../crates/workspace-android/src/profile/tests.rs)

### AND-CHAT на Android

Редакция держится в памяти показа с точной привязкой к владельцу, поколению, стриму и теме. Core сохраняет версию черновика при задержанном автосохранении, уходе с маршрута или постановке текста в очередь. Пересоздание Activity оставляет последнее поле ввода в том же показе. Входящая ссылка ждёт записи, включая случай, когда во время сохранения пользователь вернул предыдущий текст. Ошибка записи остаётся видимой в чате. [Жизненный цикл черновика](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt) · [Проверки чата](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceChatSliceTest.kt)

Gradle Wrapper выполнил `:app:assembleDebug :app:assembleDebugAndroidTest` и подключённые проверки на `emulator-5560`, API 37, x86_64. В итоговом общем прогоне прошли 40 из 41 теста, включая все проверки чата и календаря. Старый `WorkspaceAuthScreensTest.credentialsRequireBothFields` не получил событие отправки формы в полном прогоне и при отдельном запуске класса. Такое же падение воспроизведено с APK `d1becdb` и тем же тестом. Сценарии чата и календаря использовали локальные фикстуры.

APK содержит `libworkspace_android.so` и `libjnidispatch.so` для `arm64-v8a` и `x86_64`. Повторный инкрементальный assemble вернул тот же SHA-256 `22fd549207a6c5b64ddf3d9766b6e6dd5a2bb58c4aeaaf8c02a25698a45f8fbe`. В `D:/workspace-android-foundation-artifacts` сохранены `and-chat-cal-final-app-debug.apk`, `and-chat-cal-final-full-connected.xml`, `and-chat-cal-final-auth-rerun.xml`, `and003-baseline-auth-reproduction.log`, `and-chat-peer-picker.png`, `and-chat-reply.png` и `and-chat-folders.png`.

### Боковая шторка тем на Android

Финальные `:app:assembleDebug` и `:app:assembleDebugAndroidTest` прошли для обеих Android ABI. На `emulator-5560`, API 37, x86_64, прошли десять инструментальных тестов каталога и шторки. Проверены движение до отпускания, частичный возврат, смена направления, отмена, закрытие, повторное открытие, системный Back, reduced motion, сохранение прокрутки, переход в личку из открытой полосы и открытие выбранной темы. На той же AVD дополнительно проверены жест и геометрия на ширинах 320 и 640 dp до изменения высоты шапки. [Тесты шторки](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceTopicDrawerTest.kt)

С финальной шапкой при 390 dp и 100% и при 320 dp и 200% все положения совпали в закрытом, открытом, переходном и отменённом состояниях. Высота шапки 147 px при 420 dpi, верхние координаты поиска, папок, содержимого и первой строки соответственно 279, 405, 534 и 566 px. В обоих случаях название и подпись остались в пределах шапки и не перекрывались. Размер и локаль эмулятора восстановлены после сравнения.

В `D:/workspace-android-foundation-artifacts` сохранены `Workspace-Android-Topics-Drawer-debug.apk` с SHA-256 `fa49bb09ced5a124a9bc2f5b2d2e976793f1f3e5a0d9ae78d4025beaf5b7e2e2`, `and-topic-header-fixed.png`, `and-topic-drawer-drag.png`, беззвучный `and-topic-header-fixed.mp4`, `and-topic-drawer-fixed-header-device.log` и `and-topic-drawer-header-positions.log`. Для кадра и записи использованы тестовые названия, превью и аватары из Figma. Допуск к фотографиям разных входов проверен локальной Rust-фикстурой.

### AND-CAL на Android

Календарь переключает день, неделю и месяц, выбирает дату на полосе недели, в сетке месяца или системном календаре. Каждый видимый период запрашивается из Core по полуоткрытым локальным границам, преобразованным в UTC. Редактор фиксирует зону показа при открытии и сохраняет исходные UTC-границы и смещение при повторе часа. Серверный снимок содержит UTC-время без идентификатора исходной зоны.

Список кандидатов для приглашения возвращает `calendar_participants`. Состав и право редактирования меняет организатор по полному исходному снимку. Для обычной правки старой карточки достаточно записываемого личного календаря и подтверждения PUT сервером. Локальный паспорт API описывает удаление разового события, а модель Core не даёт отличить такое событие от экземпляра серии. Удаление, редактирование серии и RSVP остаются открытыми.

На Windows прошли `cargo check --locked --offline -p workspace-android`, `cargo check-architecture` и 18 сценариев Calendar по локальному HTTPS. После исправления совместимости старой карточки повторно прошли три модульных теста состава и два локальных HTTPS-теста записи. Они подтверждают PUT старого события без необязательных метаданных, отказ для недоступного участника или устаревшего снимка и явную очистку состава. На `emulator-5560`, API 37, x86_64, интегрированный `:app:connectedDebugAndroidTest` прошёл, включая пять тестов Calendar. Debug APK собран для x86_64 и arm64-v8a. Проверка календаря использовала локальные данные.

В `D:/workspace-android-foundation-artifacts` сохранены `and-cal-day.png`, `and-cal-week.png`, `and-cal-month.png` и `and-cal-editor.png` с локальными данными для сверки с Figma. На них видны почасовая сетка, полоса недели, выбранная дата месяца и управление составом в редакторе. Ручной прогон для кадров сообщил таймаут закрытия Activity в тесте границ дат. Интегрированный Gradle-прогон этого сбоя не показал. После сверки цвета двух видов подписей редактора заданы явно.

### Файлы в Chat и Mail на Android

Скрепка запускает системный выбор документа. Android передаёт Core содержимое порциями до 64 КиБ. В чатах полоса композера показывает подготовку, размер, отказ и удаление. Подтверждённые сервером вложения отображаются в сообщении с действием сохранения. Чат ставит в устойчивую очередь текст и полученные квитанции одной командой, а сохранённая редакция текста очищается после принятия очередью. При отказе текст и точная редакция сохраняются. Редактор обычного текста доступен для сообщения без файлов.

В почте можно сохранить вложение из письма или черновика. Добавление и удаление файла используют точную редакцию черновика, а последующее изменение текста сохраняет вложения. При неподтверждённом результате загрузки интерфейс запрашивает повторное открытие черновика перед новой попыткой. Для писем и черновиков чтение прекращается при отзыве маршрута, поколения или ящика.

Сохранение начинается после явного выбора места через CreateDocument. Отмена и смена контекста останавливают запись, а неполный результат убирается при подтверждённом происхождении URI от текущего запроса и наличии разрешения провайдера. Сохранение не запускает просмотр файла. Макеты Chat **Отправка файлов** в Figma Exordos Core (Copy) — `13139:37651`, `13474:38175`, `13486:38911`. [Системный адаптер](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/WorkspaceDocuments.kt) · [Чат](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatAttachmentCards.kt) · [Почта](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedMailAttachments.kt)

На интеграционном checkout D обе ABI и тестовый APK собраны заново. На `emulator-5560`, API 37, x86_64, AndroidJUnitRunner прошёл восемь проверок Chat и SAF. Они покрывают явное действие сохранения, отсутствие сохранения у строки очереди, отказ очереди с сохранением редакции текста, владение квитанциями во время закрытия композера, размер порций, отмену, смену маршрута и отказ удалять URI неподтверждённого происхождения. Тесты используют локальные данные. Живая отправка вложений и проверка на физическом устройстве остаются открытыми. [Тесты Chat](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceChatAttachmentsTest.kt) · [Тесты SAF](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceDocumentsTest.kt)

На Windows `cargo test --locked --offline -p workspace-android` прошёл, 15 тестов. Прошли `cargo check-architecture` и `git diff --check`. Проверки через локальный HTTPS запускают Core, SQLite и Android Rust-адаптер с имитацией ответов сервера. Они покрывают привязку байтов и черновика к владельцу, отказ текстовой правки сообщения с файлами без PUT, отзыв читателя после удаления ящика, освобождение лимита после отмены и отказ поставить сообщение в очередь при закрытии профиля во время проверки назначения. [Фикстуры](../../../crates/workspace-android/src/profile/tests.rs)

Из основного checkout поверх `9d67757` выполнены `:app:assembleDebug :app:assembleDebugAndroidTest :app:connectedDebugAndroidTest --offline`. На `Workspace_Android_17`, `emulator-5560`, API 37, x86_64, прошли все 58 тестов без пропусков. Debug APK содержит Rust и JNA для x86_64 и arm64-v8a. В `D:/workspace-android-foundation-artifacts` сохранены `and-media-final-app-debug.apk` (SHA-256 `570067d0d92c23270b783b9d6e86ca7139784409c8f7bade04970f74a3f00f6a`), `and-media-final-app-debug-androidTest.apk`, `and-media-final-connected.xml` и `and-media-C-full-connected.log`.

### Следующие действия Chat, Mail и Profile

Chat открывает сведения канала, темы и собеседника и передаёт Core действия темы, отметку сообщения и пересылку. Mail использует подтверждённую исходную папку, UUID письма и поколение. У переноса есть отдельное подтверждение выбранной папки, у корзины и восстановления есть подтверждение действия. После неопределённого результата экран перечитывает состояние. Исходящие показывают очередь и ошибки отправки из выбранного внешнего ящика. Profile подтверждает допустимый формат фотографии по тому же правилу Core, сверяет фотографию строгим чтением после успеха или неопределённой записи и повторяет только чтение при его ошибке.

Сборка поверх `922fb79` прошла команды `:app:assembleDebug :app:assembleDebugAndroidTest --offline` с нативными библиотеками x86_64 и arm64-v8a. Первый запуск начал генерацию Android-ресурсов до записи последних строк ошибки и повтора Avatar. После заморозки исходников повторно сгенерированный R и точная сборка прошли.

Первый инструментальный прогон на `emulator-5560` завершил три теста Mail. Остальное прервал системный диалог о зависании Settings поверх тестовой Activity. Остановили исходный тестовый эмулятор с сохранением его профиля и создали отдельный `Workspace_Android_17_Next_Verify` в `D:/workspace-android-next-verify-avd`. Единственный подключённый эмулятор `emulator-5562`, API 37, x86_64, 1080 × 2400 при 420 dpi, повторно использовал те же APK. В целевом прогоне прошли четыре Mail, шесть Chat и три Avatar, включая блокировку нового изменения после неуспешной сверки. Все сценарии используют локальные данные. Живой стенд не запускался. [Тесты Mail](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceMailActionsTest.kt) · [Тесты Chat](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/WorkspaceChatOperationsTest.kt) · [Тесты Avatar](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/auth/WorkspaceProfileAvatarTest.kt)

На чистом эмуляторе целевой прогон завершился с результатом 21 из 21, включая восемь проверок медиа и SAF. Затем `:app:connectedDebugAndroidTest --offline` выполнил 71 из 71 теста без ошибок и пропусков. В `D:/workspace-android-foundation-artifacts` сохранены `and-next-final-app-debug.apk` (SHA-256 `519cc0443d3bb836c8c87da474c9f5b25d9e24620954549698bc120368c7dd6b`), `and-next-final-app-debug-androidTest.apk`, `and-next-C-targeted-fresh-avd.log`, `and-next-C-full-connected-fresh-avd.log` и `and-next-final-connected.xml`.

### Оформление разделов и очистка кэша вложений

Уточнены карточка вложения в переписке, поле ввода и подписи почтового списка. Календарь использует кнопки размера 40 dp с радиусом 8 dp и областью касания 48 dp. Точное сравнение календаря, переписки и почты с Figma записано в [журнале дизайна](design.md).

Пункт профиля сначала оценивает скачанные вложения чата. Очистка после подтверждения вызывает `Sync::clear_media` с `MediaFilter::All` для владельца и поколения текущего показа. Диалог сообщает освобождённый объём и байты, ещё ожидающие очистки. Rust-фикстура с двумя локальными HTTPS-сессиями проверила отзыв копии только у выбранного владельца. Она подтвердила доступность копии второго входа, сохранённого черновика, исходящей очереди, подготовленного файла и документа, сохранённого вне профиля. Проверки SAF выполнялись отдельными Android-тестами.

В C прошли 23 теста `cargo test --locked --offline -p workspace-android` и `cargo check-architecture`. После сборки обеих Android ABI тестовый `emulator-5562`, API 37, x86_64, выполнил 29 инструментальных тестов. Прошли два теста Cache, два Visual, пять Calendar, четыре Mail, шесть Chat, три Avatar и семь сценариев разделов. Проверки использовали локальные данные. В `D:/workspace-android-foundation-artifacts` сохранены `and-visual-cache-C-app-debug.apk` (SHA-256 `be094836a33adf65f0280576fa9e698cf3d4b917e91db7faa7eb28f7e9283a31`), тестовый APK, `and-visual-cache-C-targeted.log` и `and-visual-cache-C-rust.log`.

### Защищённые чаты на Android

Android открывает защищённую историю по подтверждённому признаку из Core. Чтение и отправка привязаны к точному владельцу, поколению и текущему показу. Уход с экрана и переход приложения в фон отзывают доступ, а поздний ответ старого маршрута отбрасывается. Окно подключённой истории использует `FLAG_SECURE`. Если локального актуального ключа ещё нет, разрешённая история сохраняется, а запрашивать ключ можно явным действием. Android использует общие правила Core для отправки и ротации. Повреждённый идентификатор устройства переводит защищённый режим в недоступное состояние с сохранением обычного входа.

Двоичные записи чата проходят через отдельную область Android Keystore и приватный каталог без backup. Адаптер переиспользует атомарный формат защищённого хранилища. Утрата ключа, недоступная запись или незавершённое первое сохранение приводят к отказу. Область Auth сохраняет прежний формат и отдельный ключ. [Системное хранилище](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceSecretFiles.kt) · [Привязка экрана](../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedProtectedChat.kt)

В отдельном checkout Rust Android прошёл 26 тестов, включая fallback Core при ротации, запрос актуального ключа, отзыв истории и сохранение обычного входа при повреждении идентификатора. C прошёл `cargo check-architecture` и сборку обеих Android ABI. На `emulator-5562`, API 37, x86_64, AndroidJUnitRunner прошёл 16 целевых тестов защищённого экрана, нового и прежнего Keystore и соседних действий чата. Полный `:app:connectedDebugAndroidTest --offline` прошёл 83 из 83 без пропусков. Проверки использовали локальные сценарии, включая Android Keystore временного эмулятора.

В `D:/workspace-android-foundation-artifacts` сохранены `and-protected-C-app-debug.apk` (SHA-256 `d47440e2aba6eb117cefb07a23b58cb86aa5605919e12b493f43f4af707be07b`), `and-protected-C-app-debug-androidTest.apk`, `and-protected-C-targeted.log`, `and-protected-C-full-connected.log` и `and-protected-C-final-connected.xml`.

### Форматированное чтение Mail и CID на Android

Core готовит безопасную разметку и индексы встроенных изображений из того же снимка письма. Для каждого CID Android обращается к точному отзываемому маршруту. Core сверяет владельца, поколение, ящик, папку, письмо и редакцию до загрузки и перед выдачей байтов. TextView принимает оформленный текст с удалёнными ссылочными spans и локальные ограниченные растры. Источник байтов для встроенных изображений — исходный сервис HTTPS Workspace. После отзыва Android очищает форматированное тело. Повтор возможен только для другой действующей ревизии того же показа.

В отдельной копии на D собраны основной и тестовый APK для двух ABI. На emulator-5562, API 37, пять инструментальных проверок подтвердили локальный PNG и форматирование, удаление активных ссылок, отбрасывание сторонней картинки, возврат к тексту и повтор после смены живой ревизии. Фикстура с русским интерфейсом сохранена в `and-rich-mail-cid-D.png`. Проверки Core и мобильных мостов на Windows дали 24/24 в Android и 87/87 в iOS.

В основной копии на Windows собраны основной и тестовый APK для x86_64 и arm64-v8a. На emulator-5562 целевой прогон Mail и SAF прошёл 14/14, полный connected — 88/88. SHA-256 обоих APK совпали до и после полного прогона. Русский кадр `and-rich-mail-cid-final.png` показывает заголовок, оформленный текст и локальное встроенное изображение. На эмуляторе восстановлена исходная локаль приложения. В журнале `and-rich-mail-C-connected.xml` зафиксированы 88 проверок без ошибок и пропусков. `cargo check-architecture` и `git diff --check` прошли. Глобальный `cargo fmt --all -- --check` отмечает расхождения в файлах базовой ревизии вне этого среза.

### Жизненный цикл уведомлений Android

Профиль подключает отдельный журнал уведомлений через Android Keystore до восстановления аккаунтов. После восстановления и при возврате на передний план Core сверяет подтверждённых владельцев и их текущие поколения. `ProviderUnavailable` повторяет только ранее отложенный DELETE регистрации того же владельца и приложения. При пустой очереди сетевой запрос отсутствует.

Профиль показывает состояние разрешения и канала. Системное окно разрешения открывается по явному действию. Одноразовый PendingIntent адресован явной Activity и ссылается на приватную запись с исходным владельцем и устойчивым идентификатором входа. На холодном и тёплом запуске Core сверяет этот идентификатор с текущим поколением и проверяет доступ к теме. Новый вход того же аккаунта после смены идентификатора не принимает прежний переход.

Обычная сборка работает без Firebase SDK и конфигурации. Файлы `google-services.json` исключены из Git во всём проекте Android. Показ карточек, получение и обновление токена, фоновая доставка и реальные внешние регистрации остаются отдельным этапом. Для него нужны Firebase-регистрация текущего `applicationId`, настроенный отправитель Notification и подтверждение типа адреса, который принимает сервер. Синтетический адрес в локальной Rust-фикстуре проверяет договор JSON и отзыв регистрации. Его не передают внешнему сервису.

В локальном D checkout прошли 29 Rust-тестов Android, включая действительное холодное открытие профиля с новым поколением, успешный переход для сохранившегося входа и отказ после повторного входа того же владельца. Существующий iOS/APNs набор прошёл 86 проверок. В Android APK для x86_64 и arm64-v8a отсутствует Firebase. На `emulator-5562`, API 37, x86_64, прошли все 15 целевых инструментальных тестов, включая реальные холодный Intent и тёплый PendingIntent и контрольные сценарии Chat. [Android-фикстуры](../../../android/Workspace/app/src/androidTest/java/com/exordos/workspace/android/notifications/WorkspaceNotificationsTest.kt) · [Rust-фикстуры](../../../crates/workspace-android/src/profile/tests/push_lifecycle.rs)

Основной checkout поверх `a631ff4` прошёл `cargo check-architecture` и сборку `:app:assembleDebug :app:assembleDebugAndroidTest --offline` для обеих ABI. На `Workspace_Android_17_Next_Verify`, `emulator-5562`, API 37, x86_64, целевой прогон завершился с результатом 26 из 26. Он охватил уведомления, запуск профиля, ключи Android Keystore, защищённый Chat и соседние маршруты. Android сохранил `POST_NOTIFICATIONS` в состоянии `granted=false` до и после прогона. В `D:/workspace-android-foundation-artifacts` сохранены `and-android-push-C-app-debug.apk` (SHA-256 `2572b8b98ed86c111ea654dfdd5a72e7f308eb7a117f969d98a9135c5a5a2b17`), тестовый APK, `and-android-push-C-targeted.log` и `and-android-push-C-permission.log`.

Первый полный прогон выполнил 94 теста с одним отказом прежней проверки `credentialsRequireBothFields`. После прокрутки к полю пароля Compose сообщил, что поле не видно, и тест завершился до физического касания. Затем те же APK прошли три полных повтора класса Auth, по четыре теста в каждом. Проверки уведомлений прошли. Сохранены `and-android-push-C-connected-first.xml` и `and-android-push-C-connected-first.log`.

Повтор `:app:connectedDebugAndroidTest --offline` на том же эмуляторе и тех же APK прошёл все 94 теста без ошибок и пропусков. SHA-256 пакетов совпали до и после прогона. Итоговые файлы `and-android-push-C-connected.xml` и `and-android-push-C-connected.log` сохранены рядом с APK.

### Звонки в теме на Android

Обычная подтверждённая история передаёт тип карточки и право Calls из Core. Проверка видимых карточек идёт последовательно, при сетевой ошибке пользователь повторяет её нажатием. Завершённая встреча остаётся в истории без действия входа. Создание сохраняет один UUID для повторной сверки. Допуск передаётся через одноразовый callback только адаптеру LiveKit. Экран комнаты умеет показывать удалённые видеодорожки, воспроизводить удалённое аудио и управлять локальными устройствами через системные разрешения. Выход и системный Back закрывают локальную комнату и запускают условный выход Core. Уход в фон, отзыв входа и смена истории закрывают маршрут. Входящие и продолжение звонка вне этого экрана отложены.

Сборки `:app:assembleDebug :app:assembleDebugAndroidTest` прошли в `D:/workspace-android-calls`. NDK и UniFFI собраны для `arm64-v8a` и `x86_64`. Android-мост и Core прошли 30 проверок на хосте, включая HTTPS на localhost с подтверждением поздней отмены, условного выхода и повтора создания с тем же UUID. Проверка архитектуры прошла.

На `emulator-5562`, API 37, x86_64, итоговый узкий прогон дал 9 из 9. Фиктивная комната покрывает явный вход, отказ разрешения и его поздний ответ, остановку устройств при переподключении, отзыв после недоказанного отключения, закрытие разрешения после ухода и переходы карточек. Снимки `and-calls-history.png`, `and-calls-status.png` и `and-calls-room.png`, обе точные APK и вывод AndroidJUnitRunner сохранены в `D:/workspace-android-foundation-artifacts`. Физические устройства, внешний сервер звонков и двусторонняя передача медиа в этом прогоне не использовались.

Проверены объединённый манифест и подписи разрешений в APK. Камера и микрофон объявлены без обязательного оборудования, экранный захват и фоновые сервисы SDK удалены. Проверка `zipalign -c -P 16 4` прошла. В APK LiveKit Android 2.32.0, WebRTC 150.7871.10 и LiveKit FFI 0.13.2 для обеих ABI. Объём новых медиабиблиотек 13 925 552 байта arm64 и 18 186 848 байт x86_64. Общий Debug APK 120 438 796 байт, прирост к Rich APK 35 547 760 байт. Лицензии упакованы в `assets/licenses/workspace-calls`. [LiveKit Android SDK 2.32.0](https://github.com/livekit/client-sdk-android/releases/tag/v2.32.0) · [Системные разрешения Android](https://developer.android.com/training/permissions/requesting)

После объединения с Push `729ffaa` в основной рабочей копии C успешно собраны обе ABI, UniFFI и обе APK. Узкий прогон дал 11 из 11 на `emulator-5562`, включая обновление активной карточки без повторной проверки завершённой и снятие треков, если два события SDK попадают в один кадр. Период сверки ограничен 30 секундами и восемью одновременно видимыми кандидатами, запросы выполняются по одному. Эпоха переподключения сохраняется при мгновенном восстановлении соединения, старые разрешения на включение теряют силу. Сохранены `POST_NOTIFICATIONS`, проверка `zipalign` и выравнивание сегментов ELF новых библиотек на 16 КБ. Итоговый Debug APK 124 785 214 байт, прирост к Push APK 38 977 714 байт. APK `and-calls-C-app-debug.apk` и `and-calls-C-app-debug-androidTest.apk`, вывод `and-calls-C-instrumentation.txt` и три русских кадра находятся в каталоге артефактов. Локаль приложения после съёмки восстановлена.

Первый полный прогон дал 104 из 105 из-за теста Auth, который проверял поле пароля во время анимации клавиатуры. Отдельная правка теста ждёт окончания анимации, сверяет границы элементов над IME и сохраняет физические нажатия. Хеш APK приложения не изменился. После правки прошли 15 целевых тестов Auth и Calls и полный прогон `:app:connectedDebugAndroidTest`, 105 из 105. Отчёт `and-calls-C-connected.xml` сохранён с APK.

### Просмотр обычных вложений и создание папки на Android

Разрешение предпросмотра связано с точным сообщением или письмом активного поколения. Обычный чат использует существующий закрытый кэш Core. Декодированный растр и обычный UTF-8 текст отображаются в памяти. После декодирования Core освобождает читатель и следит за отзывом доступа, включая вытеснение исходной копии. Закрытие окна или уход приложения в фон отменяет незавершённое открытие, а дескриптор, полученный в момент отмены, освобождается. Сохранение файла выполняется существующим явным действием. Для папки выбранный ящик и название сохраняются вместе с UUID до подтверждения результата.

Физическое удаление письма из корзины зависит от атомарного серверного условия. В Workspace Backend 3.4.2 другой клиент может восстановить письмо после чтения его папки и до DELETE по UUID. Доступны обычное перемещение в корзину и восстановление. [Операция удаления в Backend 3.4.2](https://github.com/exordos/workspace_backend/blob/3.4.2/workspace/mail_api/application_services.py#L499-L509)

На изолированном D срезе прошли 9 целевых тестов. После слияния в C, повторного ревью и исправлений прошли проверка архитектуры, отдельный Rust-тест отзыва предпросмотра при вытеснении после закрытия читателя и сборка обеих ABI. На `emulator-5562`, API 37, x86_64, 20 из 20 проверок подтвердили просмотр и отмену, создание папки, обычные почтовые действия и прежние сценарии Chat, Rich/CID и Calls. Итоговые APK `and-preview-mail-C-app-debug.apk` и `and-preview-mail-C-app-debug-androidTest.apk`, вывод `and-preview-mail-C-instrumentation.txt` и кадры `and-preview-text.png`, `and-preview-raster.png` сохранены в каталоге артефактов. Локаль приложения восстановлена. Полный connected относится к следующей объединённой сборке.

### Управление календарём на Android

Создание календаря сохраняет имя и UUID подтверждаемой операции в рабочем показе. После неопределённого ответа Core сперва сверяет прежний UUID. Перенос обычного события использует исходный снимок и один доступный календарь назначения. После скрытия и повторного открытия формы неопределённый перенос остаётся привязан к этой попытке. Действие проверки читает результат, а повторный перенос остаётся недоступным до сверки и обновления карточки. Данные и права проверяются для текущего входа.

Core-срез прошёл 22 проверки. В изолированной Android-сборке на `emulator-5562`, API 37, x86_64, прошли 12 целевых тестов и два теста со съёмкой. Покрыты повтор создания, подтверждение переноса без дополнительной записи, возврат к прежней цели после dismiss и обновление карточки при конфликте. Снимки `and-calendar-management-create.png` и `and-calendar-management-move.png` сохранены в каталоге артефактов. Живой календарь требует отдельной приёмки.

В основной копии на Windows прошли проверка архитектуры и сборка основного и тестового APK для `arm64-v8a` и `x86_64`. На `emulator-5562` прошли семь целевых проверок календаря из 14 общих с Chat. Полный connected той же сборки прошёл 126 из 126 проверок. XML `and-calendar-chat-C-connected.xml` и APK `and-calendar-chat-C-app-debug.apk` сохранены в каталоге артефактов. Снимки календаря пересняты из этой сборки. Локаль приложения восстановлена.

### Непрочитанные, форматирование, стикеры и опросы на Android

История открывает подтверждённую границу непрочитанного и сохраняет возможность догрузки более новых страниц. Форматирование учитывает UTF-16 выделение Android, включая обратное выделение. Core проверяет доступность стикера и назначения. При неопределённом результате пользователь не получает второй вызов отправки того же выбранного стикера. Подготовленный опрос переживает скрытие и пересоздание экрана в том же рабочем показе и повторяется с прежним идентификатором.

В устаревшем, ненативном или удаляемом сообщении остаётся доступная карточка опроса, а команды голосования и просмотра голосовавших скрыты. Core проверяет актуальное окно, сообщение, вариант, владельца и поколение до и после чтения имён. При отзыве допуска список очищается.

В отдельном срезе прошли 22 теста на Android, а Rust Android прошёл 38 проверок. В C проверены архитектура, формат изменённых Rust-файлов и тест актуальности действий опроса. На общем APK `arm64-v8a` и `x86_64` прошли 14 из 14 целевых проверок Chat и Calendar и 126 из 126 инструментальных тестов на `emulator-5562`, API 37, x86_64. Сборка `and-calendar-chat-C-app-debug.apk`, тестовый APK `and-calendar-chat-C-app-debug-androidTest.apk`, XML `and-calendar-chat-C-connected.xml` и вывод `and-calendar-chat-C-targeted.txt` сохранены в каталоге артефактов. Из той же сборки сохранены русские снимки `and-chat-next-unread.png` и `and-chat-next-poll.png` на локальных данных. Локаль приложения восстановлена. Доставка и голосование между живыми аккаунтами остаются частью приёмки стенда.

### Настройки внешнего вида на Android

Акцент, раскладка папок, плотность строк и порядок в каталоге хранятся отдельно для локального аккаунта. Core сортирует каналы по подтверждённому последнему сообщению по группам закрепления. Выбранный вариант поднимает каналы с активными непрочитанными, используя счётчик выбранной папки, а вне неё счётчик каталога. Позиции личных чатов сохраняются, прежний публичный метод UniFFI сохраняет свой порядок. Темы используют действующий порядок Core с учётом непрочитанного.

В отдельной сборке прошли 18 целевых тестов и один тест со съёмкой. В основной копии на Windows прошли проверка архитектуры, тест Core для сортировки по подтверждённой активности и сборка обеих ABI. На `emulator-5562`, API 37, x86_64, прошли 14 из 14 целевых проверок настроек, каталога и восстановления профиля. Русский кадр `and-workspace-appearance-C.png`, APK `and-appearance-C-app-debug.apk` и журнал `and-appearance-C-targeted.txt` сохранены. Локаль приложения восстановлена. Полный connected относится к следующему общему APK.

### Подключение внешнего почтового ящика на Android

Android передаёт настройки ящика через существующие операции Core `connect_mailbox` и `confirm_mailbox_connection`. Пароль нужен для явного подключения, очищается из формы при отправке, закрытии или уходе и отсутствует в состоянии для сверки. При неизвестном результате форма удерживает исходный UUID и настройки текущего входа. Сверка читает этот UUID. После подтверждённого отсутствия записи повторная попытка использует тот же UUID и заново введённый пароль. При переходе между аккаунтами попытка и статус принадлежат своему входу.

Каталог показывает подтверждённые ящики и папки. При временной ошибке ручного обновления последние подтверждённые строки остаются доступны. После подтверждённого отзыва или исчезновения ящика из полного снимка строка пропадает. Подключение реального внешнего ящика требует отдельной приёмки на стенде.

В отдельной сборке прошли девять целевых тестов почты. В финальном checkout на Windows собраны обе APK для `arm64-v8a` и `x86_64`. Прошли проверка архитектуры и все тесты библиотек, 278 в Core, 39 в Rust Android и 87 в Rust iOS. Тест `sections_use_the_confirmed_owner_before_and_after_restore` проверил переключение A → B → A и восстановление подтверждённого профиля на локальных данных. Тест `mailbox_connection_confirms_original_attempt_without_password_and_isolates_accounts` проверил тот же UUID, сверку без пароля и изоляцию ящиков.

На `emulator-5562`, API 37, x86_64, четыре целевые проверки подключения прошли на итоговом APK. Прямой запуск `MainActivity`, уход через Home и возврат сохранили процесс. После `force-stop` появился новый процесс. Вывод сохранён в `and-android-final-C-lifecycle.txt`. Снимки `and-mailbox-connection-form-C.png`, `and-mailbox-connection-catalog-C.png` и `and-mailbox-connection-verification-C.png` сняты с локальной Compose-фикстурой в рабочей цветовой схеме. Локаль приложения восстановлена.

Полный `connectedDebugAndroidTest` прошёл 132 из 132 без ошибок и пропусков. `opensAndRestoresAnIsolatedProfileTwiceThroughUniFfi` проверил повторное открытие профиля через UniFFI. `activityRecreationKeepsEditorsAndUnknownRetryButAccountChangeClearsThem` проверил пересоздание экрана и смену входа. `mainActivityConsumesLocalTapThroughColdAndWarmIntents` проверил обработку локального уведомления при холодном и тёплом запуске. SHA-256 основного и тестового APK совпали до и после прогона. Итоговые файлы `and-android-final-C-app-debug.apk`, `and-android-final-C-app-debug-androidTest.apk`, `and-android-final-C-connected.xml` и `and-android-final-C-host-rust.txt` сохранены в каталоге артефактов. Проверка форматирования затронутых Rust-файлов прошла. Общая проверка форматирования отмечает расхождения в базовой ревизии вне среза.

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

### AND-002 на Android

На `Workspace_Android_17`, `emulator-5560`, API 37, x86_64, прошли шесть инструментальных тестов. Compose покрывает подтверждение имени, категории ошибок, повтор, отмену при уходе и отбрасывание позднего результата после повторной отправки. Проверка неверного адреса и типа ошибки через UniFFI сохранена отдельными тестами.

Публичный сценарий `https://workspace.exordos.com` через реальную сборку Kotlin → UniFFI → Core показал `Exordos Workspace`. Выделенный тестовый стенд не настроен в этой среде, учётные данные не использовались.

- Для недоверенной цепочки локальный HTTPS-сервер с self-signed сертификатом и SAN `127.0.0.1` был доступен через `adb reverse`. Сервер получил TLS ClientHello и после передачи сертификата зафиксировал `fatal:unknown CA` (alert 48).
- Для имени прозрачный TCP relay через `adb reverse` передавал TLS с `127.0.0.1:18444` на `www.cloudflare.com:443`. OpenSSL на той же связке подтвердил цепочку и имя `www.cloudflare.com`. Android запрос к IP зафиксировал в `WorkspaceTls` событие `certificate_rejected` с причиной `hostname_mismatch`. Системное хранилище доверия не менялось.

Скриншоты, JUnit XML `and002-connected.xml` и технический результат TLS сохранены в `D:/workspace-android-foundation-artifacts`.
