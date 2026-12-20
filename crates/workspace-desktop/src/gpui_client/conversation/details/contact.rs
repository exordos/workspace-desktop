//! Открывает карточку собеседника и обрабатывает действия с профилем.

use std::rc::Rc;

use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, IntoElement, Render, Subscription, Task,
    WeakEntity, Window, div, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::{directory::UserProfile, messenger::details::sidebar_profile_link};

use super::{
    Conversation,
    presentation::peer_card,
    view::{self, Availability, PanelAction, PanelContent},
};
use crate::gpui_client::{
    avatars::AvatarImages,
    contracts::{AccountSession, ConversationAddress},
    conversation::ContactDirectTarget,
    preferences::Preferences,
    right_panel::{PanelKey, RightPanel, Scope},
    runtime::RuntimeClient,
    ui::{Palette, TextRole, label},
};

/// Проверенный экраном источник открытия карточки.
pub(in crate::gpui_client) struct ContactRequest {
    pub session: AccountSession, // Вход, закрывающий карточку при смене аккаунта.
    pub target: ContactTarget,   // Личка каталога, упоминание или участник канала.
    pub opener: FocusHandle,     // Элемент для возврата фокуса.
    pub message: Option<Rc<dyn Fn(&mut App)>>, // Действие для личной переписки из каталога.
    pub origin: Option<ContactOrigin>, // Исходный экран и проверка доступности строки.
}

/// Разрешение на показ карточки из конкретной строки разговора.
pub(in crate::gpui_client) struct ContactOrigin {
    pub view: WeakEntity<Conversation>, // Разговор, из которого начался запрос.
    pub visible: Rc<dyn Fn(&Conversation) -> bool>, // Проверяет доступность строки на исходном экране.
}

impl ContactRequest {
    /// Проверяет доступность исходной строки у карточек, открытых из разговора.
    fn is_visible(&self, app: &App) -> bool {
        self.origin.as_ref().is_none_or(|origin| {
            origin
                .view
                .upgrade()
                .is_some_and(|view| (origin.visible)(view.read(app)))
        })
    }
}

/// Источник профиля и контекст, в котором карточка остаётся открытой.
#[derive(Clone)]
pub(in crate::gpui_client) enum ContactTarget {
    Direct(Uuid), // Личный чат в каталоге выбранного входа.
    Mention {
        address: ConversationAddress, // Полный адрес исходного разговора.
        user_id: Uuid,                // UUID пользователя, указанный в Markdown.
        row: Uuid,                    // Источник открытия среди сообщений разговора.
    },
    ChannelMember {
        address: ConversationAddress, // Полный адрес темы, из которой открыли состав.
        user_id: Uuid,                // UUID участника из снимка состава.
    },
}

impl ContactTarget {
    /// Возвращает исходный разговор и пользователя для действия «Написать» из разговора.
    fn conversation_peer(&self) -> Option<(&ConversationAddress, Uuid)> {
        match self {
            Self::Mention {
                address, user_id, ..
            }
            | Self::ChannelMember { address, user_id } => Some((address, *user_id)),
            Self::Direct(_) => None,
        }
    }
}

/// Состояние открытия переписки из карточки, показанной в разговоре.
enum ContactDirect {
    Idle,         // Карточка готова открыть личный чат.
    Pending(u64), // Запрос выполняется. Номер показа меняется, если карточку скрыли.
    Failed,       // Запрос завершился ошибкой, можно нажать «Написать» снова.
}

/// Публичные сведения о контакте, открытые независимо от текущей переписки.
pub(in crate::gpui_client) struct ContactPanel {
    request: ContactRequest,      // Исходный вход и действие открытия переписки.
    runtime: RuntimeClient,       // Команда поиска или создания личного чата.
    host: WeakEntity<RightPanel>, // Панель, которая восстанавливает прежний экран.
    profile: Option<(Uuid, UserProfile)>, // Подтверждённый UUID и публичный профиль.
    avatars: AvatarImages,        // Общий кэш фотографии собеседника.
    copied: Option<usize>,        // Номер последнего скопированного поля.
    shared: bool,                 // Показывает подтверждение копирования ссылки.
    finished: bool,               // Запрос завершён. Без профиля отображается ошибка.
    contact_direct: ContactDirect, // Состояние действия «Написать» из разговора.
    _open_direct: Option<Task<()>>, // Ожидает результат, пока жива эта карточка.
    _load: Task<()>,              // Закрытие карточки освобождает ожидающий запрос.
    _source: Option<Subscription>, // Сбрасывает сведения при изменении исходной строки.
}

