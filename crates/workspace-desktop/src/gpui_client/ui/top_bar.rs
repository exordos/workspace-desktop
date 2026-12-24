//! Рисует постоянную шапку и меню аккаунтов в окне GPUI.
//! Подсветка, фокус и прокрутка принадлежат меню. Выбранный вход сообщает оболочка.

use std::sync::Arc;

use gpui::{
    App, Context, Deferred, Div, EventEmitter, FocusHandle, ImageSource, RenderImage, Resource,
    ScrollHandle, SharedString, Stateful, Window, anchored, deferred, div, img, point, prelude::*,
    px,
};
use workspace_core::directory::{ProfilePresence, UserProfile};

use super::{
    Avatar, AvatarPresence, BadgeTone, Button, ButtonAppearance, Icon, PANEL_RADIUS, Palette,
    TextRole,
    controls::activate,
    icons::ORGANIZATION_LOGO,
    label,
    popup::{
        HoverMenu, HoverRegion, MenuInput, bind_menu_keys, menu_layer, menu_navigation,
        menu_surface, popup_layer, tooltip,
    },
    theme::{ellipsized_label, label_width},
    unread_badge,
};
use crate::gpui_client::{contracts::AccountSession, platform_window::header::WindowHeader};

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

const SECTION_SIZE: f32 = 48.;
const SECTION_GAP: f32 = 12.;
const SECTION_ICON_SIZE: f32 = 32.;
const QUICK_SIZE: f32 = 40.;
const TRIGGER_SIZE: f32 = 32.;
const GAP: f32 = 6.;
const OVERFLOW_SIZE: f32 = 34.;
const START_INSET: f32 = 28.;
const END_INSET: f32 = 12.;
const NOTIFICATION_WIDTH: f32 = 360.;

/// Одно уведомление, которое оболочка передаёт в верхнюю панель.
#[derive(Clone, PartialEq)]
pub struct TopBarNotification {
    pub id: SharedString,           // Стабильный идентификатор строки и действия.
    pub icon: Icon,                 // Иконка раздела, которому принадлежит уведомление.
    pub title: SharedString,        // Короткое название причины уведомления.
    pub description: SharedString,  // Пояснение к требуемому действию.
    pub action_label: SharedString, // Подпись кнопки действия.
    pub action_disabled: bool,      // Действие уже нельзя выполнить.
}

/// Сообщает оболочке об активации действия в уведомлении.
#[derive(Clone, PartialEq)]
pub struct TopBarNotificationAction(pub SharedString); // Идентификатор уведомления.

/// Строка аккаунта, подготовленная оболочкой для отображения.
pub struct TopBarAccount {
    pub session: AccountSession, // Вход, который выберет оболочка при нажатии.
    pub label: SharedString,     // Логин или резервная подпись аккаунта.
    pub detail: SharedString,    // Сервер и проект.
    pub status: Option<SharedString>, // Причина недоступности, если вход пока не готов.
    pub selected: bool,          // Этот вход сейчас открыт в окне.
    pub unread: Option<u32>,     // Подтверждённый счётчик, None до первого ответа.
}

/// Пользователь попросил открыть конкретный вход.
pub struct TopBarSelection(pub AccountSession); // Вход, видимый на момент действия.

/// Раздел, который открывает кнопка верхней панели.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TopBarSection {
    #[default]
    Chats, // Мессенджер с текущим разговором.
    Calendar, // Календарь.
    Mail,     // Почта.
    Contacts, // Контакты.
    Calls,    // Звонки.
}

impl TopBarSection {
    const ALL: [Self; 5] = [
        Self::Chats,
        Self::Calendar,
        Self::Mail,
        Self::Contacts,
        Self::Calls,
    ];

    /// Даёт подпись для текущего языка интерфейса.
    pub(in crate::gpui_client) fn localized_title(self, app: &App) -> &'static str {
        let locale = crate::gpui_client::preferences::Preferences::read(app).language;
        locale.tr(match self {
            Self::Chats => "desktop.nav.chats",
            Self::Calendar => "nav.calendar",
            Self::Mail => "nav.mail",
            Self::Contacts => "desktop.nav.contacts",
            Self::Calls => "nav.calls",
        })
    }

    /// Часть идентификатора кнопки и страницы раздела.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Calendar => "calendar",
            Self::Mail => "mail",
            Self::Contacts => "contacts",
            Self::Calls => "calls",
        }
    }

    /// Выбирает иконку раздела из набора Workspace.
    fn icon(self) -> Icon {
        match self {
            Self::Chats => Icon::ChatBubble,
            Self::Calendar => Icon::Calendar,
            Self::Mail => Icon::Envelope,
            Self::Contacts => Icon::Group,
            Self::Calls => Icon::Phone,
        }
    }
}

/// Действие шапки, которое открывает отдельный экран.
pub enum TopBarAction {
    AddAccount,                 // Начать вход в ещё один аккаунт.
    OpenProfile,                // Открыть панель выбранного аккаунта.
    OpenSection(TopBarSection), // Открыть указанный раздел текущего аккаунта.
}

/// Строка, на которой остановилась клавиатурная навигация.
#[derive(Clone, PartialEq)]
enum MenuRow {
    Account(AccountSession), // Существующий вход.
    AddAccount,              // Последняя строка под списком входов.
}

