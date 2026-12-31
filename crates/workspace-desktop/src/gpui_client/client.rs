//! Направляет действия между оболочкой, рабочим потоком, экраном разговора и AppKit.
//! Здесь также собирается основная разметка окна из готовых компонентов.

mod activity;
mod calendar;
#[cfg(feature = "livekit-calls")]
mod calls;
mod dictation;
mod encrypted_channel;
mod history_positions;
mod key_inbox;
mod legacy_account_labels;
mod mail_background;
mod message_navigation;
mod new_chats;
mod notification_groups;
mod notifications;
mod preference_runtime;
mod sidebar_width;
mod system_badge;
pub(super) mod updates;

use std::borrow::BorrowMut;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use gpui::{
    AnyView, Context, Div, Entity, FocusHandle, StyleRefinement, Subscription, Task, Window, div,
    prelude::*, px,
};
use workspace_core::{
    auth::SessionStatus,
    context::{AccountId, OwnerContext, SessionGeneration},
    directory::UserProfile,
    messenger::own_profile::OwnProfileUpdate,
    storage::HistoryScope,
};

use activity::FavoritesLoad;
use calendar::{CalendarAttempts, CalendarPageSnapshot, LiveCalendar};
use history_positions::HistoryPositions;
use mail_background::MailBackground;
use message_navigation::MessageNavigation;
use notification_groups::NotificationGroups;
use notifications::NotificationInbox;
use sidebar_width::SidebarWidth;

use super::{
    Options,
    activity::{
        drafts::{ActivityDrafts, OpenDraft},
        messages::{ActivityMessageEvent, ActivityMessages},
    },
    avatars::AvatarImages,
    contracts::{
        AccountSession, AccountSnapshot, ChatEntry, ChatRoute, ConversationAddress,
        ConversationReference, DeepLinkTarget, NotificationRouteError, RuntimeEvent, RuntimeExit,
        ShellAction, SidebarAction,
    },
    conversation::{
        ContactDirectTarget, Conversation, DetailsProfileAction, DetailsProfileIntent,
        HistoryTargetCleared, OpenContactDirect, OpenConversationReference, OpenDetailsTopic,
        OpenMessageTarget, PreparedMessageHistory, ReadingAnchor,
    },
    mail::{LiveMail, LiveMailSendFeedback, MailPageSnapshot},
    next_control,
    platform_window::{WindowPlatform, header::WindowHeader},
    preferences::Language,
    previous_control,
    right_panel::{Back, CloseAll, RightPanel},
    runtime::{RuntimeClient, StartupError},
    shell::{Shell, ShellEffect},
    sidebar::{FolderIntent, Sidebar},
    sign_in::{SignIn, SignInAction},
    ui::{
        Palette, TextRole, Toast, ToastHost, ToastPosition, TopBar, TopBarAccount, TopBarAction,
        TopBarNotificationAction, TopBarSection, TopBarSelection, label,
        resizable_panel::{PanelResize, PanelResizeHandle, ResizeEdge, resizable_panel},
    },
};

mod profile;
use profile::{Licenses, Profile, ProfileServices};
mod session_recovery;
use session_recovery::RecoveryForm;

/// Дополнительный вход в уже открытом окне.
struct AddAccount {
    previous: Vec<AccountSession>, // Ранее видимые поколения, чтобы дождаться нового входа.
    saved: Option<OwnerContext>,   // Подтверждённый Auth владелец, None до сохранения.
    select_on_success: bool, // Можно открыть этот вход, пока пользователь не запросил другой переход.
}

/// Проверяет, что позиции и черновики ещё принадлежат действующему поколению входа.
fn keeps_session(
    accounts: &[AccountSnapshot],
    owner: &OwnerContext,
    generation: SessionGeneration,
) -> bool {
    accounts.iter().any(|account| {
        account.session.owner == *owner
            && account.session.generation == generation
            && matches!(
                account.status,
                SessionStatus::Active | SessionStatus::TemporarilyUnavailable
            )
    })
}

/// Доставляет части профиля из фоновой службы по мере их готовности.
async fn read_account_profile(
    runtime: &RuntimeClient,
    session: &AccountSession,
    mut receive: impl FnMut(OwnProfileUpdate),
) {
    let (publish, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let requested = session.clone();
    let request = runtime.request(move |services| async move {
        services
            .messenger
            .read_own_profile_updates(
                &services.sync,
                &requested.owner,
                requested.generation,
                |update| {
                    let _ = publish.send(update);
                },
            )
            .await
    });
    let deliver = async {
        while let Some(update) = updates.recv().await {
            receive(update);
        }
    };
    let _ = futures::join!(request, deliver);
}

/// Куда вернуть клавиатурный фокус после закрытия текущего экрана.
enum ReturnFocus {
    Workspace,   // Общая точка входа в рабочую область.
    AccountMenu, // Кнопка выбора аккаунта в шапке.
}

/// Данные, с которыми клиент открывает подтверждённый оболочкой экран разговора.
enum ConversationOpening {
    Standard,                       // Обычное открытие и опора области, если у неё есть Latest.
    Reading(Option<ReadingAnchor>), // Опора записи переходов, None означает хвост.
    Prepared(Box<PreparedMessageHistory>), // Подтверждённое окно, уже готовое к первому кадру.
}

const PANEL_GAP: f32 = 4.;
const DOCKED_CONVERSATION_MIN_WIDTH: f32 = 340.;

/// Действие после снятия блокировки с учётом того, открыт ли уже профиль.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PolicyUnlockAction {
    None,           // Рабочий режим ещё остановливается или политики пока нет.
    ReleaseStartup, // Первичная проверка разрешила открыть профиль.
    Restart,        // Уже запущенный worker остановлен и окно можно перезапустить.
}

/// Выбирает безопасный путь возврата в рабочий режим после разрешающего решения.
fn policy_unlock_action(
    was_blocked: bool,
    initial_released: bool,
    runtime_stopped: bool,
) -> PolicyUnlockAction {
    if !initial_released {
        PolicyUnlockAction::ReleaseStartup
    } else if was_blocked && runtime_stopped {
        PolicyUnlockAction::Restart
    } else {
        PolicyUnlockAction::None
    }
}

/// Разрешает команды оболочки только после допуска рабочего режима.
fn policy_allows_workspace(startup_pending: bool, blocked: bool) -> bool {
    !startup_pending && !blocked
}

/// Перезапускает GPUI через App, доступный из контекста сущности.
fn restart_app(cx: &mut Context<Client>) {
    let app: &mut gpui::App = cx.borrow_mut();
    app.restart();
}

/// Корневое состояние одного окна. Долгие операции выполняет RuntimeClient.
pub(super) struct Client {
    section: TopBarSection, // Видимый раздел окна, сохраняющий маршрут чатов при переходе.
    shell: Shell,           // Выбор, адрес разговора и фильтр событий по входам.
    runtime: RuntimeClient, // Очередь команд рабочего потока этого профиля.
    policy_was_blocked: bool, // Нужен перезапуск, если правило сняли после остановки рабочего потока.
    policy_current_blocked: bool, // Текущее решение политики для обработки завершения остановки.
    policy_shutdown_started: bool, // Не запускаем несколько процедур штатной остановки.
    policy_initial_released: bool, // Начальная проверка уже разрешила чтение профиля.
    policy_runtime_stopped: bool, // Штатная остановка завершилась до возможного перезапуска.
    sidebar: Entity<Sidebar>, // Единственный каталог; хранит поиск каждого входа.
    sidebar_width: SidebarWidth, // Предпочтительная ширина каталога для всего локального профиля.
    sidebar_resize: PanelResizeHandle, // Фокус и перетаскивание разделителя каталога.
    mail: Option<Entity<LiveMail>>, // Страница почты, пока она видна для выбранного входа.
    mail_snapshot: Option<MailPageSnapshot>, // Один снимок скрытой страницы для действующего входа.
    calendar: Option<Entity<LiveCalendar>>, // Страница календаря одного выбранного поколения.
    calendar_snapshot: Option<CalendarPageSnapshot>, // Подтверждённое расписание скрытого раздела.
    calendar_attempts: HashMap<AccountSession, CalendarAttempts>, // Незавершённые записи живых входов.
    mail_feedback: Option<Subscription>, // Принимает подтверждённую отправку с видимой страницы.
    mail_background: MailBackground,     // Почтовые сводки всех действующих входов окна.
    dock_badge: Option<crate::platform::dock_badge::DockBadge>, // Индикатор окна до остановки клиента.
    encrypted_channel: Option<encrypted_channel::OpenEncryptedChannel>, // Запрошенная форма для текущего входа.
    key_response_scan: Option<Task<()>>, // Чтение сохранённых ответов для текущего выбора входа.
    sidebar_visible: bool,               // Показывается ли каталог в рабочем разделе.
    search_return: Option<FocusHandle>,  // Куда вернуться после завершения поиска сочетанием.
    idle: Option<preference_runtime::IdleSession>, // Таймер автовыхода для выбранного входа.
    places: preference_runtime::Places,  // Маршруты навигации назад и вперёд выбранного входа.
    parked_dictations: Vec<dictation::ParkedDictation>, // Композеры с фоновым распознаванием по чатам.
    #[cfg(feature = "livekit-calls")]
    call: Option<calls::CallView>, // Активная комната переживает смену разговора.
    #[cfg(feature = "livekit-calls")]
    call_avatars: AvatarImages, // Фото участников выбранного звонка.
    conversation: Option<Entity<Conversation>>,         // Экран актуального адреса, если он открыт.
    pending_sidebar_details: Option<(ChatRoute, SessionGeneration)>, // Сведения после смены разговора.
    message_navigation: Option<MessageNavigation>, // Последний переход по UUID или его ошибка.
    favorites_load: Option<FavoritesLoad>, // Запрос или ошибка ещё не открытого чата с собой.
    activity_drafts: Entity<ActivityDrafts>, // Список черновиков и действия для одного видимого входа.
    activity_messages: Entity<ActivityMessages>, // Отметки, упоминания и фоновый счётчик.
    history_positions: HistoryPositions,     // Опоры чтения недавних разговоров этого окна.
    details_profile_requested: Option<DetailsProfileIntent>, // Переход из карточки своего профиля.
    details_navigation: Option<Subscription>, // Подписка на переход из правой панели текущего экрана.
    right_panel: Entity<RightPanel>,          // Общая история правых панелей рабочего окна.
    sign_in: Option<Entity<SignIn>>,          // Открытая форма первого или дополнительного входа.
    recovery: Option<RecoveryForm>,           // Форма конкретного просроченного аккаунта.
    add_account: Option<AddAccount>,          // Ход дополнительного входа, пока видна форма.
    profile_requested: Option<AccountSession>, // Нажатие профиля ждёт окно для передачи фокуса.
    licenses: Option<Entity<Licenses>>,       // Основная страница лицензий вместо разговора.
    profile_avatar: AvatarImages,             // Фото активного входа для верхней панели.
    profile_subject: Option<AccountSession>,  // Владелец уже запрошенного видимого профиля.
    profile_read: u64, // Номер чтения шапки для повторного выбора того же входа.
    profile_details: Option<UserProfile>, // Подтверждённые имя, статус и почта шапки.
    legacy_account_labels: HashMap<AccountSession, Option<String>>, // Подписи старых входов. None означает, что чтение выполняется.
    labels: HashMap<AccountId, String>, // Подписи для переключателя и баннеров.
    top_bar: Entity<TopBar>, // Шапка хранит локальный фокус и показывает снимок оболочки.
    notification_groups: NotificationGroups, // Группы системных баннеров по владельцу и области.
    notification_inbox: NotificationInbox, // Действия, которые ожидают решения в боксе.
    toasts: Entity<ToastHost>, // Краткие сообщения поверх рабочей области.
    updates: Entity<updates::UpdateCheck>, // Проверка версии общая для всех аккаунтов окна.
    _top_bar_subscriptions: [Subscription; 3], // Действия аккаунтов, разделов и уведомлений.
    initial_focus: FocusHandle, // Корневая точка обхода до выбора первого элемента.
    top_zone: FocusHandle,   // Общий фокус шапки для обхода клавишей F6.
    sidebar_zone: FocusHandle, // Общий фокус каталога и папок.
    main_zone: FocusHandle,  // Фокус содержимого раздела или истории.
    restore_focus: Option<ReturnFocus>, // После закрытия формы вернуть фокус в рабочую область.
    ready: bool,             // Рабочий поток открыл профиль и подготовил подписки.
    received_accounts: bool, // Пришёл первый снимок аккаунтов, может быть пустым.
    pending_deep_links: VecDeque<PendingDeepLink>, // Ссылки ждут готовности входа и каталога.
    startup_error: Option<StartupError>, // Безопасная причина сбоя открытия профиля.
    stopped: bool,           // Фоновая работа завершилась с ошибкой.
    _sidebar_subscription: Subscription, // Направляет команды каталога в оболочку.
    runtime_events: Option<Task<()>>, // Подписка живёт столько же, сколько окно.
}

/// Хранит цель, ожидающую доступный каталог без привязки к следующему поколению сессии.
struct PendingDeepLink {
    target: DeepLinkTarget,          // Проверенная цель из URL.
    session: Option<AccountSession>, // Уже выбранный точный вход; смена поколения отменяет цель.
}

impl Client {
    /// Сообщает, можно ли выполнять пользовательские команды рабочего окна.
    fn workspace_allowed(&self, cx: &gpui::App) -> bool {
        policy_allows_workspace(
            self.updates.read(cx).startup_pending(),
            self.updates.read(cx).is_blocked(),
        )
    }