impl ContactPanel {
    /// Возвращает профиль, из которого строится видимая карточка.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn tested_profile(&self, app: &App) -> Option<&UserProfile> {
        self.profile
            .as_ref()
            .filter(|_| self.request.is_visible(app))
            .map(|(_, profile)| profile)
    }

    /// Показывает тесту, остался ли незавершённый запрос в этой карточке.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn tested_direct_pending(&self) -> bool {
        self.direct_pending()
    }

    /// Использует рамку общего правого стека и оставляет текущий маршрут.
    pub(in crate::gpui_client) fn open(
        host: &Entity<RightPanel>,
        runtime: RuntimeClient,
        request: ContactRequest,
        window: &mut Window,
        app: &mut App,
    ) {
        let (scope, id) = match &request.target {
            ContactTarget::Direct(stream) => (
                Scope::Account(request.session.clone()),
                format!("catalog-contact-{stream}"),
            ),
            ContactTarget::Mention {
                address,
                user_id,
                row,
            } => (
                Scope::Conversation(address.clone()),
                format!("message-contact-{row}-{user_id}"),
            ),
            ContactTarget::ChannelMember { address, user_id } => (
                Scope::Conversation(address.clone()),
                format!("channel-member-contact-{user_id}"),
            ),
        };
        let key = PanelKey {
            scope,
            id: gpui::SharedString::from(id).into(),
        };
        let title_key = "desktop.sidebar.actions.contactInfo";
        let language = Preferences::read_for(app, &request.session.owner).language;
        let parent_opener = matches!(&request.target, ContactTarget::ChannelMember { .. })
            .then(|| request.opener.clone());
        host.update(app, |panel, cx| {
            let host = cx.weak_entity();
            let opener = request.opener.clone();
            panel.open(
                key.clone(),
                language.tr(title_key),
                opener,
                move |cx| cx.new(move |cx| Self::new(host, runtime, request, cx)),
                window,
                cx,
            );
            if panel.is_active(&key) {
                panel.set_translation_key(title_key);
                if let Some(opener) = parent_opener {
                    panel.set_parent_opener(opener);
                }
            }
        });
    }

    /// Привязывает загрузку профиля и фото к времени жизни карточки.
    fn new(
        host: WeakEntity<RightPanel>,
        runtime: RuntimeClient,
        request: ContactRequest,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = request.session.clone();
        let target = request.target.clone();
        let op_id = Uuid::new_v4();
        log::debug!("gpui_contact op_id={op_id} event=request_started");
        let observe = request
            .origin
            .as_ref()
            .and_then(|origin| origin.view.upgrade())
            .map(|origin| {
                cx.observe(&origin, |view, _, cx| {
                    if !view.request.is_visible(cx) {
                        if matches!(&view.request.target, ContactTarget::ChannelMember { .. }) {
                            let _ = view.host.update(cx, |host, _| {
                                host.parent_opener_removed(&view.request.opener);
                            });
                        }
                        view.profile = None;
                        view.avatars.clear();
                        view.finished = true;
                        cx.notify();
                    }
                })
            });
        let profile_runtime = runtime.clone();
        let load = cx.spawn(async move |view, cx| {
            let result = profile_runtime
                .request(move |services| async move {
                    match target {
                        ContactTarget::Direct(stream_id) => services
                            .messenger
                            .sidebar_contact(
                                &services.sync,
                                &session.owner,
                                session.generation,
                                stream_id,
                            )
                            .await
                            .ok()
                            .map(|peer| (peer.user_id, peer.profile)),
                        ContactTarget::Mention { user_id, .. }
                        | ContactTarget::ChannelMember { user_id, .. } => services
                            .messenger
                            .reference_user_profile(
                                &services.sync,
                                &session.owner,
                                session.generation,
                                user_id,
                            )
                            .await
                            .ok()
                            .flatten()
                            .map(|profile| (user_id, profile)),
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.profile = result
                    .ok()
                    .flatten()
                    .filter(|_| view.request.is_visible(cx));
                if let Some((user_id, _)) = &view.profile {
                    view.avatars
                        .refresh([*user_id], &profile_runtime, &view.request.session, cx);
                }
                view.finished = true;
                log::debug!(
                    "gpui_contact op_id={op_id} event=request_completed success={}",
                    view.profile.is_some()
                );
                cx.notify();
            });
        });
        Self {
            request,
            runtime,
            host,
            profile: None,
            avatars: AvatarImages::default(),
            copied: None,
            shared: false,
            finished: false,
            contact_direct: ContactDirect::Idle,
            _open_direct: None,
            _load: load,
            _source: observe,
        }
    }

    /// Проверяет UUID профиля, отличие от своего UUID и доступность источника в разговоре.
    pub(in crate::gpui_client) fn can_open_contact_direct(&self, app: &App) -> bool {
        self.request
            .target
            .conversation_peer()
            .is_some_and(|(_, user_id)| {
                self.request.session.user_uuid() != Some(user_id)
                    && self
                        .profile
                        .as_ref()
                        .is_some_and(|(loaded_id, _)| *loaded_id == user_id)
            })
            && self.request.origin.is_some()
            && self.request.is_visible(app)
    }

    /// Возвращает номер показа доступной карточки в исходном разговоре.
    fn contact_direct_revision(&self, cx: &Context<Self>) -> Option<u64> {
        if !self.can_open_contact_direct(cx) {
            return None;
        }
        let (address, _) = self.request.target.conversation_peer()?;
        let host = self.host.upgrade()?;
        let host = host.read(cx);
        (host.current_conversation() == Some(address))
            .then(|| host.active_view_revision(cx.entity_id()))
            .flatten()
    }

    /// Проверяет, нужно ли блокировать повторное нажатие.
    fn direct_pending(&self) -> bool {
        matches!(self.contact_direct, ContactDirect::Pending(_))
    }

    /// Освобождает кнопку и подтверждает, что результат относится к видимой карточке.
    fn finish_contact_direct(&mut self, failed: bool, cx: &mut Context<Self>) -> bool {
        let ContactDirect::Pending(revision) = self.contact_direct else {
            return false;
        };
        let current = self.contact_direct_revision(cx) == Some(revision);
        self.contact_direct = if failed && current {
            ContactDirect::Failed
        } else {
            ContactDirect::Idle
        };
        cx.notify();
        current
    }

    /// Ищет или создаёт личный чат и передаёт подтверждённый результат исходному разговору.
    fn start_contact_direct(&mut self, cx: &mut Context<Self>) {
        if self.direct_pending() {
            return;
        }
        let Some(revision) = self.contact_direct_revision(cx) else {
            return;
        };
        let (Some((address, user_id)), Some(origin)) = (
            self.request.target.conversation_peer(),
            &self.request.origin,
        ) else {
            return;
        };
        let address = address.clone();
        let origin = origin.view.clone();
        let session = self.request.session.clone();
        // Каталог включает импортированные лички. Core ищет только нативные.
        if matches!(&self.request.target, ContactTarget::Mention { .. })
            && origin.upgrade().is_some_and(|origin| {
                origin.read(cx).details.as_ref().is_some_and(|panel| {
                    panel
                        .catalog_chats()
                        .iter()
                        .any(|chat| chat.direct && chat.metadata.direct_peer_id == Some(user_id))
                })
            })
        {
            let panel = cx.weak_entity();
            let _ = origin.update(cx, |origin, cx| {
                origin.confirm_contact_direct(
                    panel,
                    session,
                    address,
                    ContactDirectTarget::CatalogPeer(user_id),
                    revision,
                    cx,
                );
            });
            return;
        }
        let runtime = self.runtime.clone();
        let op_id = Uuid::new_v4();
        self.contact_direct = ContactDirect::Pending(revision);
        log::debug!("gpui_contact op_id={op_id} event=contact_direct_started");
        self._open_direct = Some(cx.spawn(async move |panel, cx| {
            let stream_id = runtime
                .new_chat_open_direct(session.clone(), user_id)
                .await
                .ok()
                .and_then(Result::ok);
            let current = panel
                .update(cx, |panel, cx| panel.finish_contact_direct(stream_id.is_none(), cx))
                .unwrap_or(false);
            log::debug!(
                "gpui_contact op_id={op_id} event=contact_direct_completed success={} current={current}",
                stream_id.is_some()
            );
            if let Some(stream_id) = stream_id.filter(|_| current) {
                let _ = origin.update(cx, |origin, cx| {
                    origin.confirm_contact_direct(
                        panel,
                        session,
                        address,
                        ContactDirectTarget::ConfirmedStream(stream_id),
                        revision,
                        cx,
                    );
                });
            }
        }));
        cx.notify();
    }

    /// Выполняет действие только в открытой карточке подтверждённого профиля.
    fn run(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.is_none() || !self.request.is_visible(cx) {
            return;
        }
        match action {
            PanelAction::Copy { field, value } => {
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                self.copied = Some(field);
                cx.notify();
            }
            PanelAction::SharePeer => {
                if let Some((user_id, _)) = &self.profile
                    && let Ok(url) = sidebar_profile_link(&self.request.session.owner, *user_id)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
                    self.shared = true;
                    cx.notify();
                }
            }
            PanelAction::MessagePeer if self.request.target.conversation_peer().is_some() => {
                self.start_contact_direct(cx);
            }
            PanelAction::MessagePeer
                if matches!(&self.request.target, ContactTarget::Direct(_))
                    && let Some(message) = &self.request.message =>
            {
                let _ = self.host.update(cx, |host, cx| host.pop(window, cx));
                message(cx);
            }
            _ => {}
        }
    }
}

