# Функциональный аудит Workspace Android

Ревизия `249584f`, checkout `workspace-android-foundation`. Проверены штатные входы в Compose, Android UniFFI и операции `workspace-core`, для мобильных сценариев — соответствующие пути iOS. Целевые узлы Exordos Core (Copy) открыты через Figma Bridge. Ниже выводы по коду и макетам. Эмулятор, физическое устройство и тестовый стенд в этой проверке не запускались. Исторические результаты относятся к сборкам из [журнала Android](../implementation.md).

**P1** — основной сценарий недоступен либо интерфейс теряет существенную информацию. **P2** — доступна часть сценария или отсутствует важное действие. **P3** — отдельный продуктовый срез. Статус и владелец указаны возле каждого замечания. Раздел [«Приёмка на стенде»](#приёмка-на-стенде) перечисляет уже подключённые пути, которым нужна проверка с живыми данными.

## Оболочка, вход и профиль

### FEAT-01 · P1 · Из рабочего приложения нельзя открыть «Сервисы»

В [Figma 12052:42803](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-42803) видны каталог, поиск, «Всё / Избранное» и действия открытия Zulip, Mail & Calendar, Jitsi и Jira. После входа Android передаёт четыре вкладки. `Services` отсутствует в наборе, а оболочка без переданного содержимого умеет показать только «Недоступно». Доступность остальных вкладок также задана одним набором для всех активных сессий. [WorkspaceRoot.kt:326](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L326) · [ConnectedWorkspaceShell.kt:123](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/ConnectedWorkspaceShell.kt#L123)

**Критерий и владелец.** Shell Compose открывает каталог из нижней панели, поиск и избранное используют подтверждённый каталог, доступная карточка открывает свой маршрут. Core отвечает за источник доступных сервисов и права рабочего контекста. Список и разрешённые внешние маршруты нужно согласовать до подключения.

### FEAT-02 · P1 · Список входов не группируется по организациям

В [Figma 17112:39340](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=17112-39340) «Организации» сворачиваются, а в [17112:39798](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=17112-39798) показаны имена организаций, отметка текущей, непрочитанные и добавление. В рабочем профиле всегда виден плоский список входов. Строка показывает логин или сервер и последние восемь символов ID проекта. В FFI есть `organization_id`, но снимок Android не передаёт название организации или проекта. Добавить вход из профиля и выбрать активный вход можно. [WorkspaceAccountSettings.kt:89](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceAccountSettings.kt#L89) · [WorkspaceRoot.kt:372](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L372) · [session.rs:14](../../../../crates/workspace-android/src/session.rs#L14)

**Критерий и владелец.** Profile Compose показывает раскрываемые группы по подтверждённой организации и различимые входы внутри группы. Проверить два входа одного origin и третью сессию другой организации, отметку текущего входа и адресный выход. Auth/Core и UniFFI определяют доступные подписи. Счётчик по неактивному входу требует подтверждённого источника Messenger.

### FEAT-03 · P2 · Повторный вход скрывает причину и альтернативные входы

В [Figma 17836:7362](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=17836-7362) истёкшая сессия объясняется на форме с названием организации и списком альтернативных входов. Android по нажатию на строку `REAUTHENTICATION_REQUIRED` открывает общую форму пароля, передаёт origin как название и показывает исходный список только после возврата. Адресная команда повторного входа уже есть. [WorkspaceRoot.kt:184](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L184) · [WorkspaceRoot.kt:298](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L298) · [WorkspaceAuthScreens.kt:109](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceAuthScreens.kt#L109)

**Критерий и владелец.** Auth Compose объясняет, какой вход требует подтверждения, и даёт сразу выбрать другой готовый вход или добавить вход. Проверить возврат и сохранение контекста. Отображаемое название зависит от FEAT-02.

### FEAT-04 · P3 · Восстановление пароля ждёт решения по объёму

В [Figma 12052:42935](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-42935) есть «Не помню пароль», а у ветки сброса стоит пометка «Не делать» `12589:35154`. Android показывает пароль, вход и возврат. Отсутствие сброса не блокирует согласованную приёмку AND-AUTH. [WorkspaceAuthScreens.kt:116](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceAuthScreens.kt#L116) · [Оговорка в карте Figma](../design.md#карта-мобильных-макетов)

**Критерий и владелец.** Продукт и Auth/IAM подтверждают, нужна ли ветка и куда ведёт действие. Если включена, из формы входа доступен согласованный путь восстановления с возвратом в ту же организацию.

### FEAT-05 · P2 · Подтверждённый профиль не используется в нижней панели

В [Figma 13591:36656](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=13591-36656) профиль показан аватаром. Рабочий Compose загружает аватар для страницы профиля, но `ConnectedWorkspaceShell` создаёт состояние панели без передачи `profile`. Вкладка всегда получает пустой `WorkspaceProfileIcon` и показывает запасной знак. [WorkspaceRoot.kt:250](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L250) · [ConnectedWorkspaceShell.kt:95](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/ConnectedWorkspaceShell.kt#L95) · [WorkspaceShell.kt:65](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/WorkspaceShell.kt#L65) · [WorkspaceShell.kt:175](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/WorkspaceShell.kt#L175)

**Критерий и владелец.** Shell/Profile Compose использует аватар либо инициалы активного входа, обновляет их после правки и убирает старое изображение при переключении A → B → A. Источник профиля уже есть.

### FEAT-06 · P2 · Общие настройки и личная информация представлены частично

[Профиль 17112:39340](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=17112-39340) ведёт к личной информации, языку, звуку, автовыходу, версии и диагностике. [Личная информация 17112:38935](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=17112-38935) различает доступные реквизиты. В Android работают правки имени, аватара, статуса, внешний вид, очистка медиа и системные настройки уведомлений. Перечисленных отдельных экранов и сведений нет. В iOS есть обработка автовыхода по неактивности. Светлый каталог `19426:1929` и выбор сборки в `17112:39798` относятся к отдельным согласуемым срезам. [WorkspaceRoot.kt:256](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L256) · [WorkspaceSessionRoot.swift:262](../../../../ios/Workspace/Workspace/WorkspaceSessionRoot.swift#L262) · [План профиля](../features.md#and-profile)

**Критерий и владелец.** Profile Compose открывает согласованные настройки и показывает подтверждённые реквизиты. Directory/IAM определяют поля роли, команды и часового пояса, Auth/Core — общие правила автовыхода, Android — системные настройки и выпуск. Для параметров без подтверждённых данных сначала согласовать контракт.

## Чаты

### FEAT-07 · P1 · В теме канала невозможно различить авторов входящих сообщений

[Figma 12052:42070](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-42070) показывает подпись автора `12052:42176`, аватар и группы сообщений одного человека. В живом Android-маппинге `sender = null` для каждой строки, хотя FFI переносит `author_id` и признак своего сообщения. Бабл умеет показать только переданную подпись, путь загрузки аватара в историю отсутствует. iOS показывает автора, аватар и группирует соседние сообщения. [ConnectedChatConversation.kt:448](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L448) · [ChatConversationScreen.kt:458](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L458) · [chat_conversation.rs:424](../../../../crates/workspace-android/src/chat_conversation.rs#L424) · [WorkspaceHistoryScreen.swift:1233](../../../../ios/Workspace/Workspace/Messenger/WorkspaceHistoryScreen.swift#L1233) · [WorkspaceHistoryScreen.swift:1498](../../../../ios/Workspace/Workspace/Messenger/WorkspaceHistoryScreen.swift#L1498)

**Критерий и владелец.** Messenger/Directory → UniFFI → Compose показывает двух разных авторов в одной теме, группирует только соседние сообщения одного автора и корректно показывает неизвестного автора. Имена и аватары читаются в текущем рабочем контексте. Core уже даёт ID автора, нужен доступ к подтверждённой подписи из справочника.

### FEAT-08 · P2 · Длинная история открывается без разделителей дат

[Figma 12052:42070 → 13796:10750](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=13796-10750) показывает отдельный день в истории. Compose умеет отрисовать `DateDivider`, но живой маппинг создаёт только сообщения, а время форматирует без даты. При переходе между днями и после загрузки страницы пользователь видит только время. [ChatConversationScreen.kt:90](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L90) · [ChatConversationScreen.kt:378](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L378) · [ConnectedChatConversation.kt:446](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L446)

**Критерий и владелец.** Chat Compose формирует разделители по уже доступному серверному времени в часовой зоне экрана. На стыке страниц нет дубликатов, позиция первого непрочитанного и дописывание свежего сообщения сохраняются.

### FEAT-09 · P2 · Композер не предлагает подтверждённое @-упоминание

Референс — рабочий iOS-композер с подбором участников. Android открывает ввод, форматирование выделения, вложения, стикеры и опросы. После `@` пользователь может набрать обычный текст, но выбрать человека и вставить структурированное упоминание нельзя. В iOS кандидаты привязаны к текущей теме, а маркер строится общим представлением ссылки. [ChatConversationScreen.kt:609](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L609) · [WorkspaceTextComposer.swift:227](../../../../ios/Workspace/Workspace/Messenger/WorkspaceTextComposer.swift#L227) · [direct_chat.rs:296](../../../../crates/workspace-ios/src/direct_chat.rs#L296) · [lib.rs:157](../../../../crates/workspace-ios/src/lib.rs#L157)

**Критерий и владелец.** Messenger/Directory и Android UniFFI дают подбор текущей области и существующее представление упоминания, Compose заменяет только диапазон запроса у курсора. Выбор человека создаёт распознаваемое упоминание для другого клиента. Смена темы закрывает прежние подсказки.

### FEAT-10 · P2 · Цитата обрезается и не открывает исходное сообщение

В Android подпись цитаты ограничена одной строкой, цитата — двумя. Карточка не имеет своего действия, а Kotlin-проекция переносит только подпись и фрагмент. Android FFI уже вычисляет ID подтверждённой цитаты, iOS открывает позицию её оригинала отдельной командой. [ChatConversationScreen.kt:84](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L84) · [ChatConversationScreen.kt:475](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L475) · [ConnectedChatConversation.kt:454](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L454) · [quotes.rs:13](../../../../crates/workspace-android/src/chat_conversation/quotes.rs#L13) · [WorkspaceHistoryScreen.swift:696](../../../../ios/Workspace/Workspace/Messenger/WorkspaceHistoryScreen.swift#L696)

**Критерий и владелец.** Messenger/Android UniFFI и Compose открывают подтверждённый оригинал в истории по нажатию на цитату, при необходимости подгружают страницу и показывают недоступность удалённого или закрытого оригинала. Проверка доступа под текущим входом обязательна.

### FEAT-11 · P2 · Меню сообщения не покрывает копирование и выбор нескольких строк

Референс — [iOS, действия и выбор сообщений](../../../../ios/Workspace/Workspace/Messenger/WorkspaceHistoryScreen.swift#L709). Обычное и долгое нажатия Android открывают одно меню. В рабочем пути есть ответ, правка подходящего обычного текста, удаление, реакция, отметка и пересылка одной строки. Копирование текста, копирование подтверждённой ссылки, выбор нескольких строк и выделение фрагмента для цитаты отсутствуют. Для ссылки и правок iOS использует отдельные команды. [ChatConversationScreen.kt:463](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatConversationScreen.kt#L463) · [ConnectedChatConversation.kt:481](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L481) · [history.rs:1583](../../../../crates/workspace-ios/src/history.rs#L1583)

**Критерий и владелец.** Chat Compose и системный буфер обмена покрывают копирование разрешённого текста. Для ссылок, фрагментов и выбора нескольких строк Messenger/Android UniFFI подключают общие операции с доступностью на каждую строку. Неопределённый результат группового действия должен быть видимым и проверяемым.

### FEAT-12 · P2 · Непрочитанные отмечены в каталоге, отдельные списки активности отсутствуют

Compose умеет показывать метку упоминания в строке, это видно на фикстуре. Рабочий ConnectedWorkspaceChat.toUiRow не передаёт метку упоминания и часть данных превью, поэтому наличие метки в рабочем каталоге не подтверждено. Android открывает историю и умеет перейти к первому непрочитанному. Отдельных рабочих маршрутов к упоминаниям, отмеченным сообщениям и черновикам нет. iOS подключает эти источники на корне активной сессии. [ChatCatalogScreen.kt:415](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatCatalogScreen.kt#L415) · [ConnectedWorkspaceChat.kt:272](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedWorkspaceChat.kt#L272) · [ConnectedChatConversation.kt:315](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L315) · [WorkspaceSessionRoot.swift:68](../../../../ios/Workspace/Workspace/WorkspaceSessionRoot.swift#L68)

**Критерий и владелец.** Messenger/Core и Android UniFFI дают источники по текущему владельцу, Compose — входы в списки и переход к конкретной строке или черновику с правильным восстановлением истории.

### FEAT-13 · P2 · Управление каталогом ограничено существующими темами

По [AND-CHAT](../features.md#and-chat) каталог должен учитывать восстановление архивной переписки и общие операции папок. В Android «+» открывает только выбор собеседника. Папку можно выбрать, для существующей темы есть переименование, смена статуса, уведомления и отметка прочтения. Из проверяемых экранов нельзя создать папку или канал, восстановить архивный чат, отредактировать состав папки либо создать тему. Создание канала и операции папок уже есть в Core. [ConnectedWorkspaceChat.kt:268](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedWorkspaceChat.kt#L268) · [ChatTopicCommands.kt:35](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatTopicCommands.kt#L35) · [creation.rs:114](../../../../crates/workspace-core/src/messenger/creation.rs#L114) · [folders.rs:167](../../../../crates/workspace-core/src/messenger/folders.rs#L167)

**Критерий и владелец.** Messenger определяет отдельно возможность и контракт каждой команды, Android UniFFI и Compose дают путь от каталога до подтверждённого результата. Отдельно согласовать создание темы. При смене входа команды предыдущего экрана недоступны.

### FEAT-14 · P2 · Профиль собеседника теряет подтверждённые поля и быстрые действия

[Figma 12052:41262](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-41262) содержит «Написать», «Позвонить», «Поделиться» и реквизиты. Android показывает имя, аватар, наличие статуса, почту и применимые сведения беседы. Кнопок нет. Даже ID собеседника, который передаёт FFI, в карточке не используется. Расширенные поля макета не входят в `ChatDetails`. [ConnectedChatDetails.kt:94](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatDetails.kt#L94) · [details.rs:21](../../../../crates/workspace-android/src/chat_catalog/details.rs#L21) · [sidebar.rs:863](../../../../crates/workspace-core/src/messenger/details/sidebar.rs#L863)

**Критерий и владелец.** Chat/Directory показывает подтверждённые реквизиты и возвращает в личку по «Написать». Ссылка профиля использует операцию Core. Прямой вызов зависит от отдельного контракта Calls. Остальные поля требуют проверки источника Directory/IAM.

### FEAT-15 · P2 · Защищённая переписка даёт только запрос текущего ключа

Android отображает доступную защищённую историю и даёт запросить текущий ключ при состоянии `Locked`. В доступном на iOS маршруте есть отдельный экран запросов, открытие запроса из истории и решение по запросу. Android-история экспортирует только `request_current_key` для этого сценария. [ProtectedChatScreen.kt:76](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ProtectedChatScreen.kt#L76) · [history.rs:326](../../../../crates/workspace-android/src/protected_chat/history.rs#L326) · [WorkspaceHistoryScreen.swift:2130](../../../../ios/Workspace/Workspace/Messenger/WorkspaceHistoryScreen.swift#L2130) · [history.rs:1139](../../../../crates/workspace-ios/src/history.rs#L1139)

**Критерий и владелец.** Messenger protected chat и Android UniFFI подключают предусмотренные общим модулем операции на разрешённых входах. В паре устройств Android показывает входящий запрос и поддерживаемые решения, запрашивающий видит подтверждённый результат.

### FEAT-26 · P2 · После неопределённого результата правки нельзя проверить её из композера

При правке своего сообщения Rust переносит `SendError::Unknown` в `UnknownOutcome`. Compose сохраняет состояние неопределённости, блокирует ввод и повтор, показывает ошибку и оставляет кнопку отмены, которая очищает набранную правку. Отдельной команды проверки исходной строки из этого состояния нет. Это видно по ветвям обработки результата. Фактический обрыв ответа на устройстве требует управляемой фикстуры. [message_actions.rs:464](../../../../crates/workspace-android/src/chat_conversation/message_actions.rs#L464) · [ConnectedChatConversation.kt:343](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L343) · [ConnectedChatConversation.kt:581](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L581) · [ConnectedChatConversation.kt:653](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedChatConversation.kt#L653)

**Критерий и владелец.** Messenger/Core и Android UniFFI сверяют подтверждённое содержимое и редакцию. Chat Compose сохраняет введённый текст до результата проверки и сообщает, применена ли правка, возник ли конфликт или допустим повтор. Проверить обрыв после принятия записи и до него.

## Звонки и файлы

### FEAT-16 · P1 · Входящий звонок и возврат в активный звонок из каталога недоступны

[Figma 12052:39116](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-39116) показывает входящее приглашение, [12052:39313](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-39313) — активную плашку. Android соединяется с LiveKit из подтверждённой темы. При `ON_STOP` комната отзывается, а при уходе из маршрута освобождается. Каталог не является владельцем комнаты и не показывает приглашения или плашку. [ConnectedWorkspaceCalls.kt:162](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedWorkspaceCalls.kt#L162) · [ConnectedWorkspaceChat.kt:262](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ConnectedWorkspaceChat.kt#L262) · [Граница среза](../design.md#звонки-в-теме)

**Критерий и владелец.** Calls/Core и сервер дают адресованное приглашение и состояние комнаты. Android Shell и системная медиасессия предоставляют вход/отклонение и возврат к действующему звонку при согласованном поведении в фоне, с отзывом при выходе из аккаунта. Push зависит от FEAT-24.

### FEAT-17 · P2 · Карточки звонков различаются только временем, управление комнатой минимально

Карточка [12052:42088](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=12052-42088) содержит название, длительность и лица участников. Модель списка передаёт только ID и дату, карточка в истории показывает тип, время и статус. Экран комнаты отображает дорожки и даёт управление микрофоном, камерой и выходом. Явного выбора аудиомаршрута в нём нет. [WorkspaceCallsScreen.kt:48](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/WorkspaceCallsScreen.kt#L48) · [WorkspaceCallsScreen.kt:140](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/WorkspaceCallsScreen.kt#L140) · [WorkspaceCallsScreen.kt:196](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/WorkspaceCallsScreen.kt#L196) · [Договорённость о полях](../design.md#звонки-в-теме)

**Критерий и владелец.** Calls/Core и сервер определяют подтверждённые поля карточки, Android отображает доступные различители. Системный медиапорт даёт согласованный способ выбора выхода, на устройстве подтверждены Bluetooth/динамик, отказ разрешения и возврат в комнату.

### FEAT-18 · P2 · PDF, звук и видео нужно сохранять для просмотра вне приложения

Выбор и сохранение через SAF уже есть. Встроенный просмотр допускает ограниченные по размеру PNG/JPEG/GIF/WebP и простой текст/CSV. Остальные форматы идут в сохранение, встроенного PDF, аудио и видео нет. Внешнему приложению временный отзывный URI не выдаётся. [WorkspaceAttachmentPreviewBody.kt:21](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/WorkspaceAttachmentPreviewBody.kt#L21) · [ChatAttachmentCards.kt:94](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/chat/ChatAttachmentCards.kt#L94) · [WorkspaceDocuments.kt:189](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/shell/WorkspaceDocuments.kt#L189) · [План AND-SYSTEM](../features.md#and-system)

**Критерий и владелец.** Android Files выводит PDF и согласованные медиа из чата или письма по понятному действию. Для временного внешнего доступа Android и Core подтверждают отзыв при выходе и потере прав, включая уже открытый дескриптор. Явное сохранение остаётся отдельной пользовательской операцией.

## Почта

### FEAT-19 · P1 · В письме нельзя открыть ссылку из форматированного тела

Приёмка AND-MAIL предусматривает Android-адаптер открытия ссылок. Живой рендерер удаляет `URLSpan` и выключает `linksClickable`. Локальные CID имеют отдельную загрузку, поддерживаемого запроса внешних изображений после явного согласия нет. iOS открывает проверенные URL отдельно от рендерера и разрешает внешний загрузчик только для выбранного письма. [ConnectedMailRichBody.kt:198](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedMailRichBody.kt#L198) · [ConnectedMailRichBody.kt:252](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedMailRichBody.kt#L252) · [WorkspaceMailReader.swift:280](../../../../ios/Workspace/Workspace/Mail/WorkspaceMailReader.swift#L280) · [WorkspaceMailRemoteImages.swift:187](../../../../ios/Workspace/Workspace/Mail/WorkspaceMailRemoteImages.swift#L187) · [AND-MAIL](../features.md#and-mail)

**Критерий и владелец.** Mail/Core и Android UniFFI передают проверенные ссылки. Android Mail открывает разрешённый адрес системным действием и запрашивает согласие отдельно для внешних изображений конкретного письма. Изображения без согласия не загружаются, доступ отзывается после смены входа.

### FEAT-20 · P2 · Поиск и выбор писем ограничены текущими строками и одним действием за раз

Поиск [18705:39479](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18705-39479) в Android фильтрует уже загруженные sender/subject/preview. Совпадения дальше по ящику требуют ручного «Загрузить ещё», даже когда показано пустое состояние. Под [18705:39271](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18705-39271) Android хранит ровно один ID, второе письмо заменяет первое. Общий контракт списка не содержит поисковой строки. [ConnectedWorkspaceMail.kt:356](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedWorkspaceMail.kt#L356) · [ConnectedWorkspaceMail.kt:385](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedWorkspaceMail.kt#L385) · [WorkspaceMailScreen.kt:195](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/WorkspaceMailScreen.kt#L195) · [mail.rs:121](../../../../crates/workspace-core/src/mail.rs#L121)

**Критерий и владелец.** Android Mail сообщает пользователю границу локального поиска и поддерживает несколько выбранных писем с результатом каждой команды. Полный поиск зависит от подтверждения запроса backend/Core, включая тип фильтрации, курсор и область ящика.

### FEAT-21 · P2 · Чтение отдельного письма не покрывает цепочку и приглашение

В [Figma 18703:37574](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18703-37574) цепочка содержит свёрнутые письма, приглашение с принятием/отклонением и переход в календарь. Android открывает одно письмо по ID, модель Mail Core передаёт детали одного письма. В редакторе доступны адреса, копии, тема, письмо и вложения. Подбор получателей по имени или нику из [18705:45489](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18705-45489) отсутствует. [ConnectedWorkspaceMail.kt:436](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/ConnectedWorkspaceMail.kt#L436) · [WorkspaceMailCompose.kt:86](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/WorkspaceMailCompose.kt#L86) · [mail.rs:175](../../../../crates/workspace-core/src/mail.rs#L175) · [Границы Mail](../features.md#and-mail)

**Критерий и владелец.** Mail/Core и backend определяют идентичность цепочки, её страницы и модель приглашения. Calendar даёт проверенный переход и RSVP. Подбор получателей — отдельный срез Mail/Directory. Compose отображает подтверждённые данные и команды с учётом прав.

### FEAT-22 · P3 · Удаление навсегда и очистка корзины зависят от backend

Переместить письмо в корзину и восстановить его можно. Android не предлагает безвозвратное удаление. В задокументированном backend 3.4.2 предварительная проверка папки и последующий DELETE по UUID не исключают одновременное восстановление письма вторым клиентом. [WorkspaceMailActions.kt:48](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/mail/WorkspaceMailActions.kt#L48) · [Ограничение серверной операции](../implementation.md#просмотр-обычных-вложений-и-создание-папки-на-android)

**Критерий и владелец.** Mail backend обеспечивает атомарное условие текущей папки. Core переносит результат конфликта, Compose включает явное подтверждение и обновление корзины. Проверка двумя клиентами подтверждает, что восстановленное письмо остаётся доступным.

## Календарь

### FEAT-23 · P2 · Карточка и редактор встречи ограничены разовым событием

[Редактор 18698:37125](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18698-37125) показывает режим «Весь день», повтор и место либо ссылку. [Карточка 18698:36951](https://www.figma.com/design/VmfwiIV4fW8gHfU3AhCZGZ/Exordos-Core--Copy-?node-id=18698-36951) предусматривает ссылку встречи и удаление. Live Compose передаёт дату, организатора, участников, описание и место, показывает название только из списка записываемых календарей и не передаёт аргумент удаления. Полей серии и отдельной ссылки в Android FFI нет. В журнале описан DELETE разового события на сервере, но Core не умеет отличить разовое событие от экземпляра серии. [WorkspaceCalendarEditor.kt:115](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/WorkspaceCalendarEditor.kt#L115) · [ConnectedWorkspaceCalendar.kt:283](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/ConnectedWorkspaceCalendar.kt#L283) · [calendar.rs:18](../../../../crates/workspace-android/src/calendar.rs#L18) · [Границы календаря Android](../implementation.md#and-cal-на-android)

**Критерий и владелец.** Calendar/Core и backend подтверждают модели серии, целого дня, ссылки, права и семантику удаления. Android UniFFI/Compose показывает название доступного для чтения календаря, доступный переход по ссылке и точный результат изменения или удаления. Чтение каталога есть в Core, его следует использовать для подписи независимо от признака записи. [CalendarClient::calendar_catalog](../../../../crates/workspace-core/src/calendar.rs#L211)

### FEAT-27 · P2 · При сбое получения прав календарь скрывает действия без объяснения и повтора

При входе в календарь загрузка списка записываемых календарей начинается с пустого списка. Ошибка `SectionWriteException` подавляется. Из этого же списка определяется доступность «Создать событие», «Редактировать» и «Перенести». При временной ошибке отдельного запроса повестка может открыться, а эти действия исчезнут на текущем экране так же, как при отсутствии прав. [ConnectedWorkspaceCalendar.kt:58](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/ConnectedWorkspaceCalendar.kt#L58) · [ConnectedWorkspaceCalendar.kt:107](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/ConnectedWorkspaceCalendar.kt#L107) · [ConnectedWorkspaceCalendar.kt:127](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/ConnectedWorkspaceCalendar.kt#L127) · [ConnectedWorkspaceCalendar.kt:265](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/calendar/ConnectedWorkspaceCalendar.kt#L265)

**Критерий и владелец.** Calendar Compose отличает загрузку, временный сбой и подтверждённое отсутствие доступных для записи календарей. Повтор обновляет права в текущем маршруте. UniFFI уже возвращает тип ошибки. Проверить отдельно успешное чтение повестки и сетевой сбой поиска записываемых календарей.

## Системные действия

### FEAT-24 · P1 · Разрешение Android на уведомления не включает боевую доставку

Пользователь может создать канал, выдать разрешение и открыть системные настройки. Экран явно сообщает о недоступном транспорте. Локальный intent обрабатывается, но обычная сборка не подключает Firebase SDK, регистрацию токена и получение сообщений. Rust-обвязка жизненного цикла хранит отзыв и повтор, включая `ProviderUnavailable`. [WorkspaceNotificationSettings.kt:75](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/notifications/WorkspaceNotificationSettings.kt#L75) · [push.rs:74](../../../../crates/workspace-android/src/profile/push.rs#L74) · [Жизненный цикл уведомлений](../implementation.md#жизненный-цикл-уведомлений-android)

**Критерий и владелец.** Android System, Core Push и сервер уведомлений согласуют регистрацию и формат адреса FCM. Для штатной сборки подтверждены доставка и переход из фона и после завершения процесса, смена владельца, отказ разрешения и снятие регистрации.

### FEAT-25 · P2 · Объектные ссылки ведут только в тему, видимый отказ отсутствует вне профиля

Манифест и Activity поддерживают `ew://open`. FFI подтверждает тему и владельца, а Android передаёт оболочке только пару stream/topic. HTTPS App Links, маршруты к конкретному сообщению, письму или встрече не подключены. Если действующая сессия не разрешила цель, root записывает ошибку в состояние, передаваемое странице профиля. При открытом каталоге или почте пользователь может остаться на том же экране без сообщения. [AndroidManifest.xml:29](../../../../android/Workspace/app/src/main/AndroidManifest.xml#L29) · [WorkspaceProfileViewModel.kt:55](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceProfileViewModel.kt#L55) · [incoming_links.rs:37](../../../../crates/workspace-android/src/incoming_links.rs#L37) · [WorkspaceRoot.kt:205](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L205) · [WorkspaceRoot.kt:249](../../../../android/Workspace/app/src/main/java/com/exordos/workspace/android/auth/WorkspaceRoot.kt#L249)

**Критерий и владелец.** Shell Compose сообщает о недоступной цели рядом с текущим экраном. Android System подключает проверенные App Links после настройки домена и подписи. Core с владельцами Chat, Mail и Calendar добавляет только подтверждённые типы целей. Проверяются холодный и тёплый запуск, активный редактор и неразрешимая цель.

## Приёмка на стенде

Эти сценарии подключены в точках входа Android. Следующие результаты нельзя вывести из чтения кода и записей об управляемых фикстурах.

| Направление | Что проверить | Кто подготавливает условия |
| --- | --- | --- |
| Auth и профиль | Живое обнаружение организации, вход с настоящим OTP, проект, холодное восстановление, A → B → A, адресный выход, редактирование своих данных и смена аватара. | Auth/IAM, Directory и Android QA, два аккаунта и второй origin либо управляемая организация. |
| Chat и обычные файлы | Два клиента видят WSS-доставку, непрочитанные, ответы, реакции, пересылку, опрос и повтор без дубликата. Отдельно загрузка, просмотр, SAF и смена входа во время чтения файла. | Messenger/Core и Android QA, тема и личка с двумя участниками. |
| Защищённый чат | Запрос текущего ключа, появление доступной истории и отправка с двух устройств по согласованному для этой ревизии сценарию. | Messenger protected chat и Android QA, два устройства и разрешённая тема. |
| Звонки | Создание и присоединение из темы, подключение двух клиентов, микрофон, камера, отказ разрешений, переподключение и завершение на физическом устройстве. | Calls, LiveKit и Android QA. |
| Почта | Подключить два реальных ящика IMAP/SMTP, сверить статусы, получить и отправить письмо, ответить, восстановить из корзины и проверить исходящие после неопределённого ответа. | Mail backend и Android QA, внешние серверы и аккаунты. |
| Календарь | Личный календарь, создание и перенос, ограничения прав, изменение участников, конфликт правки и диапазоны часовых поясов. | Calendar backend и Android QA, два аккаунта. |
| Системная интеграция | Возврат из фона и смерть процесса, отложенная ссылка, SAF с разными провайдерами и установка подписанной сборки. Боевой FCM проверяется после FEAT-24. | Android QA, инфраструктура уведомлений и выпуска. |