/// Самостоятельный компонент верхней панели; меню живёт вместе с окном.
pub struct TopBar {
    section: TopBarSection,       // Выбранный раздел из состояния окна.
    recovery_required: bool,      // Выбранный аккаунт просрочен. Доступен выбор аккаунтов.
    mail_preview: bool,           // В галерее почты видны три раздела из макета.
    mail_unread: Option<u64>,     // Подтверждённая сводка почты выбранного входа.
    accounts: Vec<TopBarAccount>, // Последний снимок из оболочки.
    quick_focus: Vec<(AccountSession, FocusHandle)>, // Фокус быстрых кнопок закреплён за входом.
    trigger_focus: FocusHandle,   // Сюда возвращается фокус после закрытия меню.
    profile_focus: FocusHandle,   // Кнопка профиля и точка возврата из панели.
    profile_avatar: Option<(AccountSession, Arc<RenderImage>)>, // Готовое фото входа, переданное окном.
    profile_details: Option<(AccountSession, UserProfile)>,     // Имя и статус выбранного входа.
    menu_focus: FocusHandle, // Одна точка клавиатурного ввода для всего меню.
    menu_scroll: ScrollHandle, // Удерживает активную строку в видимой части меню.
    highlight: Option<MenuRow>, // Подсвеченная строка. None означает закрытое меню.
    notifications: Vec<TopBarNotification>, // Актуальные уведомления выбранного аккаунта.
    notifications_menu: HoverMenu, // Предпросмотр и закрепление списка уведомлений.
    notification_highlight: usize, // Строка для клавиатурной активации.
    notification_highlight_id: Option<SharedString>, // ID выбранной строки для стабильности при перестановке.
    notifications_focus: FocusHandle,                // Кнопка колокольчика и точка возврата фокуса.
}

impl EventEmitter<TopBarSelection> for TopBar {}
impl EventEmitter<TopBarAction> for TopBar {}
impl EventEmitter<TopBarNotificationAction> for TopBar {}

impl TopBar {
    /// Высота панели разделов в логических пикселях.
    pub(in crate::gpui_client) const HEIGHT: f32 = 77.;