impl Render for ContactPanel {
    /// Показывает ту же карточку, которую пользователь видит из заголовка лички.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read_for(cx, &self.request.session.owner).language;
        let body = if let Some((user_id, profile)) = self
            .profile
            .as_ref()
            .filter(|_| self.request.is_visible(cx))
        {
            let mut card = peer_card(
                *user_id,
                profile,
                self.avatars.image(*user_id, cx),
                language,
            );
            card.actions.message = match &self.request.target {
                ContactTarget::Direct(_) if self.request.message.is_some() => Availability::Enabled,
                _ if self.can_open_contact_direct(cx) => {
                    if self.direct_pending() {
                        Availability::Disabled
                    } else {
                        Availability::Enabled
                    }
                }
                _ => Availability::Hidden,
            };
            card.actions.share =
                if sidebar_profile_link(&self.request.session.owner, *user_id).is_ok() {
                    Availability::Enabled
                } else {
                    Availability::Disabled
                };
            card.actions.share_copied = self.shared;
            card.copied_fields = self.copied.into_iter().collect();
            let target = cx.weak_entity();
            view::render(
                &PanelContent::Peer(card),
                palette,
                None,
                move |action, window, app| {
                    let _ = target.update(app, |view, cx| view.run(action, window, cx));
                },
            )
        } else if self.finished {
            label(
                palette,
                TextRole::Body,
                language.tr("desktop.conversation.details.profileUnavailable"),
            )
            .debug_selector(|| "catalog-contact-profile-unavailable".into())
        } else {
            label(
                palette,
                TextRole::Body,
                language.tr("desktop.conversation.details.loading"),
            )
        };
        div()
            .id("catalog-contact-panel")
            .debug_selector(|| "catalog-contact-panel".into())
            .size_full()
            .overflow_y_scroll()
            .p(px(8.))
            .when(
                matches!(self.contact_direct, ContactDirect::Failed)
                    && self.can_open_contact_direct(cx),
                |panel| {
                    panel.child(
                        label(
                            palette,
                            TextRole::Body,
                            language.tr("desktop.conversation.details.memberDirectFailed"),
                        )
                        .text_color(palette.danger)
                        .debug_selector(|| "channel-member-contact-direct-failed".into()),
                    )
                },
            )
            .child(body)
    }
}