    /// Создаёт оболочку и связывает события каталога с тем же маршрутом, что у баннеров.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn new(options: Options, runtime: RuntimeClient, cx: &mut Context<Self>) -> Self {
        Self::new_for_profile(options, runtime, None, cx)
    }

    /// Создаёт окно с путём профиля для загрузки локального снимка политики.
    pub(super) fn new_with_profile(
        options: Options,
        runtime: RuntimeClient,
        profile: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_for_profile(options, runtime, Some(profile), cx)
    }

    /// Собирает оболочку с проверкой политики, если профиль задан.
    fn new_for_profile(
        options: Options,
        runtime: RuntimeClient,
        profile: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(|cx| Sidebar::with_runtime(runtime.clone(), cx));
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        new_chats::subscribe(&sidebar, cx);
        cx.subscribe(&sidebar, |client, _, intent: &FolderIntent, cx| {
            if !client.workspace_allowed(cx) {
                return;
            }
            client.handle_folder_intent(intent.clone(), cx);
        })
        .detach();
        let top_bar = cx.new(TopBar::new);
        let initially_gated = profile.is_some() && updates::UpdateCheck::policy_enabled();
        let sidebar_width = SidebarWidth::load(profile.as_deref());
        let updates = cx.new(|cx| updates::UpdateCheck::new(profile, cx));
        cx.observe(&updates, |client, updates, cx| {
            let pending = updates.read(cx).startup_pending();
            let blocked = updates.read(cx).is_blocked();
            client.policy_current_blocked = blocked;
            client.sync_system_badge(cx);
            if pending {
                cx.notify();
                return;
            }
            if blocked {
                client.policy_was_blocked = true;
                client.sync_mail(cx);
                client.sync_calendar(cx);
                if client.policy_initial_released && !client.policy_shutdown_started {
                    client.policy_shutdown_started = true;
                    let runtime = client.runtime.clone();
                    cx.spawn(async move |client, cx| {
                        runtime.shutdown().await;
                        let _ = client.update(cx, |client, cx| {
                            client.policy_runtime_stopped = true;
                            if !client.policy_current_blocked {
                                restart_app(cx);
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            } else {
                match policy_unlock_action(
                    client.policy_was_blocked,
                    client.policy_initial_released,
                    client.policy_runtime_stopped,
                ) {
                    PolicyUnlockAction::ReleaseStartup => {
                        client.runtime.release_startup();
                        client.policy_initial_released = true;
                        client.policy_was_blocked = false;
                        client.restore_focus = Some(ReturnFocus::Workspace);
                    }
                    PolicyUnlockAction::Restart => restart_app(cx),
                    PolicyUnlockAction::None => {}
                }
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<super::preferences::Preferences>(|client, cx| {
            client.refresh_top_bar_accounts(cx);
            #[cfg(target_os = "windows")]
            client.sync_system_badge(cx);
            client.sync_mail(cx);
            client.sync_calendar(cx);
            client.sidebar.update(cx, |_, cx| cx.notify());
            cx.notify();
        })
        .detach();
        let initial_focus = cx.focus_handle();
        let toasts = cx.new(ToastHost::new);
        cx.observe(&toasts, |_, _, cx| cx.notify()).detach();
        let right_panel = cx.new(|cx| RightPanel::new(initial_focus.clone(), cx));
        cx.observe(&right_panel, |_, _, cx| cx.notify()).detach();
        sidebar.update(cx, |sidebar, _| sidebar.set_action_panel(&right_panel));
        let folder_dialog = sidebar.read(cx).folder_dialog();
        cx.observe(&folder_dialog, |_, _, cx| cx.notify()).detach();
        let activity_drafts = cx.new(|_| ActivityDrafts::new(runtime.clone()));
        cx.subscribe(&activity_drafts, |client, _, draft: &OpenDraft, cx| {
            if !client.workspace_allowed(cx) {
                return;
            }
            if client.visible_activity() != Some(&draft.address) {
                return;
            }
            let effect = client
                .shell
                .open_activity_draft(&draft.address, draft.scope, draft.id);
            client.apply(effect, cx);
        })
        .detach();
        let activity_messages = cx.new(|_| ActivityMessages::new(runtime.clone()));
        cx.observe(&activity_messages, |client, _, cx| {
            client.sync_activity_navigation(cx)
        })
        .detach();
        cx.subscribe(
            &activity_messages,
            |client, _, event: &ActivityMessageEvent, cx| {
                if !client.workspace_allowed(cx) {
                    return;
                }
                let ActivityMessageEvent::Open { address, message } = event;
                if client.visible_activity() != Some(address) {
                    return;
                }
                let effect = client.shell.open_activity_message(address, message);
                client.apply(effect, cx);
            },
        )
        .detach();
        let selection = cx.subscribe(&top_bar, |client, _, selection: &TopBarSelection, cx| {
            if !client.workspace_allowed(cx) {
                return;
            }
            if client.select_for_recovery(&selection.0, cx) {
                return;
            }
            client.open_section(TopBarSection::Chats, cx);
            client.handle_action(ShellAction::SelectAccount(selection.0.clone()), cx);
        });
        let top_bar_action = cx.subscribe(&top_bar, |client, _, action: &TopBarAction, cx| {
            if !client.workspace_allowed(cx) {
                return;
            }
            match action {
                TopBarAction::AddAccount => client.open_add_account(cx),
                TopBarAction::OpenProfile if !client.selected_requires_recovery() => {
                    client.profile_requested = client.shell.selected().cloned();
                    cx.notify();
                }
                TopBarAction::OpenSection(section) if !client.selected_requires_recovery() => {
                    client.open_section(*section, cx);
                }
                _ => {}
            }
        });
        let notification_action = cx.subscribe(
            &top_bar,
            |client, _, action: &TopBarNotificationAction, cx| {
                client.activate_notification(action, cx);
            },
        );
        let subscription = cx.subscribe(&sidebar, |client, _, action: &SidebarAction, cx| {
            if !client.workspace_allowed(cx) {
                return;
            }
            if matches!(action, SidebarAction::OpenActivity { .. })
                && (client.section != TopBarSection::Chats
                    || !client.sidebar_visible
                    || client.sign_in.is_some())
            {
                return;
            }
            let details_route = match action {
                SidebarAction::OpenChatDetails { route, generation } => {
                    Some((route.clone(), *generation))
                }
                _ => None,
            };
            let shell_action = details_route.as_ref().map_or_else(
                || ShellAction::Sidebar(action.clone()),
                |(route, generation)| {
                    ShellAction::Sidebar(SidebarAction::OpenChat {
                        route: route.clone(),
                        generation: *generation,
                    })
                },
            );
            client.handle_action(shell_action, cx);
            if let Some((route, generation)) = details_route {
                client.pending_sidebar_details = Some((route, generation));
                cx.notify();
            }
        });

        let mail_background = MailBackground::new(&runtime, cx);
        cx.on_app_quit(|client, _| {
            client.clear_system_badge();
            std::future::ready(())
        })
        .detach();
        cx.on_app_restart(|client, _| client.clear_system_badge())
            .detach();
        cx.on_release(|client, _| client.clear_system_badge())
            .detach();
        Self {
            section: TopBarSection::default(),
            shell: Shell::new(options.active),
            runtime,
            policy_was_blocked: false,
            policy_current_blocked: false,
            policy_shutdown_started: false,
            policy_initial_released: !initially_gated,
            policy_runtime_stopped: false,
            sidebar,
            sidebar_width,
            sidebar_resize: PanelResizeHandle::new(cx.focus_handle()),
            mail: None,
            mail_snapshot: None,
            calendar: None,
            calendar_snapshot: None,
            calendar_attempts: HashMap::new(),
            mail_feedback: None,
            mail_background,
            dock_badge: Some(Default::default()),
            sidebar_visible: true,
            search_return: None,
            idle: None,
            places: preference_runtime::Places::default(),
            parked_dictations: Vec::new(),
            #[cfg(feature = "livekit-calls")]
            call: None,
            #[cfg(feature = "livekit-calls")]
            call_avatars: AvatarImages::default(),
            conversation: None,
            pending_sidebar_details: None,
            encrypted_channel: None,
            key_response_scan: None,
            message_navigation: None,
            favorites_load: None,
            activity_drafts,
            activity_messages,
            history_positions: HistoryPositions::default(),
            right_panel,
            details_profile_requested: None,
            details_navigation: None,
            sign_in: None,
            recovery: None,
            add_account: None,
            profile_requested: None,
            licenses: None,
            profile_avatar: AvatarImages::default(),
            profile_subject: None,
            profile_read: 0,
            profile_details: None,
            legacy_account_labels: HashMap::new(),
            labels: options.labels,
            top_bar,
            notification_groups: NotificationGroups::default(),
            notification_inbox: NotificationInbox::default(),
            toasts,
            updates,
            _top_bar_subscriptions: [selection, top_bar_action, notification_action],
            initial_focus,
            top_zone: cx.focus_handle(),
            sidebar_zone: cx.focus_handle(),
            main_zone: cx.focus_handle(),
            restore_focus: None,
            ready: false,
            received_accounts: false,
            pending_deep_links: VecDeque::new(),
            startup_error: None,
            stopped: false,
            _sidebar_subscription: subscription,
            runtime_events: None,
        }
    }

    /// Оставляет подписку живой и асинхронно показывает результат открытия профиля.
    pub(super) fn attach(&mut self, events: Task<()>, cx: &mut Context<Self>) {
        self.runtime_events = Some(events);
        let runtime = self.runtime.clone();
        cx.spawn(async move |client, cx| {
            let ready = runtime.ready().await;
            let _ = client.update(cx, |client, cx| {
                client.handle_ready(ready, cx);
            });
        })
        .detach();
    }

    /// Сохраняет результат чтения профиля и обновляет маршрут окна.
    fn handle_ready(&mut self, ready: Result<(), StartupError>, cx: &mut Context<Self>) {
        match ready {
            Ok(()) => {
                self.ready = true;
                log::debug!("event=workspace_profile_ready");
            }
            Err(error) => {
                log::warn!("event=workspace_start_failed reason={error:?}");
                self.startup_error = Some(error);
            }
        }
        self.apply(None, cx);
        #[cfg(target_os = "macos")]
        self.open_ready_deep_links(cx);
    }

    /// Передаёт тег из системного баннера той же модели, что обслуживает кнопку скачивания.
    #[cfg(target_os = "macos")]
    pub(super) fn update_notification_clicked(&self, tag: String, cx: &mut Context<Self>) {
        self.updates
            .update(cx, |updates, cx| updates.notification_clicked(tag, cx));
    }

    /// Применяет действие каталога, переключателя или системного окна.
    pub(super) fn handle_action(&mut self, action: ShellAction, cx: &mut Context<Self>) {
        if !self.workspace_allowed(cx) {
            return;
        }
        if let Some(add_account) = &mut self.add_account
            && matches!(
                &action,
                ShellAction::SelectAccount(_) | ShellAction::NotificationClicked(_)
            )
        {
            add_account.select_on_success = false;
        }
        let effect = self.shell.handle_action(action);
        self.apply(effect, cx);
    }

    /// Принимает URL от GPUI и ждёт снимки, если окно ещё не загрузило доступные разговоры.
    #[cfg(target_os = "macos")]
    pub(super) fn receive_system_url(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(target) = super::deeplink::parse(&value) else {
            log::debug!("event=deeplink_rejected reason=invalid_url");
            return;
        };
        self.pending_deep_links.push_back(PendingDeepLink {
            target,
            session: None,
        });
        self.open_ready_deep_links(cx);
    }

    /// Открывает ожидающие цели только после первых снимков авторизации и каталогов.
    #[cfg(target_os = "macos")]
    fn open_ready_deep_links(&mut self, cx: &mut Context<Self>) {
        if !self.ready || !self.workspace_allowed(cx) || !self.received_accounts {
            return;
        }
        let count = self.pending_deep_links.len();
        for _ in 0..count {
            let Some(mut pending) = self.pending_deep_links.pop_front() else {
                break;
            };
            match self
                .shell
                .resolve_deep_link(&pending.target, pending.session.as_ref())
            {
                super::shell::DeepLinkResolution::Pending(session) => {
                    pending.session = session;
                    self.pending_deep_links.push_back(pending);
                }
                super::shell::DeepLinkResolution::Rejected => {
                    log::debug!("event=deeplink_discarded reason=target_unavailable");
                }
                super::shell::DeepLinkResolution::Opened(effect) => self.apply(Some(effect), cx),
            }
        }
    }

    /// Доставляет обновления аккаунтов и истории из подписки рабочего потока.
    pub(super) fn handle_runtime(&mut self, event: RuntimeEvent, cx: &mut Context<Self>) {
        self.sync_mail_background_event(&event, cx);
        self.sync_activity_event(&event, cx);
        let event = match event {
            RuntimeEvent::Folders(snapshots) => {
                self.shell
                    .handle_runtime(RuntimeEvent::Folders(snapshots.clone()));
                self.sidebar
                    .update(cx, |view, cx| view.set_folder_snapshots(snapshots, cx));
                return;
            }
            RuntimeEvent::FolderPreferences(preferences) => {
                self.sidebar
                    .update(cx, |view, cx| view.set_folder_preferences(preferences, cx));
                return;
            }
            event => event,
        };
        match &event {
            RuntimeEvent::Accounts(accounts) => {
                let keep =
                    |owner: &OwnerContext, generation| keeps_session(accounts, owner, generation);
                self.runtime.drafts.keep_sessions(keep);
                self.history_positions.keep_sessions(keep);
                self.retain_dictations(
                    |address, _| keep(&address.route.owner, address.generation),
                    cx,
                );
                self.received_accounts = true;
                let active = accounts
                    .iter()
                    .filter(|account| account.status == SessionStatus::Active)
                    .count();
                log::debug!(
                    "event=workspace_accounts_updated count={} active={active}",
                    accounts.len()
                );
            }
            RuntimeEvent::Catalog(catalogs) => {
                let ready = catalogs
                    .values()
                    .filter(|catalog| {
                        catalog.status == workspace_core::bootstrap::ChatListStatus::Ready
                    })
                    .count();
                log::debug!(
                    "event=workspace_catalog_updated count={} ready={ready}",
                    catalogs.len()
                );
            }
            RuntimeEvent::Sync(update) => {
                use workspace_core::sync::{HistoryRevocation, SyncChange};
                self.note_message_navigation_change(Some(update), cx);
                if let SyncChange::HistoryAccessRevoked(revoked) = update.change {
                    self.places.revoke_reading(update, revoked);
                    self.revoke_dictations(update, Some(revoked), cx);
                }
                if matches!(update.change, SyncChange::MessengerSourceReady) {
                    let session = AccountSession {
                        owner: update.context.clone(),
                        generation: update.generation,
                    };
                    self.mark_calendar_for_reconcile(Some(&session), cx);
                }
                if matches!(update.change, SyncChange::MessengerReset) {
                    self.revoke_dictations(update, None, cx);
                }
                if let Some((activation, incoming)) = self.runtime.incoming_key(update) {
                    self.queue_key_response(activation, incoming, cx);
                }
                if matches!(
                    update.change,
                    SyncChange::HistoryAccessRevoked(_) | SyncChange::MessengerReset
                ) {
                    self.sidebar.read(cx).new_chats().update(cx, |view, cx| {
                        view.reload_after_access_change(update, cx);
                    });
                }
                match update.change {
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(stream)) => {
                        self.runtime.drafts.revoke(
                            &update.context,
                            update.generation,
                            stream,
                            None,
                        );
                        self.history_positions.revoke(
                            &update.context,
                            update.generation,
                            stream,
                            None,
                        );
                    }
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Topic {
                        stream_id,
                        topic_id,
                    }) => {
                        self.runtime.drafts.revoke(
                            &update.context,
                            update.generation,
                            stream_id,
                            Some(topic_id),
                        );
                        self.history_positions.revoke(
                            &update.context,
                            update.generation,
                            stream_id,
                            Some(topic_id),
                        );
                    }
                    _ => {}
                }
            }
            RuntimeEvent::SyncLagged => {
                self.mark_calendar_for_reconcile(None, cx);
                self.note_message_navigation_change(None, cx);
                if let Some(session) = self.shell.selected()
                    && let Some((_, activation)) = self.runtime.message_encryption(session)
                {
                    self.reconcile_key_inbox(activation, cx);
                }
            }
            RuntimeEvent::Stopped(exit) => {
                self.stopped |= *exit == RuntimeExit::Failed;
                self.clear_system_badge();
            }
            _ => {}
        }
        self.sync_notification_groups(&event, cx);
        let accounts_updated = matches!(&event, RuntimeEvent::Accounts(_));
        let effect = self.shell.handle_runtime(event);
        if accounts_updated {
            self.sync_legacy_account_labels(cx);
        }
        self.apply(effect, cx);
        #[cfg(target_os = "macos")]
        self.open_ready_deep_links(cx);
    }

    /// Передаёт запрос папок рабочему потоку и возвращает результат исходному показу.
    fn handle_folder_intent(&mut self, intent: FolderIntent, cx: &mut Context<Self>) {
        if !self.workspace_allowed(cx) {
            return;
        }
        let runtime = self.runtime.clone();
        let sidebar = self.sidebar.downgrade();
        match intent {
            FolderIntent::Command {
                session,
                operation,
                command,
            } => {
                if self.shell.selected() != Some(&session) || self.section != TopBarSection::Chats {
                    return;
                }
                cx.spawn(async move |_, cx| {
                    log::debug!("op_id={operation} event=folder_ui_requested");
                    let result = runtime.folder_command(session.clone(), command).await;
                    log::debug!("op_id={operation} event=folder_ui_finished result={result:?}");
                    let _ = sidebar.update(cx, |view, cx| {
                        view.finish_folder_command(&session, operation, result, cx);
                    });
                })
                .detach();
            }
            FolderIntent::Preferences { session, value } => {
                if self.shell.selected() != Some(&session) {
                    return;
                }
                cx.spawn(async move |_, cx| {
                    if runtime
                        .save_folder_preferences(session.clone(), value)
                        .await
                        .is_err()
                    {
                        let _ = sidebar.update(cx, |view, cx| {
                            view.folder_preferences_failed(&session, value, cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// Выполняет команду оболочки и обновляет связанные части того же окна.
    fn apply(&mut self, effect: Option<ShellEffect>, cx: &mut Context<Self>) {
        self.apply_opening(effect, ConversationOpening::Standard, cx);
    }

    /// Использует уже готовые данные ленты, когда их передал переход к сообщению или назад.
    fn apply_opening(
        &mut self,
        effect: Option<ShellEffect>,
        opening: ConversationOpening,
        cx: &mut Context<Self>,
    ) {
        let effect = self.reconcile_sign_in(cx).or(effect);
        self.reconcile_recovery(cx);
        if let Some(activation) = self
            .runtime
            .select_encryption_session(self.shell.selected())
        {
            self.reconcile_key_inbox(activation, cx);
        }
        self.sync_right_panel_context(cx);
        match effect {
            Some(ShellEffect::OpenConversation(address)) => {
                self.open_conversation_view(address, None, opening, cx);
            }
            Some(ShellEffect::OpenDraft(address, id)) => {
                self.open_conversation_view(address, Some(id), opening, cx);
            }
            Some(ShellEffect::CloseConversation) => {
                self.save_history_position(cx);
                self.release_old_conversation_avatars(cx);
                self.park_current_dictation(cx);
                self.details_navigation = None;
                self.conversation = None;
            }
            Some(ShellEffect::RetryCatalog(session)) => {
                let runtime = self.runtime.clone();
                cx.spawn(async move |_, _| {
                    let _ = runtime.retry_catalog(session).await;
                })
                .detach();
            }
            Some(ShellEffect::ResolveNotification(request)) => {
                let runtime = self.runtime.clone();
                cx.spawn(async move |client, cx| {
                    let reply = runtime.resolve_notification(request).await;
                    let _ = client.update(cx, |client, cx| {
                        let effect = client.shell.handle_notification_reply(reply);
                        client.apply(effect, cx);
                    });
                })
                .detach();
            }
            Some(ShellEffect::ShowNotification(click, created_at)) => {
                self.show_message_notification(click, created_at, cx);
            }
            Some(ShellEffect::ReloadConversation(address)) => {
                if let Some(conversation) = &self.conversation {
                    conversation.update(cx, |view, cx| view.reload(&address, cx));
                }
            }
            Some(ShellEffect::ConversationUpdated(address, update)) => {
                if let Some(conversation) = &self.conversation {
                    conversation.update(cx, |view, cx| view.apply_sync(&address, *update, cx));
                }
            }
            None => {}
        }
        self.refresh_top_bar_accounts(cx);
        self.sync_system_badge(cx);
        let catalog = self.shell.selected_catalog();
        let conversation = self.shell.conversation();
        if let Some(view) = &self.conversation {
            view.update(cx, |view, cx| {
                view.set_catalog(self.shell.selected(), catalog, cx)
            });
        }
        self.sync_conversation_avatar_visibility(cx);
        self.sidebar.update(cx, |view, cx| {
            view.update_snapshot(self.shell.selected(), catalog, conversation, cx);
            view.set_folder_online(
                self.shell.selected().is_some_and(|session| {
                    self.shell.accounts().iter().any(|account| {
                        &account.session == session && account.status == SessionStatus::Active
                    })
                }),
                cx,
            );
        });
        self.sync_activity(cx);
        self.sync_mail(cx);
        self.sync_calendar(cx);
        self.toasts.update(cx, |host, cx| {
            host.retain_session(self.shell.selected(), cx)
        });
        self.prune_message_navigation(cx);
        self.record_place();
        cx.notify();
    }

    /// Подключает индикатор до первого показа окна и передаёт уже известное состояние.
    #[cfg(target_os = "windows")]
    pub(super) fn attach_taskbar_badge(
        &mut self,
        hwnd: std::num::NonZeroIsize,
        cx: &Context<Self>,
    ) {
        if let Some(badge) = &mut self.dock_badge {
            badge.attach(hwnd);
        }
        self.sync_system_badge(cx);
    }

    /// Применяет счётчики текущих входов независимо от открытого раздела окна.
    fn sync_system_badge(&mut self, cx: &Context<Self>) {
        use crate::platform::dock_badge::BadgeState;

        let state = if !self.policy_shutdown_started && self.workspace_allowed(cx) {
            system_badge::badge_state(
                self.shell.selected(),
                self.shell.accounts(),
                |session| self.mail_background.unread_count(session),
                |_| None,
            )
        } else {
            BadgeState::Hidden
        };
        if let Some(badge) = &mut self.dock_badge {
            #[cfg(target_os = "windows")]
            {
                use super::preferences::Preferences;

                let language = self
                    .shell
                    .selected()
                    .map_or_else(
                        || Preferences::read(cx),
                        |session| Preferences::read_for(cx, &session.owner),
                    )
                    .language;
                badge
                    .set_with_description(state, &Self::taskbar_badge_description(state, language));
            }
            #[cfg(not(target_os = "windows"))]
            badge.set(state);
        }
    }

    /// Готовит подпись для экранного диктора с точным числом непрочитанного.
    #[cfg(any(target_os = "windows", all(test, feature = "gpui-test")))]
    fn taskbar_badge_description(
        state: crate::platform::dock_badge::BadgeState,
        language: super::preferences::Language,
    ) -> String {
        use crate::platform::dock_badge::BadgeState;

        match state {
            BadgeState::Count(count) => language.tr_with(
                "desktop.taskbar.unreadCount",
                &[("count", &count.to_string())],
            ),
            BadgeState::Dot => language.tr("desktop.taskbar.unreadOther").to_owned(),
            BadgeState::Hidden => String::new(),
        }
    }

    /// Снимает индикатор при выходе и запрещает поздним ответам показать его снова.
    fn clear_system_badge(&mut self) {
        if let Some(mut badge) = self.dock_badge.take() {
            #[cfg(target_os = "windows")]
            badge.set_with_description(crate::platform::dock_badge::BadgeState::Hidden, "");
            #[cfg(not(target_os = "windows"))]
            badge.set(crate::platform::dock_badge::BadgeState::Hidden);
        }
    }

    /// Открывает сведения после того, как оболочка создала разговор для выбранного канала.
    fn open_pending_sidebar_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((route, generation)) = self.pending_sidebar_details.take() else {
            return;
        };
        if self
            .shell
            .selected()
            .is_none_or(|session| session.generation != generation)
            || !self
                .shell
                .conversation()
                .is_some_and(|address| address.route == route)
        {
            return;
        }
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |conversation, cx| {
                if !conversation.details_active(cx) {
                    conversation.toggle_details(window, cx);
                }
            });
        }
    }

    /// Меняет экран истории, передавая UUID, если переход начался из черновиков.
    fn open_conversation_view(
        &mut self,
        address: ConversationAddress,
        draft: Option<uuid::Uuid>,
        opening: ConversationOpening,
        cx: &mut Context<Self>,
    ) {
        self.save_history_position(cx);
        self.release_old_conversation_avatars(cx);
        self.park_current_dictation(cx);
        let composer = self.resume_parked_dictation(&address, draft, cx);
        self.open_section(TopBarSection::Chats, cx);
        let runtime = self.runtime.clone();
        let panel = self.right_panel.clone();
        let restore = if matches!(opening, ConversationOpening::Standard)
            && address.route.entry == ChatEntry::Latest
        {
            self.history_positions.take(&address)
        } else {
            None
        };
        let favorites = self
            .shell
            .activity()
            .is_some_and(|address| address.page == super::contracts::ActivityPage::Favorites);
        let conversation = cx.new(|cx| {
            let mut view = match opening {
                ConversationOpening::Prepared(prepared) => {
                    Conversation::open_prepared(address, runtime, panel, *prepared, composer, cx)
                }
                ConversationOpening::Reading(restore) => Conversation::open_at_reading_position(
                    address, runtime, panel, restore, draft, composer, cx,
                ),
                ConversationOpening::Standard => Conversation::open_with_draft(
                    address, runtime, panel, restore, draft, composer, cx,
                ),
            };
            view.set_favorites_presentation(favorites);
            view
        });
        self.details_navigation = Some(cx.subscribe(
            &conversation,
            |client, _, target: &OpenDetailsTopic, cx| {
                if !client.workspace_allowed(cx) {
                    return;
                }
                client.open_details_topic(target, cx)
            },
        ));
        #[cfg(feature = "livekit-calls")]
        cx.subscribe(
            &conversation,
            |client, _, target: &super::conversation::OpenWorkspaceCall, cx| {
                client.request_workspace_call(target, cx);
            },
        )
        .detach();
        cx.subscribe(
            &conversation,
            |client, sender, target: &OpenContactDirect, cx| {
                client.open_contact_direct(&sender, target, cx);
            },
        )
        .detach();
        cx.subscribe(
            &conversation,
            |client, sender, target: &OpenMessageTarget, cx| {
                if !client.workspace_allowed(cx) {
                    return;
                }
                client.open_message_target(&sender, target, cx);
            },
        )
        .detach();
        cx.subscribe(
            &conversation,
            |client, sender, _: &HistoryTargetCleared, cx| {
                if client.conversation.as_ref() == Some(&sender) {
                    client.message_navigation = None;
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe(
            &conversation,
            |client, _, reference: &OpenConversationReference, cx| {
                if !client.workspace_allowed(cx) {
                    return;
                }
                if client.section == TopBarSection::Chats {
                    let effect = client
                        .shell
                        .open_conversation_reference(&reference.address, reference.target);
                    client.apply(effect, cx);
                }
            },
        )
        .detach();
        cx.subscribe(
            &conversation,
            |client, _, intent: &DetailsProfileIntent, cx| {
                if !client.workspace_allowed(cx) {
                    return;
                }
                client.details_profile_requested = Some(intent.clone());
                cx.notify();
            },
        )
        .detach();
        self.conversation = Some(conversation);
    }

    /// Начинает дополнительный вход через тот же RuntimeClient, сохраняя маршрут мессенджера.
    fn open_add_account(&mut self, cx: &mut Context<Self>) {
        if self.sign_in.is_some() || self.status().is_some() {
            return;
        }
        self.message_navigation = None;
        self.sidebar.update(cx, |view, cx| view.on_hidden(cx));
        let form = cx.new(|cx| SignIn::add_account(self.runtime.clone(), cx));
        cx.subscribe(&form, |client, _, action: &SignInAction, cx| {
            match action {
                SignInAction::Cancel => {
                    client.add_account = None;
                    client.sign_in = None;
                    client.restore_focus = Some(ReturnFocus::AccountMenu);
                    log::debug!("event=workspace_add_account_cancelled");
                }
                SignInAction::Saved(owner) => {
                    if let Some(add_account) = &mut client.add_account {
                        add_account.saved = Some(owner.clone());
                    }
                }
            }
            client.apply(None, cx);
        })
        .detach();
        self.add_account = Some(AddAccount {
            previous: self
                .shell
                .accounts()
                .iter()
                .map(|account| account.session.clone())
                .collect(),
            saved: None,
            select_on_success: true,
        });
        self.sign_in = Some(form);
        self.reconcile_recovery(cx);
        self.right_panel
            .update(cx, |panel, _| panel.invalidate_visibility());
        self.sync_mail(cx);
        self.sync_calendar(cx);
        self.sync_conversation_avatar_visibility(cx);
        log::debug!("event=workspace_add_account_opened");
        cx.notify();
    }

    /// Меняет показанный раздел, сохраняя открытый разговор до возврата в мессенджер.
    pub(super) fn open_section(&mut self, section: TopBarSection, cx: &mut Context<Self>) {
        if self.status().is_none() && (self.licenses.take().is_some() || self.section != section) {
            self.message_navigation = None;
            self.section = section;
            if section != TopBarSection::Chats {
                self.sidebar.update(cx, |view, cx| view.on_hidden(cx));
            }
            self.sync_conversation_avatar_visibility(cx);
            self.sync_right_panel_context(cx);
            self.sync_activity(cx);
            self.sync_mail(cx);
            self.sync_calendar(cx);
            self.top_bar
                .update(cx, |bar, cx| bar.set_section(section, cx));
            log::debug!("event=workspace_section_opened section={}", section.id());
            self.record_place();
            cx.notify();
        }
    }

    /// Жизнь страницы ограничена видимым маршрутом и активным поколением входа.
    fn sync_mail(&mut self, cx: &mut Context<Self>) {
        let active = self.selected_session_status() == Some(SessionStatus::Active)
            && self.status().is_none()
            && self.workspace_allowed(cx);
        let session = self.shell.selected().filter(|_| active).cloned();
        if self
            .mail_snapshot
            .as_ref()
            .is_some_and(|snapshot| Some(snapshot.session()) != session.as_ref())
        {
            self.mail_snapshot = None;
        }
        let visible = self.section == TopBarSection::Mail
            && self.sign_in.is_none()
            && self.licenses.is_none();
        let Some(session) = session.filter(|_| visible) else {
            self.mail_feedback = None;
            if let Some(mail) = self.mail.take() {
                let owner = mail.read(cx).session();
                let can_save = active
                    && self.shell.selected() == Some(owner)
                    && self.mail_snapshot_allowed(owner);
                mail.update(cx, |page, cx| page.clear_mailbox_secret(cx));
                self.mail_snapshot = can_save.then(|| mail.read(cx).snapshot()).flatten();
            }
            return;
        };
        let language = super::preferences::Preferences::read(cx).language;
        if let Some(mail) = self
            .mail
            .as_ref()
            .filter(|mail| mail.read(cx).session() == &session)
        {
            mail.update(cx, |page, cx| page.set_language(language, cx));
            return;
        }
        if let Some(mail) = self.mail.take() {
            mail.update(cx, |page, cx| page.clear_mailbox_secret(cx));
        }
        let runtime = self.runtime.clone();
        let snapshot = self.mail_snapshot.take();
        // Новое представление имеет свои задачи и не принимает ответы прежнего входа.
        let mail = cx.new(|cx| LiveMail::new(runtime, session, language, snapshot, cx));
        self.mail_feedback = Some(cx.subscribe(
            &mail,
            |client, source, feedback: &LiveMailSendFeedback, cx| {
                if client.mail.as_ref() != Some(&source) || !client.workspace_allowed(cx) {
                    return;
                }
                let session = source.read(cx).session().clone();
                client.toasts.update(cx, |host, cx| {
                    host.notify(
                        crate::gpui_client::ui::NotificationSpec::Toast(
                            Toast::new(feedback.message.clone(), ToastPosition::BottomRight)
                                .for_session(session)
                                .with_tone(crate::gpui_client::ui::NotificationTone::Success),
                        ),
                        cx,
                    );
                });
            },
        ));
        self.mail = Some(mail);
    }

    /// Сохраняет подтверждённое расписание при уходе и возвращает его тому же входу.
    fn sync_calendar(&mut self, cx: &mut Context<Self>) {
        self.calendar_attempts.retain(|session, _| {
            self.shell.accounts().iter().any(|account| {
                &account.session == session && account.status != SessionStatus::SigningOut
            })
        });
        let active = self.selected_session_status() == Some(SessionStatus::Active)
            && self.status().is_none()
            && self.workspace_allowed(cx);
        let session = self.shell.selected().filter(|_| active).cloned();
        if self
            .calendar_snapshot
            .as_ref()
            .is_some_and(|snapshot| Some(snapshot.session()) != session.as_ref())
        {
            self.calendar_snapshot = None;
            log::debug!("event=calendar_snapshot_discarded reason=session_unavailable_or_changed");
        }

        let visible = self.section == TopBarSection::Calendar
            && self.sign_in.is_none()
            && self.licenses.is_none();
        let Some(session) = session.as_ref().filter(|_| visible) else {
            if let Some(calendar) = self.calendar.take() {
                let owner = calendar.read(cx).session();
                let can_save = Some(owner) == session.as_ref();
                let pending_write = self
                    .calendar_attempts
                    .get(owner)
                    .is_some_and(CalendarAttempts::needs_reconcile);
                self.calendar_snapshot = calendar.update(cx, |page, cx| {
                    let mut snapshot = can_save.then(|| page.snapshot()).flatten();
                    // Сервер мог принять запись до закрытия страницы.
                    if pending_write && let Some(snapshot) = &mut snapshot {
                        snapshot.mark_dirty();
                    }
                    page.close(cx);
                    snapshot
                });
                log::debug!(
                    "event=calendar_page_closed snapshot_saved={}",
                    self.calendar_snapshot.is_some()
                );
            }
            return;
        };

        let language = super::preferences::Preferences::read(cx).language;
        if let Some(calendar) = self
            .calendar
            .as_ref()
            .filter(|calendar| calendar.read(cx).session() == session)
        {
            calendar.update(cx, |page, cx| page.set_language(language, cx));
            return;
        }
        if let Some(calendar) = self.calendar.take() {
            calendar.update(cx, |page, cx| page.close(cx));
        }
        let pending = self
            .calendar_attempts
            .entry(session.clone())
            .or_default()
            .clone();
        let runtime = self.runtime.clone();
        let snapshot = self.calendar_snapshot.take();
        let session = session.clone();
        log::debug!(
            "event=calendar_page_opened snapshot_restored={}",
            snapshot.is_some()
        );
        // Запросы нового экрана не могут получить ответ, адресованный прежней странице.
        let page =
            cx.new(|cx| LiveCalendar::new(runtime, session, language, pending, snapshot, cx));
        self.calendar = Some(page);
    }

    /// После восстановления сети помечает скрытые данные или сверяет видимый период.
    fn mark_calendar_for_reconcile(
        &mut self,
        session: Option<&AccountSession>,
        cx: &mut Context<Self>,
    ) {
        if let Some(snapshot) = self
            .calendar_snapshot
            .as_mut()
            .filter(|snapshot| session.is_none_or(|session| snapshot.session() == session))
        {
            snapshot.mark_dirty();
        }
        if let Some(calendar) = self
            .calendar
            .as_ref()
            .filter(|calendar| session.is_none_or(|session| calendar.read(cx).session() == session))
        {
            calendar.update(cx, |page, cx| page.refresh_from_server(cx));
        }
    }

    /// Читает состояние выбранной сессии из полного снимка авторизации.
    fn selected_session_status(&self) -> Option<SessionStatus> {
        let session = self.shell.selected()?;
        self.shell
            .accounts()
            .iter()
            .find(|account| &account.session == session)
            .map(|account| account.status)
    }

    /// Открывает лицензионный реестр в рабочей области и закрывает сайдбар версии.
    fn open_licenses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message_navigation = None;
        let client = cx.weak_entity();
        let licenses = cx.new(|cx| Licenses::new(client, cx));
        self.licenses = Some(licenses.clone());
        self.right_panel
            .update(cx, |panel, cx| panel.close_all(window, cx));
        licenses.read(cx).focus_search(window, cx);
        self.sync_right_panel_context(cx);
        self.sync_conversation_avatar_visibility(cx);
        self.sync_activity(cx);
        self.sync_mail(cx);
        self.sync_calendar(cx);
        cx.notify();
    }

    /// Возвращает рабочий экран с фокусом на кнопке аккаунта.
    fn close_licenses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.licenses = None;
        window.focus(&self.top_bar.read(cx).profile_focus());
        self.sync_right_panel_context(cx);
        self.sync_conversation_avatar_visibility(cx);
        self.sync_activity(cx);
        self.sync_mail(cx);
        self.sync_calendar(cx);
        cx.notify();
        window.refresh();
    }

    /// Выключает подписки на фото при уходе из рабочей области, сохраняя состояние разговора.
    fn sync_conversation_avatar_visibility(&self, cx: &mut Context<Self>) {
        if let Some(conversation) = &self.conversation {
            let visible = self.section == TopBarSection::Chats
                && self.licenses.is_none()
                && self.sign_in.is_none()
                && self.status().is_none();
            let address = self.shell.conversation();
            conversation.update(cx, |view, cx| {
                view.set_avatars_visible(visible && address == Some(view.address()), cx);
            });
        }
    }

    /// Проверяет, видна ли история под слоями рабочего окна.
    fn conversation_read_surface_visible(&self, window: &Window, app: &gpui::App) -> bool {
        self.section == TopBarSection::Chats
            && self.licenses.is_none()
            && self.sign_in.is_none()
            && self.status().is_none()
            && !self.right_panel.read(app).blocks_reading(window)
            && !self.sidebar.read(app).folder_dialog().read(app).is_open()
    }

    /// Передаёт истории, осталась ли она открытой и видимой под слоями рабочего окна.
    fn sync_conversation_read_visibility(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(conversation) = &self.conversation {
            let visible = self.conversation_read_surface_visible(window, cx);
            let address = self.shell.conversation();
            conversation.update(cx, |view, cx| {
                view.set_read_surface_visible(visible && address == Some(view.address()), cx);
            });
        }
    }

    /// Запоминает опору старого экрана перед тем, как заменить его новым адресом.
    fn save_history_position(&mut self, cx: &Context<Self>) {
        let Some(conversation) = &self.conversation else {
            return;
        };
        let view = conversation.read(cx);
        let address = view.address();
        if keeps_session(
            self.shell.accounts(),
            &address.route.owner,
            address.generation,
        ) && let Some(anchor) = view.reading_position()
        {
            self.history_positions.save(address, anchor);
        }
    }

    /// Снимает подписки со старого разговора до замены его маршрута или входа.
    fn release_old_conversation_avatars(&self, cx: &mut Context<Self>) {
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |view, cx| {
                view.set_avatars_visible(false, cx);
                view.set_read_surface_visible(false, cx);
            });
        }
    }

    /// Привязывает стек к входу и открытому разговору в видимом разделе.
    fn sync_right_panel_context(&self, cx: &mut Context<Self>) {
        super::preferences::Preferences::select(
            cx,
            self.shell.selected().map(|session| &session.owner),
        );
        let account = self
            .status()
            .is_none()
            .then(|| self.shell.selected())
            .flatten();
        let conversation = (self.section == TopBarSection::Chats && self.licenses.is_none())
            .then(|| self.shell.conversation())
            .flatten();
        self.right_panel.update(cx, |panel, cx| {
            panel.set_context(account, conversation, cx);
        });
    }

    /// Передаёт запрос профиля общему стеку с фокусом кнопки в шапке.
    fn open_requested_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.profile_requested.take()
            && self.shell.selected() == Some(&session)
            && self.sign_in.is_none()
            && self.status().is_none()
            && !self.selected_requires_recovery()
        {
            let opener = self.top_bar.read(cx).profile_focus();
            let services = self.profile_services(&session, cx);
            Profile::toggle(&self.right_panel, session, opener, services, window, cx);
        }
    }

    /// Передаёт действия собственного профиля существующим маршрутам рабочего окна.
    fn open_requested_details_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(intent) = self.details_profile_requested.take() else {
            return;
        };
        let Some(session) = self.shell.selected().cloned() else {
            return;
        };
        if self.shell.conversation() != Some(&intent.address)
            || self.sign_in.is_some()
            || self.status().is_some()
            || !self
                .conversation
                .as_ref()
                .is_some_and(|view| view.read(cx).details_active(cx))
        {
            return;
        }
        match intent.action {
            DetailsProfileAction::Favorites => self.open_favorites(session, window, cx),
            DetailsProfileAction::Edit => {
                let services = self.profile_services(&session, cx);
                Profile::open_personal(
                    &self.right_panel,
                    intent.address,
                    session,
                    intent.opener,
                    services,
                    window,
                    cx,
                );
            }
        }
    }

    /// Передаёт панели профиль и известную подпись именно выбранного входа.
    fn profile_services(&self, session: &AccountSession, cx: &Context<Self>) -> ProfileServices {
        let account_label = self
            .shell
            .accounts()
            .iter()
            .find(|account| &account.session == session)
            .and_then(|account| self.known_account_label(account))
            .unwrap_or_default()
            .to_owned();
        ProfileServices {
            runtime: self.runtime.clone(),
            sidebar: self.sidebar.downgrade(),
            client: cx.weak_entity(),
            account_label,
            details: self
                .profile_details
                .as_ref()
                .filter(|_| self.profile_subject.as_ref() == Some(session))
                .cloned(),
        }
    }

    /// Передаёт шапке изображение активного входа из общей подписки аватара.
    fn sync_profile_avatar(&mut self, cx: &mut Context<Self>) {
        let active = self
            .shell
            .selected()
            .filter(|_| self.sign_in.is_none() && self.status().is_none());
        let avatar = if let Some((session, id)) =
            active.and_then(|session| Some((session, session.user_uuid()?)))
        {
            self.profile_avatar
                .refresh([id], &self.runtime, session, cx);
            match self.profile_avatar.image(id, cx) {
                Some(gpui::ImageSource::Render(image)) => Some((session.clone(), image)),
                _ => None,
            }
        } else {
            self.profile_avatar.clear();
            None
        };
        self.top_bar
            .update(cx, |bar, cx| bar.set_profile_avatar(avatar, cx));
    }

    /// Показывает профиль справочника сразу и принимает почту только для актуального чтения.
    fn sync_profile_details(&mut self, cx: &mut Context<Self>) {
        let session = self
            .shell
            .selected()
            .filter(|session| {
                self.status().is_none()
                    && self.sign_in.is_none()
                    && self.selected_session_status() == Some(SessionStatus::Active)
                    && session.user_uuid().is_some()
            })
            .cloned();
        if self.profile_subject == session {
            return;
        }
        self.profile_subject = session.clone();
        self.profile_read = self.profile_read.wrapping_add(1);
        self.profile_details = None;
        self.top_bar
            .update(cx, |bar, cx| bar.set_profile_details(None, cx));
        if let Some(session) = session {
            let read = self.profile_read;
            let runtime = self.runtime.clone();
            cx.spawn(async move |client, cx| {
                read_account_profile(&runtime, &session, |update| {
                    let _ = client.update(cx, |client, cx| {
                        if client.profile_subject.as_ref() != Some(&session)
                            || client.profile_read != read
                        {
                            return;
                        }
                        client.apply_profile_update(&session, update, cx);
                    });
                })
                .await;
            })
            .detach();
        }
    }

    /// Дополняет уже показанный профиль, сохраняя более свежие имя и статус.
    fn apply_profile_update(
        &mut self,
        session: &AccountSession,
        update: OwnProfileUpdate,
        cx: &mut Context<Self>,
    ) {
        let email = match update {
            OwnProfileUpdate::Profile(profile) if self.profile_details.is_none() => {
                self.set_profile_details(session, profile, cx);
                return;
            }
            OwnProfileUpdate::Profile(profile) => profile.email,
            OwnProfileUpdate::Email(email) => Some(email),
        };
        if let Some(email) = email
            && let Some(mut profile) = self
                .profile_details
                .as_ref()
                .filter(|profile| profile.email.is_none())
                .cloned()
        {
            profile.email = Some(email);
            self.set_profile_details(session, profile, cx);
        }
    }

    /// Сразу показывает подтверждённое состояние в кнопке аккаунта.
    fn set_profile_details(
        &mut self,
        session: &AccountSession,
        mut profile: UserProfile,
        cx: &mut Context<Self>,
    ) {
        if self.shell.selected() == Some(session)
            && self.sign_in.is_none()
            && self.status().is_none()
            && self.selected_session_status() == Some(SessionStatus::Active)
        {
            // Ответ на сохранение статуса может не содержать почту из профиля.
            if profile.email.is_none() && self.profile_subject.as_ref() == Some(session) {
                profile.email = self
                    .profile_details
                    .as_ref()
                    .and_then(|profile| profile.email.clone());
            }
            self.remember_legacy_account_label(
                session,
                profile
                    .email
                    .as_ref()
                    .unwrap_or(&profile.display_name)
                    .clone(),
            );
            self.profile_details = Some(profile.clone());
            self.top_bar.update(cx, |bar, cx| {
                bar.set_profile_details(Some((session.clone(), profile)), cx)
            });
            self.refresh_top_bar_accounts(cx);
        }
    }

    /// Берёт подпись из логина или профиля того же входа, если запись старая.
    fn known_account_label<'a>(&'a self, account: &'a AccountSnapshot) -> Option<&'a str> {
        self.labels
            .get(&account.session.owner.account_id)
            .map(String::as_str)
            .or(account
                .login
                .as_deref()
                .map(str::trim)
                .filter(|login| !login.is_empty()))
            .or_else(|| {
                self.legacy_account_labels
                    .get(&account.session)
                    .and_then(Option::as_deref)
            })
    }

    /// Готовит две строки аккаунта и отдельную подпись состояния для меню.
    fn top_bar_account(&self, account: &AccountSnapshot, locale: Language) -> TopBarAccount {
        let session = &account.session;
        let label = self
            .known_account_label(account)
            .unwrap_or(&session.owner.user_id);
        let status = match account.status {
            SessionStatus::Active => None,
            SessionStatus::Restoring => Some(locale.tr("auth.loginLoading")),
            SessionStatus::TemporarilyUnavailable => Some(locale.tr("desktop.auth.offline")),
            SessionStatus::ReauthenticationRequired | SessionStatus::SigningOut => {
                Some(locale.tr("desktop.auth.required"))
            }
        };
        let host = session.server_host();
        let host = if host.is_empty() {
            &session.owner.organization_id
        } else {
            host
        };
        TopBarAccount {
            session: session.clone(),
            label: label.to_owned().into(),
            detail: format!("{host} · {}", session.owner.project_id).into(),
            status: status.map(Into::into),
            selected: self.shell.selected() == Some(session),
            unread: account.unread,
        }
    }

    /// После подтверждения IAM меняет имя, оставляя последние данные присутствия.
    fn set_profile_name(
        &mut self,
        session: &AccountSession,
        name: String,
        fallback: Option<&UserProfile>,
        cx: &mut Context<Self>,
    ) {
        if self.profile_subject.as_ref() == Some(session)
            && let Some(mut profile) = self.profile_details.as_ref().or(fallback).cloned()
        {
            profile.display_name = name;
            self.set_profile_details(session, profile, cx);
        }
    }

    /// Переключает тему из открытой панели и оставляет панель на новом адресе.
    fn open_details_topic(&mut self, target: &OpenDetailsTopic, cx: &mut Context<Self>) {
        if let Some(effect) = self
            .shell
            .open_details_topic(&target.address, target.topic_id)
        {
            self.apply(Some(effect), cx);
            if let Some(conversation) = &self.conversation {
                conversation.update(cx, Conversation::restore_open_details);
            }
        }
    }

    /// Открывает личку, пока видны исходный разговор и тот же показ карточки.
    fn open_contact_direct(
        &mut self,
        source: &Entity<Conversation>,
        target: &OpenContactDirect,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_allowed(cx)
            || self.section != TopBarSection::Chats
            || self.status().is_some()
            || self.sign_in.is_some()
            || self.licenses.is_some()
            || self.conversation.as_ref() != Some(source)
            || self.shell.conversation() != Some(&target.address)
            || target.address.route.owner != target.session.owner
            || target.address.generation != target.session.generation
        {
            return;
        }
        let Some(panel) = target.panel.upgrade() else {
            return;
        };
        let host = self.right_panel.read(cx);
        if host.current_conversation() != Some(&target.address)
            || host.active_view_revision(panel.entity_id()) != Some(target.revision)
            || !panel.read(cx).can_open_contact_direct(cx)
        {
            return;
        }
        let effect = match target.target {
            ContactDirectTarget::CatalogPeer(user_id) => self.shell.open_conversation_reference(
                &target.address,
                ConversationReference::Contact(user_id),
            ),
            ContactDirectTarget::ConfirmedStream(stream_id) => self.shell.open_confirmed_chat(
                &target.session,
                HistoryScope {
                    stream_id,
                    topic_id: None,
                },
                ChatEntry::Latest,
            ),
        };
        if let Some(effect) = effect {
            self.apply(Some(effect), cx);
        }
    }

    /// Показывает вход после чтения профиля и передаёт окно первой готовой сессии после входа.
    fn reconcile_sign_in(&mut self, cx: &mut Context<Self>) -> Option<ShellEffect> {
        let accounts = self.shell.accounts();
        if let Some(add_account) = &self.add_account {
            if self.status().is_none() {
                let owner = add_account.saved.as_ref()?;
                let session = accounts
                    .iter()
                    .find(|account| {
                        account.status == SessionStatus::Active
                            && account.session.owner == *owner
                            && !add_account.previous.contains(&account.session)
                    })?
                    .session
                    .clone();
                let select = add_account.select_on_success;
                self.add_account = None;
                self.sign_in = None;
                self.restore_focus = Some(ReturnFocus::AccountMenu);
                log::debug!("event=workspace_add_account_finished select={select}");
                return if select {
                    self.open_section(TopBarSection::Chats, cx);
                    self.shell
                        .handle_action(ShellAction::SelectAccount(session))
                } else {
                    None
                };
            }
            self.add_account = None;
            self.sign_in = None;
            self.restore_focus = Some(ReturnFocus::Workspace);
        }
        let show = self.status().is_none() && accounts.is_empty();
        if show {
            if self.sign_in.is_none() {
                self.sign_in = Some(cx.new(|cx| SignIn::new(self.runtime.clone(), None, cx)));
            }
            return None;
        }

        self.sign_in.take()?;
        self.restore_focus = Some(ReturnFocus::Workspace);
        let session = accounts
            .iter()
            .find(|account| account.status == SessionStatus::Active)?
            .session
            .clone();
        self.shell
            .handle_action(ShellAction::SelectAccount(session))
    }

    /// Обновляет подписи и счётчики шапки с учётом выбранного входа и языка.
    fn refresh_top_bar_accounts(&self, cx: &mut Context<Self>) {
        let locale = super::preferences::Preferences::read(cx).language;
        let accounts = self
            .shell
            .accounts()
            .iter()
            .map(|account| self.top_bar_account(account, locale))
            .collect();
        let recovery_required = self.selected_requires_recovery();
        self.top_bar.update(cx, |view, cx| {
            view.set_accounts(accounts, cx);
            view.set_recovery_required(recovery_required, cx);
        });
        self.render_mail_summary(cx);
    }

    /// Возвращает ключ подписи начального состояния или безопасной ошибки.
    fn status(&self) -> Option<&'static str> {
        if let Some(error) = self.startup_error {
            return Some(match error {
                StartupError::Profile => "desktop.startup.profileFailed",
                StartupError::Database => "desktop.startup.databaseFailed",
                StartupError::Worker => "desktop.startup.workerFailed",
                StartupError::TestLogin => "desktop.startup.testLoginFailed",
            });
        }
        if self.stopped {
            return Some("desktop.startup.stopped");
        }
        if !self.ready || !self.received_accounts {
            return Some("desktop.startup.loadingAccounts");
        }
        None
    }

    /// Устанавливает фокус внутри окна, чтобы Tab работал до первого клика.
    fn focus_workspace(&mut self, window: &mut Window, cx: &Context<Self>) {
        match self.restore_focus.take() {
            Some(ReturnFocus::AccountMenu) => self.top_bar.read(cx).focus_account_menu(window),
            Some(_) => window.focus(&self.initial_focus),
            None if window.focused(cx).is_none() => window.focus(&self.initial_focus),
            None => {}
        }
    }
}

impl Render for Client {
    /// Показывает форму входа или рабочую область с выбранным аккаунтом.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.notification_groups.window = Some(window.window_handle());
        if !self.sidebar_visible || self.section != TopBarSection::Chats {
            self.sidebar_resize.cancel(window, cx);
        }
        if !self.workspace_allowed(cx) {
            let palette = Palette::for_window(window, cx);
            let locale = super::preferences::Preferences::read(cx).language;
            if let Some(blocking) =
                updates::UpdateCheck::blocking_view(&self.updates, palette, locale, window, cx)
            {
                let root = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(super::ui::track_focus_input(cx))
                    .bg(palette.background)
                    .text_color(palette.text)
                    .track_focus(&self.initial_focus)
                    .on_action(next_control)
                    .on_action(previous_control)
                    .children(WindowHeader::render(window, cx, palette))
                    .child(blocking.flex_1().min_h_0());
                return WindowHeader::frame(root, window, cx);
            }
        }
        self.focus_workspace(window, cx);
        self.sync_profile_avatar(cx);
        self.sync_profile_details(cx);
        RightPanel::restore_focus(&self.right_panel, window, cx);
        self.sync_recovery_modal(window, cx);
        self.open_pending_sidebar_details(window, cx);
        self.open_requested_new_channel(window, cx);
        self.open_requested_profile(window, cx);
        self.open_requested_details_profile(window, cx);
        self.open_requested_encrypted_channel(window, cx);
        self.sync_conversation_read_visibility(window, cx);
        let palette = Palette::for_window(window, cx);
        #[cfg(feature = "livekit-calls")]
        if self.call.as_ref().is_some_and(|call| {
            self.selected_session_status() != Some(SessionStatus::Active)
                || !self
                    .shell
                    .selected()
                    .is_some_and(|session| call.belongs_to(session))
        }) {
            if self
                .call
                .as_mut()
                .is_some_and(|call| call.stop_for_session_change())
            {
                if let Some(mut call) = self.call.take() {
                    call.release_images(cx);
                }
            }
        }
        #[cfg(feature = "livekit-calls")]
        if let Some(call) = self.call.as_ref().filter(|call| !call.minimized) {
            if !call.separate {
                return WindowHeader::frame(call.render(palette, window, cx, true), window, cx);
            }
        }
        let content = self.render_content(palette, window, cx);
        WindowHeader::frame(content, window, cx)
    }
}

impl Client {
    /// Раскладывает экран внутри окна под системной полосой.
    fn render_content(
        &mut self,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let locale = super::preferences::Preferences::read(cx).language;
        #[cfg(feature = "livekit-calls")]
        self.refresh_call_avatars(cx);
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .child(super::ui::track_focus_input(cx))
            .bg(palette.background)
            .text_color(palette.text)
            .track_focus(&self.initial_focus)
            .capture_any_mouse_down(cx.listener(|client, _, _, cx| client.idle_activity(cx)))
            .on_mouse_move(cx.listener(|client, _, _, cx| client.idle_activity(cx)))
            .on_scroll_wheel(cx.listener(|client, _, _, cx| client.idle_activity(cx)))
            .on_action(next_control)
            .on_action(previous_control)
            .on_action(cx.listener(|client, _: &super::NextArea, window, cx| {
                client.move_focus_area(false, window, cx);
            }))
            .on_action(cx.listener(|client, _: &super::PreviousArea, window, cx| {
                client.move_focus_area(true, window, cx);
            }))
            .on_action(cx.listener(|client, _: &Back, window, cx| {
                client
                    .right_panel
                    .update(cx, |panel, cx| panel.back(window, cx));
            }))
            .on_action(cx.listener(|client, _: &CloseAll, window, cx| {
                client
                    .right_panel
                    .update(cx, |panel, cx| panel.close_all(window, cx));
            }))
            .children(WindowHeader::render(window, cx, palette));
        if let Some(sign_in) = &self.sign_in {
            return root
                .children(self.toasts.read(cx).banner(palette))
                .children(updates::UpdateCheck::notice(
                    &self.updates,
                    palette,
                    locale,
                    cx,
                ))
                .child(div().flex().flex_1().min_h_0().child(sign_in.clone()))
                .child(ToastHost::frame(
                    self.toasts.clone(),
                    WindowHeader::height(window, cx).unwrap_or_default() + px(8.),
                    px(12.),
                ));
        }

        let requires_login = self.selected_requires_recovery();
        if let Some(licenses) = &self.licenses
            && !requires_login
        {
            return root.child(div().flex().flex_1().min_h_0().child(licenses.clone()));
        }

        let route_error = self.shell.route_error();
        let status = self.status();
        self.sync_notification_inbox(window, cx);
        let content = if let Some(status) = status {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(label(palette, TextRole::Label, locale.tr(status)))
                .into_any_element()
        } else if requires_login {
            div()
                .track_focus(&self.main_zone)
                .size_full()
                .children(self.inline_recovery())
                .into_any_element()
        } else if let Some(calendar) = &self.calendar {
            div()
                .id("workspace-section-calendar")
                .debug_selector(|| "workspace-section-calendar".to_owned())
                .relative()
                .track_focus(&self.main_zone)
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(calendar.clone())
                .children(RightPanel::frame(&self.right_panel, palette, window, cx))
                .into_any_element()
        } else if let Some(mail) = &self.mail {
            div()
                .relative()
                .track_focus(&self.main_zone)
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(mail.clone())
                .children(RightPanel::frame(&self.right_panel, palette, window, cx))
                .into_any_element()
        } else if self.section != TopBarSection::Chats {
            let section = self.section;
            let title = if section == TopBarSection::Mail {
                locale.tr(match self.selected_session_status() {
                    Some(SessionStatus::Restoring) => "mail.page.restoringSession",
                    Some(SessionStatus::TemporarilyUnavailable) => "mail.page.temporarySession",
                    Some(SessionStatus::SigningOut) => "mail.page.signingOut",
                    _ => "mail.page.sessionUnavailable",
                })
            } else {
                section.localized_title(cx)
            };
            div()
                .relative()
                .track_focus(&self.main_zone)
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(
                    label(palette, TextRole::Heading, title)
                        .id("workspace-section")
                        .debug_selector(move || format!("workspace-section-{}", section.id()))
                        .flex_1()
                        .min_w_0()
                        .p_4(),
                )
                .children(RightPanel::frame(&self.right_panel, palette, window, cx))
                .into_any_element()
        } else {
            let viewport_width = window.viewport_size().width;
            let rail = px(self.sidebar.read(cx).folder_rail_width());
            let dock = self.right_panel.read(cx).docked_width(window);
            // С пристыкованной правой панелью сохраняем место под редактор, как в узком окне.
            let docked_maximum = (dock > px(0.)).then_some(
                viewport_width - rail - px(PANEL_GAP + DOCKED_CONVERSATION_MIN_WIDTH) - dock,
            );
            let catalog_bounds = sidebar_width::bounds(viewport_width, docked_maximum);
            let sidebar_bounds = (*catalog_bounds.start() + rail)..=(*catalog_bounds.end() + rail);
            let sidebar_width = self
                .sidebar_resize
                .preview_width()
                .unwrap_or_else(|| self.sidebar_width.preferred() + rail)
                .round()
                .clamp(*sidebar_bounds.start(), *sidebar_bounds.end());
            let catalog_extent = if self.sidebar_visible {
                sidebar_width + px(PANEL_GAP)
            } else {
                px(0.)
            };
            let encrypted_history = self.conversation.as_ref().is_some_and(|conversation| {
                let conversation = conversation.read(cx);
                conversation.set_view_width(viewport_width - catalog_extent - dock);
                conversation.has_encrypted_history()
            });
            let sidebar = AnyView::from(self.sidebar.clone());
            let sidebar = if encrypted_history {
                sidebar.cached(StyleRefinement::default().w_full().h_full())
            } else {
                sidebar
            };
            let empty = div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(label(
                    palette,
                    TextRole::Body,
                    locale.tr("desktop.conversation.select"),
                ));
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .gap(px(PANEL_GAP))
                .when(self.sidebar_visible, |layout| {
                    let client = cx.weak_entity();
                    let language = self.shell.selected().map_or(locale, |session| {
                        super::preferences::Preferences::read_for(cx, &session.owner).language
                    });
                    layout.child(resizable_panel(
                        div()
                            .id("workspace-sidebar-and-folders")
                            .track_focus(&self.sidebar_zone),
                        sidebar_width,
                        {
                            #[cfg(feature = "livekit-calls")]
                            {
                                let rail = self.sidebar.read(cx).folder_rail_width();
                                div()
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .child(div().flex_1().min_h_0().child(sidebar))
                                    .children(
                                        self.minimized_call_card(
                                            palette,
                                            sidebar_width - px(rail),
                                            cx,
                                        )
                                        .map(|card| div().flex_none().pl(px(rail)).child(card)),
                                    )
                            }
                            #[cfg(not(feature = "livekit-calls"))]
                            {
                                sidebar
                            }
                        },
                        Some(PanelResize {
                            id: "workspace-sidebar-resize",
                            handle: &self.sidebar_resize,
                            edge: ResizeEdge::Right,
                            bounds: sidebar_bounds,
                            label: language.tr("desktop.sidebar.resize").into(),
                            palette,
                            on_resize: Rc::new(move |width, commit, _, app| {
                                let _ = client.update(app, |view, cx| {
                                    if !view.sidebar_visible || view.section != TopBarSection::Chats
                                    {
                                        return;
                                    }
                                    if commit {
                                        // Рейка следует за своим режимом и не входит в настройку ширины.
                                        let rail = px(view.sidebar.read(cx).folder_rail_width());
                                        view.sidebar_width.commit(width - rail);
                                    }
                                    cx.notify();
                                });
                            }),
                        }),
                        window,
                    ))
                })
                .child(
                    div()
                        .id("workspace-conversation-panel")
                        .track_focus(&self.main_zone)
                        .debug_selector(|| "workspace-conversation-panel".into())
                        .relative()
                        .flex()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .overflow_hidden()
                        .map(|view| match &self.conversation {
                            Some(conversation) => view.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(conversation.clone()),
                            ),
                            None => match self.shell.activity() {
                                Some(address) => {
                                    view.child(self.render_activity(address, palette, cx))
                                }
                                None => view.child(empty.flex_1().min_w_0()),
                            },
                        })
                        .children(RightPanel::frame(&self.right_panel, palette, window, cx)),
                )
                .into_any_element()
        };

        root.child(
            div()
                .flex_none()
                .track_focus(&self.top_zone)
                .child(self.top_bar.clone()),
        )
        .children(self.toasts.read(cx).banner(palette))
        .children(updates::UpdateCheck::notice(
            &self.updates,
            palette,
            locale,
            cx,
        ))
        .children(route_error.map(|error| {
            let key = match error {
                NotificationRouteError::InactiveSession => "desktop.notifications.inactiveAccount",
                NotificationRouteError::TargetUnavailable => {
                    "desktop.notifications.unavailableMessage"
                }
                NotificationRouteError::LookupFailed => "desktop.notifications.openFailed",
            };
            label(palette, TextRole::Body, locale.tr(key))
                .p_2()
                .text_color(palette.danger)
        }))
        .children(self.render_message_navigation_problem(palette, cx))
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .pt(px(PANEL_GAP))
                .child(content),
        )
        .children({
            #[cfg(feature = "livekit-calls")]
            {
                if self.section != TopBarSection::Chats || !self.sidebar_visible {
                    self.minimized_call_card(palette, px(315.), cx)
                        .map(|card| div().flex_none().w(px(315.)).child(card))
                } else {
                    None
                }
            }
            #[cfg(not(feature = "livekit-calls"))]
            {
                None::<Div>
            }
        })
        .child(ToastHost::frame(
            self.toasts.clone(),
            WindowHeader::height(window, cx).unwrap_or_default() + px(TopBar::HEIGHT + 8.),
            px(12.),
        ))
        .child(self.sidebar.read(cx).folder_dialog())
        .children(RightPanel::modal_frame(&self.right_panel, window, cx))
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use std::sync::Arc;

    use gpui::{Modifiers, TestAppContext, px, size};
    use uuid::Uuid;
    use workspace_core::{
        bootstrap::{ChatList, ChatListStatus},
        context::{OwnerContext, SessionGeneration},
        messenger::catalog::Chat,
    };

    use super::*;
    use crate::gpui_client::{
        bind_keys,
        contracts::{AccountSession, AccountSnapshot},
        preferences::Preferences,
    };

    /// Снятие стартовой блокировки открывает профиль, который worker ещё не читал.
    #[test]
    fn unlocking_initial_policy_releases_startup_gate() {
        assert_eq!(
            policy_unlock_action(true, false, false),
            PolicyUnlockAction::ReleaseStartup
        );
    }

    /// Позднее снятие блокировки разрешает перезапуск только после штатной остановки.
    #[test]
    fn unlocking_runtime_policy_waits_for_shutdown_before_restart() {
        assert_eq!(
            policy_unlock_action(true, true, false),
            PolicyUnlockAction::None
        );
        assert_eq!(
            policy_unlock_action(true, true, true),
            PolicyUnlockAction::Restart
        );
    }

    /// Команды оболочки закрыты до решения политики и при обязательном обновлении.
    #[test]
    fn policy_gate_rejects_shell_actions_until_workspace_is_allowed() {
        assert!(!policy_allows_workspace(true, false));
        assert!(!policy_allows_workspace(false, true));
        assert!(policy_allows_workspace(false, false));
    }

    /// Проверка политики без профиля оставляет обычный тестовый worker доступным.
    #[gpui::test]
    fn update_observer_preserves_test_entry_without_profile(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        cx.update(|app| Preferences::install(directory.path(), app));
        let (runtime, _events) = RuntimeClient::start_in(directory.path().into()).unwrap();
        let (client, ui) =
            cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.updates.update(cx, |updates, cx| {
                    updates.status = updates::Status::Current;
                    cx.notify();
                });
            });
        });
        ui.run_until_parked();
        assert!(ui.read(|app| client.read(app).policy_initial_released));
        futures::executor::block_on(runtime.shutdown());
    }

    /// Готовит один временный вход, который показывается в новом окне.
    fn account(name: &str) -> AccountSnapshot {
        AccountSnapshot {
            session: AccountSession {
                owner: OwnerContext {
                    account_id: AccountId(name.to_owned()),
                    server: "https://workspace.test".to_owned(),
                    organization_id: "org".to_owned(),
                    project_id: "project".to_owned(),
                    user_id: Uuid::from_u128(1).to_string(),
                },
                generation: SessionGeneration(1),
            },
            login: Some(name.to_owned()),
            status: SessionStatus::Active,
            unread: None,
        }
    }

    /// Меняет ширину в рабочем окне и восстанавливает выбор после сужения и открытия нового окна.
    #[gpui::test]
    fn chat_sidebar_resizes_and_restores_profile_width(cx: &mut TestAppContext) {
        use gpui::{MouseButton, VisualTestContext, point};

        const HANDLE: &str = "workspace-sidebar-resize";
        const CATALOG: &str = "workspace-sidebar-panel";
        const CONVERSATION: &str = "workspace-conversation-panel";
        const TOGGLE_SIDEBAR: &str = "alt-shift-j";

        /// Открывает рабочее окно с одним готовым входом и тем же путём профиля.
        fn open<'a>(
            cx: &'a mut TestAppContext,
            runtime: &RuntimeClient,
            profile: &std::path::Path,
        ) -> (Entity<Client>, &'a mut VisualTestContext) {
            let (client, ui) = cx.add_window_view(|_, cx| {
                Client::new_with_profile(Options::default(), runtime.clone(), profile.into(), cx)
            });
            ui.update(|_, app| {
                Client::install_settings_input(&client, app);
                client.update(app, |view, cx| {
                    view.handle_ready(Ok(()), cx);
                    view.handle_runtime(RuntimeEvent::Accounts(vec![account("a")]), cx);
                });
                Preferences::update(app, |settings| {
                    settings
                        .hotkeys
                        .insert("interface.sidebar".into(), Some(TOGGLE_SIDEBAR.into()));
                })
                .unwrap();
            });
            (client, ui)
        }

        let profile = tempfile::tempdir().unwrap();
        cx.update(|app| {
            bind_keys(app);
            Preferences::install(profile.path(), app);
        });
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let (client, ui) = open(cx, &runtime, profile.path());
        let layout = |ui: &mut VisualTestContext, width: f32, catalog_width: f32| {
            let catalog = ui.debug_bounds(CATALOG).unwrap();
            let conversation = ui.debug_bounds(CONVERSATION).unwrap();
            assert_eq!(catalog.size.width, px(catalog_width));
            assert_eq!(conversation.left(), catalog.right() + px(PANEL_GAP));
            assert_eq!(conversation.right(), px(width));
            catalog.left()
        };

        ui.simulate_resize(size(px(1440.), px(900.)));
        ui.run_until_parked();
        let rail = layout(ui, 1440., 299.);
        let handle = ui.debug_bounds(HANDLE).unwrap().center();
        let outside = point(handle.x + px(100.), px(20.));
        ui.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
        ui.run_until_parked();
        for _ in 0..2 {
            ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
            ui.run_until_parked();
        }
        assert_eq!(layout(ui, 1440., 399.), rail);
        assert_eq!(
            SidebarWidth::load(Some(profile.path())).preferred(),
            px(299.)
        );
        ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        ui.run_until_parked();
        ui.simulate_mouse_move(
            point(outside.x + px(70.), outside.y),
            None,
            Modifiers::none(),
        );
        ui.run_until_parked();
        assert_eq!(layout(ui, 1440., 399.), rail);
        assert_eq!(
            SidebarWidth::load(Some(profile.path())).preferred(),
            px(399.)
        );

        assert!(
            ui.update(|window, app| client.read(app).sidebar_resize.focus().is_focused(window))
        );
        press_key(ui, "right");
        assert_eq!(layout(ui, 1440., 415.), rail);
        press_key(ui, "shift-right");
        assert_eq!(layout(ui, 1440., 455.), rail);
        press_key(ui, "home");
        assert_eq!(layout(ui, 1440., 240.), rail);
        press_key(ui, "end");
        assert_eq!(layout(ui, 1440., 576.), rail);

        ui.simulate_resize(size(px(700.), px(600.)));
        ui.run_until_parked();
        assert_eq!(layout(ui, 700., 280.), rail);
        press_key(ui, TOGGLE_SIDEBAR);
        assert!(!ui.read(|app| client.read(app).sidebar_visible));
        assert_eq!(ui.debug_bounds(CONVERSATION).unwrap().size.width, px(700.));
        press_key(ui, TOGGLE_SIDEBAR);
        assert_eq!(layout(ui, 700., 280.), rail);

        ui.simulate_resize(size(px(1050.), px(900.)));
        ui.run_until_parked();
        assert_eq!(layout(ui, 1050., 420.), rail);
        let profile_button = ui.debug_bounds("workspace-profile-trigger").unwrap();
        ui.simulate_click(profile_button.center(), Modifiers::none());
        ui.run_until_parked();
        let docked_width =
            ui.update(|window, app| client.read(app).right_panel.read(app).docked_width(window));
        assert!(docked_width > px(0.));
        let available = px(1050. - PANEL_GAP - DOCKED_CONVERSATION_MIN_WIDTH) - docked_width - rail;
        assert_eq!(layout(ui, 1050., available.into()), rail);
        press_key(ui, "escape");
        assert_eq!(layout(ui, 1050., 420.), rail);

        ui.simulate_resize(size(px(1440.), px(900.)));
        ui.run_until_parked();
        assert_eq!(layout(ui, 1440., 576.), rail);

        let (reopened_client, reopened) = open(cx, &runtime, profile.path());
        reopened.simulate_resize(size(px(1440.), px(900.)));
        reopened.run_until_parked();
        assert_eq!(layout(reopened, 1440., 576.), rail);

        reopened.simulate_resize(size(px(700.), px(600.)));
        reopened.run_until_parked();
        let edge = reopened.debug_bounds(HANDLE).unwrap().center();
        let narrower = point(edge.x - px(30.), edge.y);
        reopened.simulate_mouse_move(edge, None, Modifiers::none());
        reopened.simulate_click(edge, Modifiers::none());
        reopened.run_until_parked();
        assert_eq!(
            SidebarWidth::load(Some(profile.path())).preferred(),
            px(576.)
        );

        // Если ручка скрылась до отпускания, при возврате видна подтверждённая ширина.
        reopened.simulate_mouse_down(edge, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        reopened.simulate_mouse_move(narrower, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        assert_eq!(layout(reopened, 700., 250.), rail);
        press_key(reopened, TOGGLE_SIDEBAR);
        reopened.read(|app| {
            let view = reopened_client.read(app);
            assert!(!view.sidebar_visible);
            assert!(view.sidebar_resize.preview_width().is_none());
        });
        assert_eq!(
            reopened.debug_bounds(CONVERSATION).unwrap().size.width,
            px(700.)
        );
        reopened.simulate_mouse_up(narrower, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        press_key(reopened, TOGGLE_SIDEBAR);
        assert_eq!(layout(reopened, 700., 280.), rail);
        assert_eq!(
            SidebarWidth::load(Some(profile.path())).preferred(),
            px(576.)
        );

        // Явное перетаскивание обратно к видимому пределу становится новым выбором.
        reopened.simulate_mouse_down(edge, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        reopened.simulate_mouse_move(narrower, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        assert_eq!(layout(reopened, 700., 250.), rail);
        reopened.simulate_mouse_move(edge, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        assert_eq!(layout(reopened, 700., 280.), rail);
        reopened.simulate_mouse_up(edge, MouseButton::Left, Modifiers::none());
        reopened.run_until_parked();
        assert_eq!(
            SidebarWidth::load(Some(profile.path())).preferred(),
            px(280.)
        );

        reopened.simulate_resize(size(px(1440.), px(900.)));
        reopened.run_until_parked();
        assert_eq!(layout(reopened, 1440., 280.), rail);
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Проверяет локализацию и точное число для экранного диктора.
    #[test]
    fn taskbar_badge_description_uses_exact_count_and_selected_language() {
        use crate::gpui_client::preferences::Language;
        use crate::platform::dock_badge::BadgeState::{Count, Dot, Hidden};

        assert_eq!(
            Client::taskbar_badge_description(Count(123), Language::En),
            "Unread: 123"
        );
        assert_eq!(
            Client::taskbar_badge_description(Count(123), Language::Ru),
            "Непрочитанных: 123"
        );
        assert_eq!(
            Client::taskbar_badge_description(Dot, Language::En),
            "Unread items in another organization"
        );
        assert_eq!(
            Client::taskbar_badge_description(Dot, Language::Ru),
            "Есть непрочитанное в другой организации"
        );
        assert!(Client::taskbar_badge_description(Hidden, Language::Ru).is_empty());
    }

    /// Проверяет смену владельца индикатора, старое поколение и очистку после завершения worker.
    #[gpui::test]
    fn dock_badge_follows_shell_selection_and_runtime_lifecycle(cx: &mut TestAppContext) {
        use crate::platform::dock_badge::BadgeState::{Count, Dot, Hidden};
        use workspace_core::sync::{SyncChange, SyncUpdate};

        let directory = tempfile::tempdir().unwrap();
        cx.update(|app| Preferences::install(directory.path(), app));
        let (runtime, _events) = RuntimeClient::start_in(directory.path().into()).unwrap();
        let mut a = account("a");
        a.unread = Some(3);
        let mut b = account("b");
        b.session.owner.organization_id = "other-org".into();
        b.unread = Some(0);
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(a.session.owner.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                let state = |view: &Client| view.dock_badge.as_ref().unwrap().state();
                view.handle_runtime(RuntimeEvent::Accounts(vec![a.clone(), b.clone()]), cx);
                assert_eq!(state(view), Count(3));
                view.handle_action(ShellAction::SelectAccount(b.session.clone()), cx);
                assert_eq!(state(view), Dot);

                let mut new_a = a.clone();
                new_a.session.generation = SessionGeneration(2);
                new_a.unread = None;
                view.handle_runtime(RuntimeEvent::Accounts(vec![new_a, b.clone()]), cx);
                assert_eq!(state(view), Hidden);
                for (generation, expected) in [
                    (SessionGeneration(0), Hidden),
                    (b.session.generation, Count(8)),
                ] {
                    view.handle_runtime(
                        RuntimeEvent::Sync(SyncUpdate {
                            context: b.session.owner.clone(),
                            generation,
                            change: SyncChange::Unread(8),
                        }),
                        cx,
                    );
                    assert_eq!(state(view), expected);
                }
                view.handle_runtime(RuntimeEvent::Stopped(RuntimeExit::Failed), cx);
                assert!(view.dock_badge.is_none());
            });
        });
        futures::executor::block_on(runtime.shutdown());
    }

    /// Подменяет ответы системы для проверки списка в рабочем окне.
    struct MockNotificationPermission {
        status: crate::platform::notifications::NotificationPermission, // Текущий ответ macOS.
        requesting: bool,               // Ждём ответа в системном диалоге.
        requests: u32,                  // Сколько намерений дошло от кнопки до адаптера.
        settings: std::cell::Cell<u32>, // Сколько раз пользователь открывал настройки.
    }

    impl gpui::Global for MockNotificationPermission {}

    /// Открывает действия по кнопке, проверяет смену статуса и сохранение раскладки чатов.
    #[gpui::test]
    fn notification_permission_inbox_keeps_actions_until_the_system_enables_them(
        cx: &mut TestAppContext,
    ) {
        use super::notifications::NotificationPermissionActions;
        use crate::platform::notifications::NotificationPermission;

        cx.update(|app| {
            bind_keys(app);
            app.set_global(MockNotificationPermission {
                status: NotificationPermission::NeedsPermission,
                requesting: false,
                requests: 0,
                settings: Default::default(),
            });
        });
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let saved = account("A");
        let (client, ui) = cx.add_window_view(|_, cx| {
            let mut client = Client::new(Options::default(), runtime.clone(), cx);
            client.notification_inbox.permission = NotificationPermissionActions {
                status: |app| {
                    let state = app.global::<MockNotificationPermission>();
                    (Some(state.status), state.requesting)
                },
                request: |app| {
                    let state = app.global_mut::<MockNotificationPermission>();
                    state.requests += 1;
                    state.requesting = true;
                    app.refresh_windows();
                },
                open_settings: |app| {
                    let counter = &app.global::<MockNotificationPermission>().settings;
                    counter.set(counter.get() + 1);
                    false
                },
            };
            client.ready = true;
            client.handle_runtime(RuntimeEvent::Accounts(vec![saved]), cx);
            client
        });
        ui.simulate_resize(size(px(700.), px(600.)));
        ui.run_until_parked();
        let bell = ui.debug_bounds("workspace-notifications-trigger").unwrap();
        let profile_button = ui.debug_bounds("workspace-profile-trigger").unwrap();
        let gap = profile_button.left() - bell.right();
        assert!((px(0.)..=px(12.)).contains(&gap));
        let sidebar = ui.debug_bounds("workspace-sidebar-panel").unwrap();
        let action = "workspace-notification-action-desktop-permission";
        assert!(ui.debug_bounds("workspace-notifications-count").is_some());
        assert!(ui.debug_bounds(action).is_none());
        ui.simulate_click(bell.center(), Modifiers::none());
        ui.run_until_parked();
        assert_eq!(ui.debug_bounds("workspace-sidebar-panel"), Some(sidebar));
        assert_eq!(
            ui.read(|app| app.global::<MockNotificationPermission>().requests),
            0
        );

        let button = ui.debug_bounds(action).unwrap();
        let popover = ui.debug_bounds("workspace-notifications-popover").unwrap();
        assert!(popover.top() < button.top() && button.bottom() < popover.bottom());
        ui.simulate_click(button.center(), Modifiers::none());
        ui.run_until_parked();
        ui.simulate_click(button.center(), Modifiers::none());
        assert_eq!(
            ui.read(|app| app.global::<MockNotificationPermission>().requests),
            1
        );

        ui.update(|_, app| {
            let state = app.global_mut::<MockNotificationPermission>();
            state.status = NotificationPermission::NeedsSettings;
            state.requesting = false;
            app.refresh_windows();
        });
        ui.run_until_parked();
        let button = ui.debug_bounds(action).unwrap();
        ui.simulate_click(button.center(), Modifiers::none());
        ui.run_until_parked();
        assert_eq!(
            ui.read(|app| app.global::<MockNotificationPermission>().settings.get()),
            1
        );

        ui.update(|window, app| {
            app.global_mut::<MockNotificationPermission>().status = NotificationPermission::Enabled;
            window.refresh();
            window.draw(app).clear();
        });
        ui.run_until_parked();
        assert!(ui.update(|window, app| {
            client
                .read(app)
                .top_bar
                .read(app)
                .profile_focus()
                .is_focused(window)
        }));
        assert_eq!(ui.debug_bounds("workspace-sidebar-panel"), Some(sidebar));
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Добавляет второй аккаунт и проверяет восстановление меню, подписи и сохранение обоих входов.
    #[gpui::test]
    fn account_menu_adds_another_login_and_keeps_the_first(cx: &mut TestAppContext) {
        use crate::platform::JsonAccountStore;
        use workspace_core::auth::AccountStore;

        let wait_for = |ui: &mut gpui::VisualTestContext, selector: &'static str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                ui.run_until_parked();
                if ui.debug_bounds(selector).is_some() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "Пункт не виден: {selector}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };

        let directory = tempfile::tempdir().unwrap();
        let (runtime, events) = RuntimeClient::start_sign_in_for_test(directory.path().into());
        let first = futures::executor::block_on(async {
            runtime.ready().await.unwrap();
            let attempt = runtime
                .begin_login(
                    "https://127.0.0.1:1".into(),
                    "login-test-user".into(),
                    "test-password".into(),
                    Some("123456".into()),
                )
                .await
                .unwrap();
            runtime
                .complete_login(attempt.id(), "test-project".into())
                .await
                .unwrap()
        });

        cx.update(bind_keys);
        let (client, ui) =
            cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
        ui.simulate_resize(size(px(700.), px(600.)));
        ui.update(|_, app| {
            let subscription = events.attach(&client, app, Client::handle_runtime);
            client.update(app, |client, cx| client.attach(subscription, cx));
        });
        wait_for(ui, "workspace-account-menu-trigger");
        let trigger = ui.debug_bounds("workspace-account-menu-trigger").unwrap();
        ui.simulate_click(trigger.center(), Modifiers::none());
        wait_for(ui, "workspace-add-account");
        let row = ui.debug_bounds("workspace-add-account").unwrap();
        ui.simulate_click(row.center(), Modifiers::none());
        wait_for(ui, "sign-in-back");
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();

        // После отмены клавиатура снова открывает меню, а End выбирает действие под аккаунтами.
        assert!(ui.read(|app| client.read(app).sign_in.is_none()));
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().unwrap().owner.clone()),
            first
        );
        press_key(ui, "enter");
        ui.simulate_keystrokes("end");
        press_key(ui, "enter");
        assert!(ui.read(|app| client.read(app).sign_in.is_some()));
        ui.simulate_input("https://127.0.0.1:1");
        ui.simulate_keystrokes("enter");
        wait_for(ui, "sign-in-login");
        ui.simulate_input("second-login-test-user");
        ui.simulate_keystrokes("tab");
        ui.simulate_input("test-password");
        ui.simulate_keystrokes("enter");
        wait_for(ui, "sign-in-otp");
        ui.simulate_input("123456");
        ui.simulate_keystrokes("enter");
        wait_for(ui, "sign-in-project-1");
        let submit = ui.debug_bounds("sign-in-submit").unwrap();
        ui.simulate_click(submit.center(), Modifiers::none());
        wait_for(ui, "workspace-account-1");
        assert!(ui.read(|app| client.read(app).sign_in.is_none()));
        assert_eq!(
            ui.read(|app| client
                .read(app)
                .shell
                .selected()
                .unwrap()
                .owner
                .user_id
                .clone()),
            "second-login-test-user",
        );
        let trigger = ui.debug_bounds("workspace-account-menu-trigger").unwrap();
        ui.simulate_click(trigger.center(), Modifiers::none());
        wait_for(ui, "workspace-account-menu-row-0");
        wait_for(ui, "workspace-account-menu-row-1");
        let labels = ui.read(|app| {
            let client = client.read(app);
            client
                .shell
                .accounts()
                .iter()
                .map(|account| {
                    let row = client.top_bar_account(account, Language::En);
                    (row.label.to_string(), row.detail.to_string())
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        });
        assert_eq!(
            labels,
            std::collections::BTreeMap::from([
                ("login-test-user".into(), "127.0.0.1 · test-project".into()),
                (
                    "second-login-test-user".into(),
                    "127.0.0.1 · test-project".into()
                ),
            ]),
        );

        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean,
        );
        let saved = JsonAccountStore::open(directory.path())
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().any(|account| {
            account.context == first && account.login.as_deref() == Some("login-test-user")
        }));
        assert!(saved.iter().any(|account| {
            account.context.user_id == "second-login-test-user"
                && account.login.as_deref() == Some("second-login-test-user")
        }));
    }

    /// Открывает отдельные страницы из профиля и возвращает фокус в шапку.
    #[gpui::test]
    fn profile_opens_personal_info_and_settings_pages(cx: &mut TestAppContext) {
        use crate::gpui_client::preferences::Preferences;
        #[cfg(target_os = "macos")]
        use crate::gpui_client::preferences::workspace_direct;

        cx.update(bind_keys);
        let directory = tempfile::tempdir().unwrap();
        cx.update(|app| Preferences::install(directory.path(), app));
        let (runtime, _events) = RuntimeClient::start_in(directory.path().into()).unwrap();
        let (client, ui) =
            cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
        ui.simulate_resize(size(px(700.), px(640.)));
        let mut profile_account = account("A");
        profile_account.session.owner.server = "https://w.test".into();
        profile_account.session.owner.project_id = "a".into();
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.handle_ready(Ok(()), cx);
                view.handle_runtime(RuntimeEvent::Accounts(vec![profile_account]), cx);
            });
        });
        ui.run_until_parked();
        let click = |ui: &mut gpui::VisualTestContext, id: &'static str| {
            let item = ui
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("Пункт не виден: {id}"));
            ui.simulate_click(item.center(), Modifiers::none());
            ui.run_until_parked();
        };
        let root_profile = ui.read(|app| {
            let session = client.read(app).shell.selected().unwrap().clone();
            crate::gpui_client::right_panel::PanelKey {
                scope: crate::gpui_client::right_panel::Scope::Account(session),
                id: "profile-root".into(),
            }
        });
        let trigger = ui.debug_bounds("workspace-profile-trigger").unwrap();
        assert_eq!(trigger.size.height, px(48.));
        assert!(trigger.size.width < px(160.));
        // Верхний отступ тоже входит в область кнопки профиля.
        let edge = gpui::point(trigger.center().x, trigger.top() + px(2.));
        ui.simulate_click(edge, Modifiers::none());
        ui.run_until_parked();
        assert!(ui.debug_bounds("profile-root-page").is_some());
        click(ui, "profile-personal-info");
        assert!(ui.debug_bounds("profile-personal-info-page").is_some());
        click(ui, "profile-back");
        click(ui, "profile-settings");
        assert!(ui.debug_bounds("profile-settings-page").is_some());
        #[cfg(target_os = "macos")]
        {
            assert!(!ui.read(workspace_direct::enabled));
            click(ui, "profile-workspace-direct");
            assert!(ui.read(workspace_direct::enabled));
            click(ui, "profile-workspace-direct");
            assert!(!ui.read(workspace_direct::enabled));
        }
        for width in [700., 1200.] {
            ui.simulate_resize(size(px(width), px(640.)));
            ui.run_until_parked();
            assert!(ui.debug_bounds("profile-settings-page").is_some());
            ui.update(|window, app| {
                let panel = &client.read(app).right_panel;
                let mut frame =
                    RightPanel::frame(panel, Palette::for_window(window, app), window, app)
                        .unwrap();
                let style = frame.style();
                let border = &style.border_widths;
                assert_eq!(
                    [border.top, border.right, border.bottom, border.left],
                    [None; 4]
                );
                let corners = &style.corner_radii;
                assert_eq!(
                    [
                        corners.top_left,
                        corners.top_right,
                        corners.bottom_right,
                        corners.bottom_left
                    ],
                    [Some(px(6.).into()); 4],
                );
            });
        }
        ui.simulate_resize(size(px(700.), px(640.)));
        ui.run_until_parked();
        click(ui, "profile-language");
        assert!(ui.debug_bounds("profile-language-ru").is_some());
        click(ui, "workspace-profile-trigger");
        assert!(!ui.read(|app| {
            client
                .read(app)
                .right_panel
                .read(app)
                .is_active(&root_profile)
        }));
        click(ui, "workspace-profile-trigger");
        assert!(ui.debug_bounds("profile-language-ru").is_some());
        click(ui, "profile-hotkeys");
        assert!(ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
        assert!(ui.debug_bounds("profile-hotkeys-dialog").is_some());
        press_key(ui, "escape");
        assert!(!ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
        assert!(ui.debug_bounds("profile-language-ru").is_some());
        click(ui, "profile-back");
        click(ui, "profile-status");
        assert!(ui.debug_bounds("profile-status-dialog").is_some());
        press_key(ui, "escape");
        assert!(!ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
        ui.simulate_resize(size(px(1200.), px(900.)));
        ui.run_until_parked();
        click(ui, "profile-about");
        assert!(ui.debug_bounds("profile-about-page").is_some());
        click(ui, "profile-licenses");
        assert!(ui.read(|app| client.read(app).licenses.is_some()));
        assert!(ui.debug_bounds("profile-licenses-page").is_some());
        click(ui, "profile-licenses-close");
        assert!(ui.read(|app| client.read(app).licenses.is_none()));
        click(ui, "workspace-profile-trigger");
        click(ui, "profile-close");
        let active_profile = |ui: &mut gpui::VisualTestContext| {
            ui.read(|app| {
                let panel = client.read(app).right_panel.read(app);
                panel.is_active(&root_profile)
            })
        };
        assert!(!active_profile(ui));
        press_key(ui, "enter");
        assert!(active_profile(ui));

        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.handle_runtime(RuntimeEvent::Accounts(vec![account("B")]), cx);
            });
        });
        ui.run_until_parked();
        assert!(!active_profile(ui));
        assert!(ui.update(|window, app| client.read(app).initial_focus.is_focused(window)));
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Проверяет язык, запись сочетания, запуск поиска и переходы по истории из рабочего окна.
    #[gpui::test]
    fn general_preferences_apply_language_and_remapped_search(cx: &mut TestAppContext) {
        use crate::gpui_client::preferences::{Language, Preferences};

        let directory = tempfile::tempdir().unwrap();
        cx.update(|app| {
            bind_keys(app);
            Preferences::install(directory.path(), app);
        });
        let (runtime, _events) = RuntimeClient::start_in(directory.path().into()).unwrap();
        let (client, ui) =
            cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
        ui.simulate_resize(size(px(1400.), px(900.)));
        ui.update(|_, app| {
            Client::install_settings_input(&client, app);
            client.update(app, |view, cx| {
                view.handle_ready(Ok(()), cx);
                view.handle_runtime(RuntimeEvent::Accounts(vec![account("A")]), cx);
            });
        });
        ui.run_until_parked();

        let click = |ui: &mut gpui::VisualTestContext, id: &'static str| {
            let bounds = ui
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("Пункт не виден: {id}"));
            ui.simulate_click(bounds.center(), Modifiers::none());
            ui.run_until_parked();
        };
        click(ui, "workspace-profile-trigger");
        click(ui, "profile-settings");
        click(ui, "profile-language");
        click(ui, "profile-language-en");
        assert_eq!(ui.read(|app| Preferences::read(app).language), Language::En);
        assert_eq!(
            ui.read(|app| TopBarSection::Calendar.localized_title(app)),
            "Calendar"
        );

        ui.simulate_resize(size(px(700.), px(600.)));
        ui.run_until_parked();
        click(ui, "profile-hotkeys");
        let first = ui
            .debug_bounds("profile-hotkey-label-navigation.back")
            .unwrap();
        let second = ui
            .debug_bounds("profile-hotkey-label-navigation.forward")
            .unwrap();
        assert!(first.size.width > px(100.), "подпись ужалась: {first:?}");
        assert!(
            first.bottom() < second.top(),
            "строки наложились: {first:?}, {second:?}"
        );
        ui.simulate_resize(size(px(1400.), px(900.)));
        ui.run_until_parked();
        click(ui, "profile-hotkey-navigation.chatSearch");
        assert!(ui.debug_bounds("profile-hotkey-editor").is_some());
        press_key(ui, "escape");
        assert!(ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
        click(ui, "profile-hotkey-navigation.chatSearch");
        press_key(ui, "alt-shift-j");
        click(ui, "profile-hotkey-save");
        assert_eq!(
            ui.read(|app| Preferences::read(app)
                .hotkeys
                .get("navigation.chatSearch")
                .cloned()),
            Some(Some("alt-shift-j".to_string()))
        );
        press_key(ui, "escape");
        assert!(!ui.read(|app| client.read(app).right_panel.read(app).has_modal()));
        press_key(ui, "secondary-k");
        assert!(!ui.update(|window, app| {
            client
                .read(app)
                .sidebar
                .read(app)
                .tested_search_focused(window, app)
        }));
        press_key(ui, "alt-shift-j");
        assert!(ui.update(|window, app| {
            client
                .read(app)
                .sidebar
                .read(app)
                .tested_search_focused(window, app)
        }));

        click(ui, "workspace-top-bar-calendar");
        click(ui, "workspace-top-bar-mail");
        assert_eq!(ui.read(|app| client.read(app).section), TopBarSection::Mail);
        let selected = ui.read(|app| client.read(app).shell.selected().cloned());
        ui.update(|_, app| {
            client.update(app, |view, cx| view.open_section(TopBarSection::Chats, cx));
        });
        assert_eq!(
            ui.read(|app| client.read(app).section),
            TopBarSection::Chats
        );
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            selected
        );
        ui.update(|_, app| {
            client.update(app, |view, cx| view.open_section(TopBarSection::Chats, cx));
        });
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            selected
        );
        click(ui, "workspace-top-bar-calendar");
        click(ui, "workspace-top-bar-mail");
        press_key(ui, "alt-left");
        assert_eq!(
            ui.read(|app| client.read(app).section),
            TopBarSection::Calendar
        );
        press_key(ui, "alt-right");
        assert_eq!(ui.read(|app| client.read(app).section), TopBarSection::Mail);
        let a = account("A");
        let b = account("B");
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.handle_runtime(RuntimeEvent::Accounts(vec![a.clone(), b.clone()]), cx);
                view.handle_action(ShellAction::SelectAccount(b.session.clone()), cx);
            });
        });
        assert_eq!(ui.read(|app| Preferences::read(app).language), Language::Ru);
        assert!(ui.read(|app| Preferences::read(app).hotkeys.is_empty()));
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.handle_action(ShellAction::SelectAccount(a.session), cx)
            });
        });
        assert_eq!(ui.read(|app| Preferences::read(app).language), Language::En);
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Проверяет, что форма ждёт готовности профиля и отдаёт окно активному входу.
    #[gpui::test]
    fn sign_in_routes_only_after_profile_ready_and_session_changes(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let mut saved = account("Сохранённый аккаунт");
        let signed_in = account("Новый аккаунт");
        let (client, ui) =
            cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
        ui.simulate_resize(size(px(700.), px(600.)));
        let send_accounts = |accounts, ui: &mut gpui::VisualTestContext| {
            ui.update(|_, app| {
                client.update(app, |view, cx| {
                    view.handle_runtime(RuntimeEvent::Accounts(accounts), cx);
                });
            });
            ui.run_until_parked();
        };

        send_accounts(vec![], ui);
        assert!(ui.debug_bounds("workspace-sign-in").is_none());
        ui.update(|_, app| {
            client.update(app, |view, cx| view.handle_ready(Ok(()), cx));
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds("workspace-sign-in").is_some());
        let has_form =
            |ui: &mut gpui::VisualTestContext| ui.read(|app| client.read(app).sign_in.is_some());

        saved.status = SessionStatus::Restoring;
        send_accounts(vec![saved.clone()], ui);
        assert!(!has_form(ui));
        saved.status = SessionStatus::TemporarilyUnavailable;
        send_accounts(vec![saved.clone()], ui);
        assert!(!has_form(ui));

        saved.status = SessionStatus::ReauthenticationRequired;
        send_accounts(vec![saved.clone()], ui);
        assert!(!has_form(ui));
        assert!(ui.debug_bounds("sign-in-password").is_some());
        assert!(ui.debug_bounds("sign-in-server").is_none());
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.profile_requested = Some(saved.session.clone());
                cx.notify();
            });
        });
        ui.run_until_parked();
        assert!(ui.read(|app| {
            client
                .read(app)
                .right_panel
                .read(app)
                .keyboard_area()
                .is_none()
        }));
        assert!(ui.debug_bounds("workspace-account-menu-trigger").is_some());

        send_accounts(vec![saved.clone(), signed_in.clone()], ui);
        assert!(!has_form(ui));
        assert!(ui.debug_bounds("workspace-top-bar").is_some());
        assert!(ui.debug_bounds("sign-in-password").is_some());
        let next = ui.debug_bounds("workspace-account-1").unwrap();
        ui.simulate_click(next.center(), Modifiers::none());
        ui.run_until_parked();
        assert!(ui.debug_bounds("workspace-sidebar-panel").is_some());
        assert!(ui.read(|app| client.read(app).recovery.is_none()));
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            Some(signed_in.session),
        );

        send_accounts(vec![], ui);
        assert!(has_form(ui));
        assert!(ui.debug_bounds("sign-in-server").is_some());
        // Ввод сразу попадает в адрес, без клика или перезапуска окна.
        ui.simulate_input("https://127.0.0.1:1");
        ui.simulate_keystrokes("enter");
        ui.run_until_parked();
        assert!(ui.debug_bounds("sign-in-login").is_some());
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean,
        );
    }

    /// Восстанавливает B из меню с повтором OTP, отменой и сохранением открытого аккаунта A.
    #[gpui::test]
    fn account_menu_recovers_an_expired_session_without_switching_context(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};

        use crate::gpui_client::{preferences::Language, runtime::LoginError};

        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (runtime, events, a, b) = RuntimeClient::start_recovery_for_test(profile.path().into());
        cx.update(|app| {
            Preferences::select(app, Some(&b));
            Preferences::update(app, |settings| settings.language = Language::Ru).unwrap();
            Preferences::select(app, Some(&a));
            Preferences::update(app, |settings| settings.language = Language::En).unwrap();
        });
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(a.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.simulate_resize(size(px(720.), px(650.)));
        ui.update(|_, app| {
            let subscription = events.attach(&client, app, Client::handle_runtime);
            client.update(app, |client, cx| client.attach(subscription, cx));
        });
        let status_of_b = |ui: &mut gpui::VisualTestContext| {
            ui.read(|app| {
                client
                    .read(app)
                    .shell
                    .accounts()
                    .iter()
                    .find(|account| account.session.owner == b)
                    .map(|account| account.status)
            })
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        while status_of_b(ui) != Some(SessionStatus::ReauthenticationRequired) {
            ui.run_until_parked();
            assert!(
                Instant::now() < deadline,
                "B не перешёл в состояние повторного входа"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let click = |ui: &mut gpui::VisualTestContext, selector: &'static str| {
            let bounds = ui
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("Не виден {selector}"));
            ui.simulate_click(bounds.center(), Modifiers::none());
            ui.run_until_parked();
        };
        let b_index = ui.read(|app| {
            client
                .read(app)
                .shell
                .accounts()
                .iter()
                .position(|account| account.session.owner == b)
                .unwrap()
        });
        let open_b = |ui: &mut gpui::VisualTestContext| {
            click(ui, "workspace-account-menu-trigger");
            let row = [
                "workspace-account-menu-row-0",
                "workspace-account-menu-row-1",
            ][b_index];
            click(ui, row);
        };
        let wait_for =
            |ui: &mut gpui::VisualTestContext,
             step: &str,
             ready: &dyn Fn(&mut gpui::VisualTestContext) -> bool| {
                let deadline = Instant::now() + Duration::from_secs(8);
                loop {
                    ui.run_until_parked();
                    if ready(ui) {
                        break;
                    }
                    assert!(Instant::now() < deadline, "Форма не перешла к шагу {step}");
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
        let verification_state = |ui: &mut gpui::VisualTestContext| {
            ui.read(|app| {
                client.read(app).recovery.as_ref().map(|state| {
                    state
                        .form_for_test()
                        .read(app)
                        .verification_state_for_test()
                })
            })
        };
        let closed = |ui: &mut gpui::VisualTestContext| {
            ui.read(|app| {
                let view = client.read(app);
                view.recovery.is_none() && !view.right_panel.read(app).has_modal()
            })
        };
        let submit_login = |ui: &mut gpui::VisualTestContext, login: &str| {
            ui.simulate_input(login);
            ui.simulate_keystrokes("tab");
            ui.simulate_input("test-password");
            ui.simulate_keystrokes("enter");
            wait_for(ui, "OTP", &|ui| {
                verification_state(ui) == Some((true, None))
            });
            assert!(ui.debug_bounds("sign-in-otp").is_some());
        };

        open_b(ui);
        assert!(ui.debug_bounds("sign-in-login").is_some());
        assert!(ui.debug_bounds("profile-modal-backdrop").is_some());
        assert!(ui.debug_bounds("sign-in-server").is_none());
        ui.read(|app| {
            let form = client
                .read(app)
                .recovery
                .as_ref()
                .unwrap()
                .form_for_test()
                .read(app);
            assert_eq!(Preferences::read(app).language, Language::En);
            assert_eq!(form.language(app), Language::Ru);
        });
        submit_login(ui, &a.user_id);
        ui.simulate_input("123456");
        ui.simulate_keystrokes("enter");
        wait_for(ui, "чужие учётные данные", &|ui| {
            verification_state(ui) == Some((false, Some(LoginError::RecoveryOwnerMismatch)))
        });
        assert!(ui.debug_bounds("sign-in-error").is_some());
        assert_eq!(
            status_of_b(ui),
            Some(SessionStatus::ReauthenticationRequired)
        );
        click(ui, "sign-in-cancel-recovery");
        assert!(closed(ui));
        assert_eq!(
            ui.read(|app| client
                .read(app)
                .shell
                .selected()
                .map(|session| session.owner.clone())),
            Some(a.clone()),
        );

        open_b(ui);
        submit_login(ui, &b.user_id);
        ui.simulate_input("111111");
        ui.simulate_keystrokes("enter");
        wait_for(ui, "неверный OTP", &|ui| {
            verification_state(ui) == Some((true, Some(LoginError::InvalidOtp)))
        });
        assert!(ui.debug_bounds("sign-in-otp").is_some());
        ui.simulate_input("123456");
        ui.simulate_keystrokes("enter");
        let deadline = Instant::now() + Duration::from_secs(8);
        while status_of_b(ui) != Some(SessionStatus::Active) {
            ui.run_until_parked();
            assert!(
                Instant::now() < deadline,
                "B не восстановил доступ к прежнему проекту"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(closed(ui));
        assert!(ui.debug_bounds("sign-in-projects").is_none());
        assert_eq!(
            ui.read(|app| client
                .read(app)
                .shell
                .selected()
                .map(|session| session.owner.clone())),
            Some(a),
        );
        open_b(ui);
        assert_eq!(
            ui.read(|app| client
                .read(app)
                .shell
                .selected()
                .map(|session| session.owner.clone())),
            Some(b),
        );
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Проверяет смену входа, кнопки разделов и возврат к открытому чату.
    #[gpui::test]
    fn account_control_replaces_sidebar_content(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let a = account("A");
        let b = account("B");
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(a.session.owner.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.simulate_resize(size(px(640.), px(500.)));
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.ready = true;
                view.handle_runtime(RuntimeEvent::Accounts(vec![a.clone(), b.clone()]), cx);
                let catalogs = [(&a, 11), (&b, 12)]
                    .into_iter()
                    .map(|(account, row)| {
                        let chats = Arc::from([Chat {
                            id: Uuid::from_u128(row),
                            name: "Тестовый чат".to_owned(),
                            direct: true,
                            topics: vec![],
                            metadata: Default::default(),
                        }]);
                        (
                            account.session.owner.clone(),
                            ChatList {
                                generation: account.session.generation,
                                chats: Some(chats),
                                status: ChatListStatus::Ready,
                            },
                        )
                    })
                    .collect();
                view.handle_runtime(RuntimeEvent::Catalog(catalogs), cx);
            });
        });
        ui.run_until_parked();
        let a_row = "catalog-chat-00000000-0000-0000-0000-00000000000b";
        let b_row = "catalog-chat-00000000-0000-0000-0000-00000000000c";
        assert!(ui.debug_bounds(a_row).is_some());
        assert!(ui.debug_bounds(b_row).is_none());

        let b_button = ui.debug_bounds("workspace-account-1").unwrap();
        ui.simulate_click(b_button.center(), Modifiers::none());
        ui.run_until_parked();
        assert!(
            ui.read(|app| client.read(app).shell.selected() == Some(&b.session)),
            "Кнопка B должна переключить вход (bounds {b_button:?})"
        );
        assert!(ui.debug_bounds(b_row).is_some());
        assert_eq!(
            ui.read(|app| client
                .read(app)
                .shell
                .selected_catalog()
                .and_then(|catalog| catalog.chats.as_deref())
                .map(|rows| rows[0].id)),
            Some(Uuid::from_u128(12))
        );
        let chat = ui.debug_bounds(b_row).unwrap();
        ui.simulate_click(chat.center(), Modifiers::none());
        ui.run_until_parked();
        let conversation = ui
            .read(|app| client.read(app).conversation.clone())
            .unwrap();
        let bar = ui.debug_bounds("workspace-top-bar").unwrap();
        let sections = ui.debug_bounds("workspace-top-bar-sections").unwrap();
        let chats = ui.debug_bounds("workspace-top-bar-chats").unwrap();
        assert_eq!(sections.center().x, bar.center().x);
        assert_eq!(chats.size, size(px(48.), px(48.)));
        assert_eq!(chats.left(), sections.left());
        assert_eq!(chats.center().y, sections.center().y);
        let mut previous = chats;
        for (section, button_id, page_id) in [
            (
                TopBarSection::Calendar,
                "workspace-top-bar-calendar",
                "workspace-section-calendar",
            ),
            (
                TopBarSection::Mail,
                "workspace-top-bar-mail",
                "workspace-section-mail",
            ),
            (
                TopBarSection::Contacts,
                "workspace-top-bar-contacts",
                "workspace-section-contacts",
            ),
            (
                TopBarSection::Calls,
                "workspace-top-bar-calls",
                "workspace-section-calls",
            ),
        ] {
            let button = ui.debug_bounds(button_id).unwrap();
            assert_eq!(button.size, chats.size);
            assert_eq!(button.center().y, sections.center().y);
            assert_eq!(button.left() - previous.right(), px(12.));
            // Клик попадает в кнопку за пределами глифа.
            let edge = gpui::point(button.left() + px(4.), button.center().y);
            ui.simulate_click(edge, Modifiers::none());
            ui.run_until_parked();
            assert!(ui.debug_bounds(page_id).is_some());
            assert_eq!(ui.read(|app| client.read(app).section), section);
            assert_eq!(ui.debug_bounds(button_id), Some(button));
            previous = button;
        }
        assert_eq!(previous.right(), sections.right());
        ui.simulate_click(chats.center(), Modifiers::none());
        ui.run_until_parked();
        ui.simulate_keystrokes("tab");
        press_key(ui, "enter");
        assert!(ui.debug_bounds("workspace-section-calendar").is_some());
        ui.simulate_keystrokes("shift-tab");
        press_key(ui, "space");
        ui.read(|app| {
            assert_eq!(client.read(app).section, TopBarSection::Chats);
            assert!(client.read(app).conversation.as_ref() == Some(&conversation));
        });
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Открывает полное меню, показывает непрочитанное и проверяет модальное поведение.
    #[gpui::test]
    fn top_bar_exposes_overflow_accounts_without_passing_through_outside_clicks(
        cx: &mut TestAppContext,
    ) {
        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let mut accounts = (0..20)
            .map(|index| account(&format!("Аккаунт {index}")))
            .collect::<Vec<_>>();
        accounts[1].unread = Some(7);
        accounts[3].unread = Some(1001);
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(accounts[0].session.owner.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.simulate_resize(size(px(620.), px(360.)));
        ui.update(|_, app| {
            client.update(app, |view, cx| {
                view.ready = true;
                view.handle_runtime(RuntimeEvent::Accounts(accounts.clone()), cx);
            });
        });
        ui.run_until_parked();

        let bar = ui.debug_bounds("workspace-top-bar").unwrap();
        let sidebar = ui.debug_bounds("workspace-sidebar-panel").unwrap();
        assert_eq!(sidebar.top() - bar.bottom(), px(PANEL_GAP));
        let sections = ui.debug_bounds("workspace-top-bar-sections").unwrap();
        assert_eq!(bar.center().x, sections.center().x);
        assert!(ui.debug_bounds("workspace-account-dot-1").is_some());
        assert!(ui.debug_bounds("workspace-account-3").is_none());
        assert!(ui.debug_bounds("workspace-account-overflow").is_some());
        let trigger = ui.debug_bounds("workspace-account-menu-trigger").unwrap();
        let b = ui.debug_bounds("workspace-account-1").unwrap();

        ui.simulate_click(trigger.center(), Modifiers::none());
        ui.run_until_parked();
        let menu = ui.debug_bounds("workspace-account-menu").unwrap();
        assert!(menu.right() <= px(616.) && menu.bottom() <= px(356.));
        assert!(ui.debug_bounds("workspace-account-count-3").is_some());

        ui.simulate_click(b.center(), Modifiers::none());
        ui.run_until_parked();
        assert!(!ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            Some(accounts[0].session.clone())
        );

        press_key(ui, "enter");
        assert!(ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
        ui.simulate_keystrokes("tab shift-tab end up");
        ui.run_until_parked();
        let last = ui.debug_bounds("workspace-account-menu-row-19").unwrap();
        assert!(
            last.top() >= menu.top() && last.bottom() <= menu.bottom(),
            "{last:?} / {menu:?}"
        );
        assert!(ui.update(|window, app| client.read(app).top_bar.read(app).menu_has_focus(window)));
        press_key(ui, "space");
        assert!(!ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            Some(accounts[19].session.clone())
        );

        press_key(ui, "space");
        assert!(ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        assert!(!ui.read(|app| client.read(app).top_bar.read(app).menu_is_open()));
        assert_eq!(
            ui.read(|app| client.read(app).shell.selected().cloned()),
            Some(accounts[19].session.clone())
        );
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }

    /// Передаёт обе фазы нативной клавиши активации GPUI.
    fn press_key(ui: &mut gpui::VisualTestContext, key: &str) {
        ui.simulate_keystrokes(key);
        ui.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        ui.run_until_parked();
    }

    /// Отпускание указателя после замены сессий не выбирает аккаунт на старой позиции.
    #[gpui::test]
    fn top_bar_discards_a_press_when_the_account_list_changes(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let a = account("A");
        let b = account("B");
        let c = account("C");
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(a.session.owner.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.simulate_resize(size(px(620.), px(360.)));
        let show_accounts = |accounts: Vec<AccountSnapshot>, ui: &mut gpui::VisualTestContext| {
            ui.update(|_, app| {
                client.update(app, |view, cx| {
                    view.ready = true;
                    view.handle_runtime(RuntimeEvent::Accounts(accounts), cx);
                });
            });
            ui.run_until_parked();
        };

        for use_menu in [false, true] {
            show_accounts(vec![a.clone(), b.clone(), c.clone()], ui);
            let selector = if use_menu {
                let trigger = ui.debug_bounds("workspace-account-menu-trigger").unwrap();
                ui.simulate_click(trigger.center(), Modifiers::none());
                ui.run_until_parked();
                "workspace-account-menu-row-1"
            } else {
                "workspace-account-1"
            };
            let position = ui.debug_bounds(selector).unwrap().center();
            ui.simulate_mouse_down(position, gpui::MouseButton::Left, Modifiers::none());
            show_accounts(vec![a.clone(), c.clone(), b.clone()], ui);
            ui.simulate_mouse_up(position, gpui::MouseButton::Left, Modifiers::none());
            ui.run_until_parked();
            assert_eq!(
                ui.read(|app| client.read(app).shell.selected().cloned()),
                Some(a.session.clone())
            );
        }
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod loopback;