    /// Создаёт закрытое меню и независимые точки фокуса.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            section: TopBarSection::default(),
            recovery_required: false,
            mail_preview: false,
            mail_unread: None,
            accounts: Vec::new(),
            quick_focus: Vec::new(),
            trigger_focus: cx.focus_handle(),
            profile_focus: cx.focus_handle(),
            profile_avatar: None,
            profile_details: None,
            menu_focus: cx.focus_handle(),
            menu_scroll: ScrollHandle::new(),
            highlight: None,
            notifications: Vec::new(),
            notifications_menu: HoverMenu::default(),
            notification_highlight: 0,
            notification_highlight_id: None,
            notifications_focus: cx.focus_handle(),
        }
    }

    /// Ограничивает разделы панели сценой галереи почты.
    pub(in crate::gpui_client) fn use_mail_preview_sections(&mut self) {
        self.mail_preview = true;
    }

    /// Подменяет инициалы готовым изображением указанного входа.
    pub(in crate::gpui_client) fn set_profile_avatar(
        &mut self,
        avatar: Option<(AccountSession, Arc<RenderImage>)>,
        cx: &mut Context<Self>,
    ) {
        if self.profile_avatar != avatar {
            self.profile_avatar = avatar;
            cx.notify();
        }
    }

    /// Показывает сведения только для поколения, которому они принадлежат.
    pub(in crate::gpui_client) fn set_profile_details(
        &mut self,
        details: Option<(AccountSession, UserProfile)>,
        cx: &mut Context<Self>,
    ) {
        if self.profile_details != details {
            self.profile_details = details;
            cx.notify();
        }
    }

    /// Подсвечивает раздел, который показало окно.
    pub(crate) fn set_section(&mut self, section: TopBarSection, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    /// Обновляет счётчик кнопки «Почта» для выбранного входа.
    pub(in crate::gpui_client) fn set_mail_unread(
        &mut self,
        unread: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.mail_unread != unread {
            self.mail_unread = unread;
            cx.notify();
        }
    }

    /// Ограничивает обработку клавиш открытым списком, не меняя обход остальных полей окна.
    pub fn bind_keys(app: &mut App) {
        bind_menu_keys(app);
    }

    /// Сохраняет фокус и подсветку у того же входа при обновлении непрочитанного.
    pub fn set_accounts(&mut self, accounts: Vec<TopBarAccount>, cx: &mut Context<Self>) {
        self.quick_focus
            .retain(|(session, _)| accounts.iter().any(|account| account.session == *session));
        for account in &accounts {
            if !self
                .quick_focus
                .iter()
                .any(|(session, _)| *session == account.session)
            {
                self.quick_focus
                    .push((account.session.clone(), cx.focus_handle()));
            }
        }
        if accounts.is_empty() {
            self.highlight = None;
        } else if let Some(MenuRow::Account(highlight)) = &self.highlight
            && !accounts.iter().any(|account| account.session == *highlight)
        {
            self.highlight = Self::first_account(&accounts);
        }
        self.accounts = accounts;
        cx.notify();
    }

    /// Скрывает кнопки рабочей области до восстановления выбранного аккаунта.
    pub(in crate::gpui_client) fn set_recovery_required(
        &mut self,
        required: bool,
        cx: &mut Context<Self>,
    ) {
        if self.recovery_required != required {
            self.recovery_required = required;
            if required {
                self.notifications_menu.dismiss();
            }
            cx.notify();
        }
    }

    /// Обновляет снимок уведомлений и не перерисовывает панель без изменений.
    pub fn set_notifications(
        &mut self,
        notifications: Vec<TopBarNotification>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.notifications != notifications {
            if notifications.is_empty() {
                self.hide_notifications(window, cx);
            }
            let selected_id = self
                .notification_highlight_id
                .as_ref()
                .filter(|id| notifications.iter().any(|item| &item.id == *id))
                .cloned();
            self.notifications = notifications;
            self.notification_highlight = selected_id
                .as_ref()
                .and_then(|id| self.notifications.iter().position(|item| &item.id == id))
                .unwrap_or(0)
                .min(self.notifications.len().saturating_sub(1));
            self.notification_highlight_id = self
                .notifications
                .get(self.notification_highlight)
                .map(|item| item.id.clone());
            cx.notify();
        }
    }

    /// Закрывает пустой список и переводит фокус с исчезнувшей кнопки или меню.
    fn hide_notifications(&mut self, window: &mut Window, cx: &Context<Self>) {
        if self.notifications_focus.is_focused(window)
            || (self.notifications_menu.is_open() && self.menu_focus.contains_focused(window, cx))
        {
            if !self.recovery_required && self.accounts.iter().any(|account| account.selected) {
                window.focus(&self.profile_focus);
            } else if !self.accounts.is_empty() {
                window.focus(&self.trigger_focus);
            } else {
                window.blur();
            }
        }
        self.notifications_menu.dismiss();
    }

    /// Закрепляет список и переводит фокус в него либо закрывает закреплённый список.
    fn toggle_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notifications.is_empty() {
            return;
        }
        if self.highlight.is_some() {
            self.highlight = None;
        }
        self.notifications_menu.toggle_pin();
        if self.notifications_menu.is_pinned() {
            if self.notification_highlight_id.is_none() {
                self.notification_highlight_id =
                    self.notifications.first().map(|item| item.id.clone());
            }
            window.focus(&self.menu_focus);
        } else {
            window.focus(&self.notifications_focus);
        }
        cx.notify();
    }

    /// Закрывает список и возвращает фокус колокольчику.
    fn dismiss_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notifications_menu.dismiss();
        window.focus(&self.notifications_focus);
        cx.notify();
    }

    /// Перемещает выбор по строкам или передаёт действие оболочке.
    fn notification_input(
        &mut self,
        input: MenuInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match input {
            MenuInput::Previous if !self.notifications.is_empty() => {
                self.notification_highlight = self.notification_highlight.saturating_sub(1);
                self.notification_highlight_id = self
                    .notifications
                    .get(self.notification_highlight)
                    .map(|item| item.id.clone());
                cx.notify();
            }
            MenuInput::Next if !self.notifications.is_empty() => {
                self.notification_highlight =
                    (self.notification_highlight + 1).min(self.notifications.len() - 1);
                self.notification_highlight_id = self
                    .notifications
                    .get(self.notification_highlight)
                    .map(|item| item.id.clone());
                cx.notify();
            }
            MenuInput::First if !self.notifications.is_empty() => {
                self.notification_highlight = 0;
                self.notification_highlight_id =
                    self.notifications.first().map(|item| item.id.clone());
                cx.notify();
            }
            MenuInput::Last if !self.notifications.is_empty() => {
                self.notification_highlight = self.notifications.len() - 1;
                self.notification_highlight_id =
                    self.notifications.last().map(|item| item.id.clone());
                cx.notify();
            }
            MenuInput::Select => self.activate_highlighted_notification(cx),
            MenuInput::Close => self.dismiss_notifications(window, cx),
            _ => {}
        }
    }

    /// Передаёт оболочке действие выбранной строки, если оно доступно.
    fn activate_highlighted_notification(&mut self, cx: &mut Context<Self>) {
        let Some(notification) = self
            .notification_highlight_id
            .as_ref()
            .and_then(|id| self.notifications.iter().find(|item| &item.id == id))
        else {
            return;
        };
        if notification.action_disabled {
            return;
        }
        let id = notification.id.clone();
        cx.emit(TopBarNotificationAction(id));
        cx.notify();
    }

    /// Показывает колокольчик, пока в списке есть хотя бы одна запись.
    fn notifications_trigger(&self, palette: Palette, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if self.notifications.is_empty() {
            return None;
        }
        let target = cx.entity().downgrade();
        let mut button = Button::new("workspace-notifications-trigger", "");
        button.icon = Some(Icon::Bell);
        button.appearance = ButtonAppearance::Ghost;
        Some(
            button
                .render_with_icon_size(
                    palette,
                    Some(&self.notifications_focus),
                    px(30.),
                    move |window, app| {
                        let _ =
                            target.update(app, |view, cx| view.toggle_notifications(window, cx));
                    },
                )
                .size(px(36.))
                .px_0()
                .relative()
                .flex_none()
                .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                    if view.highlight.is_none() && !view.notifications.is_empty() {
                        HoverMenu::hover_changed(
                            view,
                            cx,
                            |view| &mut view.notifications_menu,
                            HoverRegion::Trigger,
                            *hovered,
                        );
                    }
                }))
                .children(
                    unread_badge(palette, self.notifications.len() as u64, BadgeTone::Accent).map(
                        |badge| {
                            div()
                                .id("workspace-notifications-count")
                                .debug_selector(|| "workspace-notifications-count".into())
                                .absolute()
                                .top(px(-5.))
                                .right(px(-5.))
                                .child(badge)
                        },
                    ),
                )
                .tooltip(move |_, app| {
                    let locale = crate::gpui_client::preferences::Preferences::read(app).language;
                    tooltip(palette, locale.tr("notificationInbox.title").into(), app)
                })
                .debug_selector(|| "workspace-notifications-trigger".into()),
        )
    }

    /// Рисует список уведомлений без дополнительной шапки.
    fn notification_surface(
        &self,
        palette: Palette,
        viewport: gpui::Size<gpui::Pixels>,
        max_height: gpui::Pixels,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        menu_surface(
            "workspace-notifications-popover",
            palette,
            viewport,
            px(NOTIFICATION_WIDTH),
            max_height,
        )
        .overflow_y_scroll()
        .map(|surface| {
            if self.notifications_menu.is_pinned() {
                menu_navigation(surface, &self.menu_focus, cx, Self::notification_input)
            } else {
                surface.track_focus(&self.menu_focus)
            }
        })
        .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
            HoverMenu::hover_changed(
                view,
                cx,
                |view| &mut view.notifications_menu,
                HoverRegion::Surface,
                *hovered,
            );
        }))
        .debug_selector(|| "workspace-notifications-popover".into())
        .children(self.notifications.iter().enumerate().map(|(index, item)| {
            let highlighted = self.notifications_menu.is_pinned()
                && palette.keyboard_focus_visible()
                && self.notification_highlight == index;
            let id = item.id.clone();
            let row_selector = id.clone();
            let action_selector = id.clone();
            let action_id = id.clone();
            let target = cx.entity().downgrade();
            let mut action = Button::new(
                SharedString::from(format!("workspace-notification-action-{id}")),
                item.action_label.clone(),
            );
            action.disabled = item.action_disabled;
            div()
                .id(SharedString::from(format!(
                    "workspace-notification-row-{id}"
                )))
                .debug_selector(move || format!("workspace-notification-row-{row_selector}"))
                .w_full()
                .flex_none()
                .flex()
                .items_start()
                .gap_2()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(if highlighted {
                    palette.accent
                } else {
                    gpui::transparent_black()
                })
                .when(highlighted, |row| row.bg(palette.card_selected))
                .child(item.icon.element(px(20.), palette.icon))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(label(palette, TextRole::Label, item.title.clone()))
                        .child(label(palette, TextRole::Caption, item.description.clone()))
                        .child(
                            action
                                .render(palette, None, move |_window, app| {
                                    let _ = target.update(app, |view, cx| {
                                        // Снимок мог обновиться после отрисовки кнопки.
                                        let Some(current_index) = view
                                            .notifications
                                            .iter()
                                            .position(|current| current.id == action_id)
                                        else {
                                            return;
                                        };
                                        view.notification_highlight = current_index;
                                        view.notification_highlight_id = Some(action_id.clone());
                                        view.activate_highlighted_notification(cx);
                                    });
                                })
                                .debug_selector(move || {
                                    format!("workspace-notification-action-{action_selector}")
                                }),
                        ),
                )
        }))
    }

    /// Размещает всплывающий список под правой частью верхней панели.
    fn notifications_layer(
        &self,
        viewport: gpui::Size<gpui::Pixels>,
        anchor: gpui::Point<gpui::Pixels>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> impl IntoIterator<Item = Deferred> {
        let backdrop = self.notifications_menu.is_pinned().then(|| {
            let backdrop = div()
                .id("workspace-notifications-backdrop")
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_click(
                    cx.listener(|view, _, window, cx| view.dismiss_notifications(window, cx)),
                );
            deferred(anchored().position(point(px(0.), px(0.))).child(backdrop)).with_priority(1)
        });
        let surface = self.notification_surface(
            palette,
            viewport,
            (viewport.height - anchor.y - px(4.)).max(px(0.)),
            cx,
        );
        backdrop.into_iter().chain([popup_layer(anchor, surface)])
    }

    /// Возвращает состояние меню тесту, не полагаясь на геометрию прошлых кадров GPUI.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn menu_is_open(&self) -> bool {
        self.highlight.is_some()
    }

    /// Подтверждает тесту, что меню оставило клавиатурный фокус у себя.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn menu_has_focus(&self, window: &Window) -> bool {
        self.menu_focus.is_focused(window)
    }

    /// Находит вход, с которого следует начать обход меню.
    fn first_account(accounts: &[TopBarAccount]) -> Option<MenuRow> {
        accounts
            .iter()
            .find(|account| account.selected)
            .or_else(|| accounts.first())
            .map(|account| MenuRow::Account(account.session.clone()))
    }

    /// Открывает список и передаёт ему фокус или закрывает уже открытый список.
    fn toggle_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.highlight.is_some() {
            self.dismiss_menu(window, cx);
            return;
        }
        self.notifications_menu.dismiss();
        self.highlight = Self::first_account(&self.accounts);
        if let Some(index) = self.highlight_index() {
            self.menu_scroll.scroll_to_item(index);
            window.focus(&self.menu_focus);
            cx.notify();
        }
    }

    /// Закрывает меню и возвращает фокус кнопке раскрытия.
    fn dismiss_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.highlight = None;
        self.focus_account_menu(window);
        cx.notify();
    }

    /// Возвращает фокус к закрытому меню аккаунтов.
    pub(crate) fn focus_account_menu(&self, window: &mut Window) {
        window.focus(&self.trigger_focus);
    }

    /// Даёт правой панели точку возврата к кнопке профиля.
    pub(crate) fn profile_focus(&self) -> FocusHandle {
        self.profile_focus.clone()
    }

    /// Даёт клавиатурному обходу видимую точку входа в шапку.
    pub(in crate::gpui_client) fn workspace_focus(&self) -> FocusHandle {
        if self.recovery_required {
            self.trigger_focus.clone()
        } else {
            self.profile_focus()
        }
    }

    /// Находит подсвеченную строку, включая действие под списком входов.
    fn highlight_index(&self) -> Option<usize> {
        match self.highlight.as_ref()? {
            MenuRow::Account(session) => {
                self.accounts.iter().position(|row| row.session == *session)
            }
            MenuRow::AddAccount => Some(self.accounts.len()),
        }
    }

    /// Перемещает подсветку и прокручивает список к новой строке.
    fn highlight_at(&mut self, index: usize, cx: &mut Context<Self>) {
        self.highlight = Some(
            self.accounts
                .get(index)
                .map_or(MenuRow::AddAccount, |account| {
                    MenuRow::Account(account.session.clone())
                }),
        );
        self.menu_scroll.scroll_to_item(index);
        cx.notify();
    }

    /// Закрывает меню и просит оболочку открыть форму входа.
    fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_menu(window, cx);
        cx.emit(TopBarAction::AddAccount);
    }

    /// Передаёт актуальный вход оболочке, которая повторно проверяет выбор.
    fn choose(&mut self, session: &AccountSession, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .accounts
            .iter()
            .any(|account| account.session == *session)
        {
            return;
        }
        if self.highlight.is_some() {
            self.dismiss_menu(window, cx);
        }
        cx.emit(TopBarSelection(session.clone()));
    }

    /// Рисует быструю кнопку с логотипом, точкой непрочитанного и подписью при наведении.
    fn quick_button(
        &self,
        index: usize,
        account: &TopBarAccount,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let session = account.session.clone();
        let target = cx.entity().downgrade();
        let label = self
            .profile_for(account)
            .map(|profile| profile.display_name.as_str())
            .unwrap_or(&account.label);
        let description: SharedString = match &account.status {
            Some(status) => format!("{label} · {status}").into(),
            None => label.to_owned().into(),
        };
        let focus = self
            .quick_focus
            .iter()
            .find_map(|(id, focus)| (id == &session).then_some(focus));
        activate(
            div()
                .id(account_element_id("quick", &session))
                .relative()
                .size(px(QUICK_SIZE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::transparent_black())
                .hover(|style| style.bg(palette.card_hover))
                .when(account.selected, |button| button.bg(palette.card_selected))
                .child(organization_logo(palette, account.selected, 36.))
                .when(account.unread.is_some_and(|count| count > 0), |button| {
                    button.child(
                        div()
                            .id("unread-dot")
                            .debug_selector(move || format!("workspace-account-dot-{index}"))
                            .absolute()
                            .top_0()
                            .right_0()
                            .size(px(10.))
                            .rounded_full()
                            .border_1()
                            .border_color(palette.surface)
                            .bg(palette.unread),
                    )
                }),
            focus,
            palette,
            move |window, app| {
                let _ = target.update(app, |view, cx| view.choose(&session, window, cx));
            },
        )
        .debug_selector(move || format!("workspace-account-{index}"))
        .tooltip(move |_, app| tooltip(palette, description.clone(), app))
    }

    /// Рисует кликабельную строку меню и числовой счётчик поверх логотипа.
    fn menu_row(
        &self,
        index: usize,
        account: &TopBarAccount,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let session = account.session.clone();
        let highlighted = self.highlight.as_ref() == Some(&MenuRow::Account(session.clone()));
        let mut description = format!("{} · {}", account.label, account.detail);
        if let Some(status) = &account.status {
            description.push_str(" · ");
            description.push_str(status);
        }
        let description: SharedString = description.into();
        div()
            .id(account_element_id("menu", &session))
            .debug_selector(move || format!("workspace-account-menu-row-{index}"))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .p_1()
            .min_h(px(48.))
            .rounded(px(8.))
            .border_1()
            .border_color(if highlighted {
                palette.accent
            } else {
                gpui::transparent_black()
            })
            .when(account.selected || highlighted, |row| {
                row.bg(palette.card_selected)
            })
            .hover(|row| row.bg(palette.card_hover))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, window, cx| view.choose(&session, window, cx)))
            .tooltip(move |_, app| tooltip(palette, description.clone(), app))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(organization_logo(palette, account.selected, 36.))
                    .children(account.unread.and_then(|count| {
                        unread_badge(palette, u64::from(count), BadgeTone::Accent).map(|badge| {
                            div()
                                .id("unread-count")
                                .debug_selector(move || format!("workspace-account-count-{index}"))
                                .absolute()
                                .top_0()
                                .right_0()
                                .child(badge)
                        })
                    })),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(ellipsized_label(
                        palette,
                        TextRole::Label,
                        account.label.clone(),
                    ))
                    .child(ellipsized_label(
                        palette,
                        TextRole::Caption,
                        account.detail.clone(),
                    ))
                    .children(
                        account
                            .status
                            .clone()
                            .map(|status| ellipsized_label(palette, TextRole::Caption, status)),
                    ),
            )
    }

    /// Показывает действие входа последней строкой того же меню.
    fn add_account_row(&self, palette: Palette, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("workspace-add-account")
            .debug_selector(|| "workspace-add-account".into())
            .min_h(px(36.))
            .px_2()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(self.highlight == Some(MenuRow::AddAccount), |row| {
                row.border_color(palette.accent).bg(palette.card_selected)
            })
            .hover(|row| row.bg(palette.card_hover))
            .cursor_pointer()
            .on_click(cx.listener(|view, _, window, cx| view.add_account(window, cx)))
            .child(Icon::Add.element(px(16.), palette.text_secondary))
            .child(ellipsized_label(
                palette,
                TextRole::Label,
                crate::gpui_client::preferences::Preferences::read(cx)
                    .language
                    .tr("desktop.auth.addAccount"),
            ))
    }

    /// Собирает прокручиваемый список и перехватывает нажатие вне его границ.
    fn menu(
        &self,
        palette: Palette,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let height = px(320.).min((viewport.height - px(Self::HEIGHT + 4.)).max(px(32.)));
        menu_surface(
            "workspace-account-menu",
            palette,
            viewport,
            px(320.),
            height,
        )
        .debug_selector(|| "workspace-account-menu".to_owned())
        .on_mouse_down_out(cx.listener(|view, _, window, cx| {
            cx.stop_propagation();
            view.dismiss_menu(window, cx);
        }))
        .child(
            div()
                .id("workspace-account-menu-scroll")
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.menu_scroll)
                .children(
                    self.accounts
                        .iter()
                        .enumerate()
                        .map(|(index, account)| self.menu_row(index, account, palette, cx)),
                )
                .child(self.add_account_row(palette, cx)),
        )
    }

    /// Перемещает подсветку списка или выполняет действие текущего входа.
    fn menu_input(&mut self, input: MenuInput, window: &mut Window, cx: &mut Context<Self>) {
        match input {
            MenuInput::Previous => {
                if let Some(index) = self.highlight_index() {
                    self.highlight_at(index.saturating_sub(1), cx);
                }
            }
            MenuInput::Next => {
                if let Some(index) = self.highlight_index() {
                    self.highlight_at((index + 1).min(self.accounts.len()), cx);
                }
            }
            MenuInput::First => self.highlight_at(0, cx),
            MenuInput::Last => self.highlight_at(self.accounts.len(), cx),
            MenuInput::Select => match self.highlight.clone() {
                Some(MenuRow::Account(session)) => self.choose(&session, window, cx),
                Some(MenuRow::AddAccount) => self.add_account(window, cx),
                None => {}
            },
            MenuInput::Close => self.dismiss_menu(window, cx),
        }
    }
    /// Рисует кнопку раздела с общей зоной для клика и наведения.
    fn section_button(
        &self,
        section: TopBarSection,
        size: f32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let target = cx.weak_entity();
        let active = self.section == section;
        let available = !self.accounts.is_empty();
        let id: SharedString = format!("workspace-top-bar-{}", section.id()).into();
        let selector = id.clone();
        let icon = section
            .icon()
            .element(
                px(size.min(if self.mail_preview {
                    40.
                } else {
                    SECTION_ICON_SIZE
                })),
                if active { palette.text } else { palette.icon },
            )
            .when(available, |icon| {
                icon.group_hover(id.clone(), |style| style.text_color(palette.text))
            });
        let button = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(PANEL_RADIUS)
            .border_1()
            .border_color(if active {
                palette.border
            } else {
                gpui::transparent_black()
            })
            .when(active, |button| button.bg(palette.card_selected))
            .relative()
            .child(icon)
            .when(
                available && section == TopBarSection::Mail && !self.mail_preview,
                |button| {
                    button.children(
                        self.mail_unread
                            .and_then(|count| unread_badge(palette, count, BadgeTone::Accent))
                            .map(|badge| {
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .right(px(1.))
                                    .debug_selector(|| "workspace-mail-unread".into())
                                    .child(badge)
                            }),
                    )
                },
            );
        if !available {
            return button;
        }
        activate(
            button.group(id).hover(|style| {
                style
                    .bg(palette.icon_hover_fill.opacity(0.35))
                    .border_color(palette.border)
            }),
            None,
            palette,
            move |_, app| {
                let _ = target.update(app, |_, cx| cx.emit(TopBarAction::OpenSection(section)));
            },
        )
        .when(section == TopBarSection::Chats, |button| {
            button.tooltip(move |_, app| tooltip(palette, section.localized_title(app).into(), app))
        })
    }

    /// Использует загруженный профиль только для того входа, которому он принадлежит.
    fn profile_for(&self, account: &TopBarAccount) -> Option<&UserProfile> {
        self.profile_details
            .as_ref()
            .filter(|(session, _)| *session == account.session)
            .map(|(_, profile)| profile)
    }

    /// Показывает активный аккаунт и открывает его панель профиля.
    fn active_identity(
        &self,
        account: &TopBarAccount,
        side: gpui::Pixels,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let profile = self.profile_for(account);
        let name: SharedString = profile
            .map(|profile| profile.display_name.clone().into())
            .unwrap_or_else(|| account.label.clone());
        let language = crate::gpui_client::preferences::Preferences::read(cx).language;
        let status: Option<SharedString> = profile.and_then(|profile| {
            if let Some(label) = profile.status_label() {
                return Some(label.into());
            }
            let key = match profile.presence? {
                ProfilePresence::Active => "a11y.online",
                ProfilePresence::Idle => "a11y.away",
                ProfilePresence::Offline => "presence.offline",
                ProfilePresence::DoNotDisturb => "presence.doNotDisturb",
            };
            Some(language.tr(key).into())
        });
        let email = profile.and_then(|profile| profile.email.clone().map(SharedString::from));
        let description: SharedString = std::iter::once(name.as_ref())
            .chain(status.iter().chain(email.iter()).map(SharedString::as_ref))
            .collect::<Vec<_>>()
            .join(" · ")
            .into();
        let initials: String = name.chars().next().into_iter().collect();
        let mut avatar = Avatar::from_initials(initials);
        avatar.presence = match profile.and_then(|profile| profile.presence) {
            Some(ProfilePresence::Active) => AvatarPresence::Online,
            Some(ProfilePresence::Idle | ProfilePresence::DoNotDisturb) => AvatarPresence::Away,
            _ => AvatarPresence::Hidden,
        };
        avatar.image = self
            .profile_avatar
            .as_ref()
            .filter(|(session, _)| *session == account.session)
            .map(|(_, image)| ImageSource::Render(image.clone()));
        let has_image = avatar.image.is_some();
        let identity_width = status.iter().chain(email.iter()).fold(
            label_width(palette, TextRole::Label, &name, window),
            |width, text| width.max(label_width(palette, TextRole::Caption, text, window)),
        );
        let height = if status.is_some() && email.is_some() {
            68.
        } else {
            48.
        };
        let target = cx.weak_entity();
        div()
            .w(side)
            .pr(px(END_INSET))
            .pl_2()
            .min_w_0()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .children(self.notifications_trigger(palette, cx))
            .child(
                activate(
                    div()
                        .id("workspace-profile-trigger")
                        .h(px(height))
                        .min_w_0()
                        // С учётом границы фокуса отступ от края до аватара равен 6 px.
                        .p(px(5.))
                        .rounded(PANEL_RADIUS)
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .flex()
                        .items_center()
                        .gap_2()
                        .overflow_hidden()
                        .hover(|row| row.bg(palette.card_selected))
                        .child(
                            avatar
                                .render_at_with_background(palette, px(36.), None)
                                .when(has_image, |photo| {
                                    photo.debug_selector(|| "workspace-profile-avatar-photo".into())
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .w(identity_width)
                                .max_w(px(164.))
                                .child(ellipsized_label(palette, TextRole::Label, name))
                                .children(status.map(|status| {
                                    ellipsized_label(palette, TextRole::Caption, status)
                                        .debug_selector(|| "workspace-profile-status".into())
                                }))
                                .children(email.map(|email| {
                                    ellipsized_label(palette, TextRole::Caption, email)
                                        .debug_selector(|| "workspace-profile-email".into())
                                })),
                        )
                        .child(Icon::ChevronDown.element(px(16.), palette.text_muted)),
                    Some(&self.profile_focus),
                    palette,
                    move |_, app| {
                        let _ = target.update(app, |_, cx| cx.emit(TopBarAction::OpenProfile));
                    },
                )
                .debug_selector(|| "workspace-profile-trigger".into())
                .tooltip(move |_, app| tooltip(palette, description.clone(), app)),
            )
    }
}

impl Render for TopBar {
    /// Центрирует разделы и оставляет меню аккаунтов доступным при сужении.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let viewport = window.viewport_size();
        let frame_inset = WindowHeader::horizontal_frame_inset(window, cx);
        let width = f32::from(viewport.width - frame_inset);
        let sections: &[TopBarSection] = if self.mail_preview {
            &TopBarSection::ALL[..3]
        } else {
            &TopBarSection::ALL
        };
        let count = sections.len() as f32;
        let available = (width - 2. * TRIGGER_SIZE).max(0.);
        let section_gap =
            (if self.mail_preview { 20. } else { SECTION_GAP }).min(available / (count * 2.));
        let gaps = (count - 1.) * section_gap;
        let section_size = SECTION_SIZE.min((available - gaps) / count);
        let preview_scale = ((available - gaps) / 144.).clamp(0., 1.);
        let sections_width = if self.mail_preview {
            144. * preview_scale
        } else {
            section_size * count
        };
        let side = if self.recovery_required {
            width
        } else {
            (width - (sections_width + gaps)) / 2.
        };
        let quick = quick_count(self.accounts.len(), side);
        let hidden = self.accounts.len() - quick;
        let quick_width = quick as f32 * (QUICK_SIZE + GAP);
        let overflow = hidden > 0 && side - quick_width >= TRIGGER_SIZE + GAP + OVERFLOW_SIZE;
        let trigger_offset = quick_width + if overflow { OVERFLOW_SIZE + GAP } else { 0. };
        // Сначала оставляем место кнопкам аккаунтов, затем внешнему отступу.
        let inset = (side - trigger_offset - TRIGGER_SIZE).clamp(0., START_INSET);
        let trigger_x = px(inset + trigger_offset);

        let target = cx.entity().downgrade();
        let mut trigger = Button::new("workspace-account-menu-trigger", "");
        trigger.icon = Some(Icon::ChevronDown);
        trigger.appearance = ButtonAppearance::Ghost;

        div()
            .id("workspace-top-bar")
            .debug_selector(|| "workspace-top-bar".to_owned())
            .relative()
            .w_full()
            .h(px(Self::HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .rounded_b(PANEL_RADIUS)
            .bg(palette.surface)
            .child(
                div()
                    .w(px(side))
                    .pl(px(inset))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .children(
                        self.accounts
                            .iter()
                            .take(quick)
                            .enumerate()
                            .map(|(index, account)| self.quick_button(index, account, palette, cx)),
                    )
                    .when(overflow, |left| {
                        left.child(
                            div()
                                .id("workspace-account-overflow")
                                .debug_selector(|| "workspace-account-overflow".to_owned())
                                .w(px(OVERFLOW_SIZE))
                                .flex_none()
                                .flex()
                                .justify_center()
                                .child(label(palette, TextRole::Caption, format!("+{hidden}"))),
                        )
                    })
                    .when(!self.accounts.is_empty(), |left| {
                        left.child(
                            trigger
                                .render(palette, Some(&self.trigger_focus), move |window, app| {
                                    let _ =
                                        target.update(app, |view, cx| view.toggle_menu(window, cx));
                                })
                                .debug_selector(|| "workspace-account-menu-trigger".to_owned())
                                .tooltip(move |_, app| {
                                    let locale =
                                        crate::gpui_client::preferences::Preferences::read(app)
                                            .language;
                                    tooltip(palette, locale.tr("auth.selectServer").into(), app)
                                }),
                        )
                    }),
            )
            .when(!self.recovery_required, |bar| {
                bar.child(
                    div()
                        .id("workspace-top-bar-sections")
                        .debug_selector(|| "workspace-top-bar-sections".into())
                        .flex_none()
                        .flex()
                        .gap(px(section_gap))
                        .children(sections.iter().copied().map(|section| {
                            let size = if self.mail_preview {
                                (if section == TopBarSection::Mail {
                                    64.
                                } else {
                                    40.
                                }) * preview_scale
                            } else {
                                section_size
                            };
                            self.section_button(section, size, palette, cx)
                        })),
                )
            })
            .when(!self.recovery_required, |bar| {
                bar.child(
                    div()
                        .w(px(side))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_end()
                        .map(|right| {
                            if let Some(account) =
                                self.accounts.iter().find(|account| account.selected)
                            {
                                right.child(self.active_identity(
                                    account,
                                    px(side),
                                    palette,
                                    window,
                                    cx,
                                ))
                            } else {
                                right
                                    .pr(px(END_INSET))
                                    .children(self.notifications_trigger(palette, cx))
                            }
                        }),
                )
            })
            .when(self.highlight.is_some(), |bar| {
                // Меню использует координаты окна, включая полосу над шапкой Workspace.
                let title_bar_height = WindowHeader::height(window, cx).unwrap_or_default();
                let origin = point(
                    trigger_x + frame_inset / 2.,
                    title_bar_height
                        + frame_inset / 2.
                        + px((Self::HEIGHT + TRIGGER_SIZE) / 2. + 6.),
                );
                menu_navigation(bar, &self.menu_focus, cx, Self::menu_input).children(menu_layer(
                    viewport,
                    origin,
                    self.menu(palette, viewport, cx),
                ))
            })
            .when(
                self.notifications_menu.is_open() && !self.notifications_menu.is_pinned(),
                |bar| {
                    bar.child(HoverMenu::watch_window_exit(cx, |view| {
                        &mut view.notifications_menu
                    }))
                },
            )
            .when(self.notifications_menu.is_open(), |bar| {
                // Колокольчик стоит перед профилем, поэтому список выравнивается по правому краю.
                let title_bar_height = WindowHeader::height(window, cx).unwrap_or_default();
                let origin = point(
                    (viewport.width - frame_inset / 2. - px(NOTIFICATION_WIDTH)).max(px(4.)),
                    title_bar_height + frame_inset / 2. + px(Self::HEIGHT + 6.),
                );
                bar.children(self.notifications_layer(viewport, origin, palette, cx))
            })
    }
}

/// Считает быстрые кнопки, оставляя место стрелке и счётчику скрытых аккаунтов.
fn quick_count(total: usize, available: f32) -> usize {
    (1..=total.min(3))
        .rev()
        .find(|&count| {
            let overflow = if count < total {
                OVERFLOW_SIZE + GAP
            } else {
                0.
            };
            count as f32 * (QUICK_SIZE + GAP) + TRIGGER_SIZE + overflow <= available
        })
        .unwrap_or(0)
}

/// Закрепляет нажатие GPUI за входом вместо позиции в списке.
fn account_element_id(group: &str, session: &AccountSession) -> SharedString {
    format!(
        "{group}-{}-{}",
        session.owner.account_id.0, session.generation.0
    )
    .into()
}

/// Рисует встроенный многоцветный логотип организации.
fn organization_logo(palette: Palette, selected: bool, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(PANEL_RADIUS)
        .border_1()
        .border_color(if selected {
            palette.accent
        } else {
            palette.border
        })
        .bg(palette.card)
        .child(
            img(ImageSource::Resource(Resource::Embedded(
                ORGANIZATION_LOGO.into(),
            )))
            .size(px(size - 4.)),
        )
}
