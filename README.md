<p align="center"><img src="crates/workspace-desktop/assets/branding/app-icon-256.png" width="96" height="96" alt="Логотип Exordos Workspace"></p>

<h1 align="center">Exordos Workspace</h1>

<p align="center"><strong>Рабочие чаты, почта и календарь в одном приложении для команды.</strong></p>

<p align="center">
  <a href="https://github.com/exordos/workspace-desktop/releases/latest">Скачать Desktop</a> ·
  <a href="#ios">Посмотреть iOS</a>
</p>

## Desktop

**macOS · Windows · Linux**

Обсуждайте задачи в каналах, работайте с почтой и смотрите расписание на день, неделю или месяц.

### Мессенджер

Папки, каналы и темы помогают держать обсуждения по проектам под рукой.

![Открытый чат Workspace Desktop на экране MacBook](docs/screenshots/desktop-showcase.webp)

### Календарь

Открывайте детали встреч прямо из расписания.

![Недельный календарь Workspace Desktop на экране MacBook](docs/screenshots/desktop-calendar-showcase.webp)

## iOS

**В разработке.** Переключайтесь между чатами, входящими и повесткой дня с нижней панели.

### Мессенджер

![Переписка, список чатов и темы канала Workspace на iPhone](docs/screenshots/ios-showcase.webp)

[Список чатов](docs/screenshots/ios-chats.webp) · [Переписка](docs/screenshots/ios-conversation.webp) · [Темы канала](docs/screenshots/ios-channel.webp)

### Календарь и почта

![Карточка встречи, повестка дня и входящие письма Workspace на iPhone](docs/screenshots/ios-calendar-mail-showcase.webp)

[Запуск в симуляторе](docs/plans/ios/implementation.md#как-запускать-проверки-при-разработке)

## Разработка

Desktop использует GPUI, iOS — SwiftUI. Авторизация и синхронизация работают через общее ядро на Rust.

[Архитектура](docs/plans/workspace-desktop-architecture.md) · [Дорожная карта Desktop](docs/plans/workspace-desktop-roadmap.md) · [План iOS](docs/plans/ios/README.md)

Проверка нативных звонков на macOS — [инструкция для разработчика](docs/agents/workspace-livekit-macos.md).
