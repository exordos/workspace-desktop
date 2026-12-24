# Оболочка и маршруты

[Переключение аккаунтов и работа в фоне](../../modules/shell-platform.md#переключение-аккаунтов)

[План уведомлений внутри окна](window-notifications.md)

[Общие модули](index.md) · [Навигация мессенджера](../messenger/navigation.md) · [Интеграция с ОС](platform.md)

| ID | Функция | Сценарий и границы | Основание | Арх. | Проект | Код |
| --- | --- | --- | --- | --- | --- | --- |
| <a id="shell-001"></a>SHELL-001 | Навигация между разделами | Открывать доступные разделы из верхней панели и показывать активный раздел. Состояние отображаемого контекста принадлежит окну. | Референс · [верхняя панель](../../../../../workspace_ui/packages/web/src/widgets/top-bar/top-bar.lib.ts) | [✓](../../workspace-desktop-architecture.md#модули-и-ответственность) | □ | □ |
| <a id="shell-002"></a>SHELL-002 | Возврат в мессенджер | При повторном открытии раздела восстановить последний доступный маршрут мессенджера выбранного контекста. | Референс · [последний маршрут](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-last-messenger-route.hook.ts) | □ | □ | □ |
| <a id="shell-003"></a>SHELL-003 | Аккаунт и сводка в верхней панели | Показать активный аккаунт и сводки непрочитанного по доступным аккаунтам. Выбор меняет видимый контекст. | Референс · [переключатель](../../../../../workspace_ui/packages/web/src/widgets/top-bar/top-bar-workspace-session-switcher.ui.tsx) · [сводки](../../../../../workspace_ui/packages/web/src/widgets/top-bar/top-bar-workspace-session-unread.lib.ts) | [✓](../../workspace-desktop-architecture.md#путь-события) | □ | □ |
| <a id="shell-004"></a>SHELL-004 | Панели и компоновка окна | Показать список чатов, активный экран и правую панель, менять ширину сайдбара, сбрасывать контекстную панель при смене владельца. | Референс · [компоновка](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-main-workspace.ui.tsx) · [размер сайдбара](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-sidebar-width.lib.ts) · [сброс панели](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-reset-right-drawer-on-owner-change.hook.ts) · [перенос регулировки](../../roadmap/gpui-ui-parity-sidebar-resize.md) | □ | □ | □ |
| <a id="shell-005"></a>SHELL-005 | Внутренние и внешние ссылки | Принять ссылку на профиль или объект Workspace, определить контекст и открыть цель после проверки доступа. Системный приём ссылок описан в [интеграции с ОС](platform.md). | Референс · [маршруты](../../../../../workspace_ui/packages/web/src/app/app-route-definitions.tsx) · [обработка ссылок Electron](../../../../../workspace_ui/packages/electron/src/deeplink-route.lib.ts) | □ | □ | □ |
| <a id="shell-006"></a>SHELL-006 | Состояние соединения и загрузки | Показать инициализацию, недоступную сеть или сервис и предложить повтор, когда он поддерживается. | Референс · [баннер соединения](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-connection-banner.ui.tsx) · [ошибка загрузки](../../../../../workspace_ui/packages/web/src/widgets/layout/layout-bootstrap-error-banner.ui.tsx) | □ | □ | □ |
