//! Подключает звонок к шапке и панели сведений, а защищённое приглашение — к истории.
//! Core проверяет приглашение, а экран открывает ссылку только для ещё живого адреса.

use std::collections::HashMap;

use super::{Conversation, State, action, heading::icon_button, viewport::CallCardStatus};
use crate::gpui_client::{
    preferences::Preferences,
    runtime::RuntimeClient,
    ui::{Button, Icon, Palette, TextRole, label, popup::tooltip},
};
use gpui::div;
use gpui::{App, Context, Div, FocusHandle, Stateful, Task, prelude::*};
use uuid::Uuid;
use workspace_core::storage::MessageBody;

/// Состояние звонка одного открытого разговора.
pub(super) struct Calls {
    pub(super) statuses: HashMap<(Uuid, Uuid), CallCardStatus>, // Результаты по встречам истории.
    checks: HashMap<(Uuid, Uuid), Task<()>>,                  // Проверки и задержки повторного чтения.
    runtime: Option<RuntimeClient>,                   // Запускает команды через рабочий Core.
    #[cfg(feature = "livekit-calls")]
    create_id: Option<Uuid>, // Сохраняет UUID при повторе после неопределённого ответа.
    choices: Option<Vec<(Uuid, String)>>,             // Встречи для выбора в защищённой теме.
    pending: Option<Task<()>>,                        // Ожидает подтверждения отправки приглашения.
    failed: bool,                                     // Видимая ошибка последней попытки.
    header_focus: FocusHandle,                        // Кнопка в шапке.
    details_focus: FocusHandle,                       // Кнопка в сведениях.
}

impl Calls {
    /// Готовит состояние и клавиатурный фокус общих кнопок.
    pub(super) fn new(cx: &App) -> Self {
        Self {
            statuses: HashMap::new(),
            checks: HashMap::new(),
            runtime: None,
            #[cfg(feature = "livekit-calls")]
            create_id: None,
            choices: None,
            pending: None,
            failed: false,
            header_focus: cx.focus_handle().tab_stop(true),
            details_focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Подключает рабочий поток обычного экрана разговора.
    pub(super) fn set_runtime(&mut self, runtime: RuntimeClient) {
        self.runtime = Some(runtime);
    }

    /// Закрывает ожидание и не позволяет прийти к системному открытию после отзыва.
    pub(super) fn cancel(&mut self) {
        self.checks.clear();
        self.statuses.clear();
        self.choices = None;
        self.pending.take();
        self.failed = false;
    }
}

impl Conversation {
    /// Строит кнопку звонка в шапке открытого разговора.
    pub(super) fn call_trigger(
        &self,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let protected = self.protected_call_route(cx);
        if !self.has_access() || !cfg!(feature = "livekit-calls") || self.favorites_presentation {
            return None;
        }
        let locale = Preferences::read_for(cx, &self.address.route.owner).language;
        let hint = if self.calls.pending.is_some() {
            locale.tr("desktop.conversation.calls.sendingInvitation")
        } else {
            locale.tr("call.call")
        };
        let disabled = self.calls.pending.is_some() || self.address.route.scope.stream_id.is_nil();
        let id = if protected {
            "protected-call-heading"
        } else {
            "conversation-call-heading"
        };
        Some(icon_button(
            id,
            Icon::Phone,
            hint.into(),
            &self.calls.header_focus,
            disabled,
            palette,
            action(cx, Self::start_call),
        ))
    }

    /// Показывает действие звонка в карточке защищённого чата, включая недоступное состояние.
    pub(super) fn protected_call_button(
        &self,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let locale = Preferences::read_for(cx, &self.address.route.owner).language;
        let hint = if self.calls.pending.is_some() {
            locale.tr("desktop.conversation.calls.sendingInvitation")
        } else {
            locale.tr("call.call")
        };
        let id = "protected-call-details";
        let mut button = Button::new(id, "");
        button.disabled = !self.has_access()
            || !self.protected_call_route(cx)
            || self.favorites_presentation
            || !cfg!(feature = "livekit-calls")
            || self.calls.pending.is_some()
            || self.address.route.scope.stream_id.is_nil();
        let color = if button.disabled {
            palette.disabled
        } else {
            palette.text
        };
        button
            .render(
                palette,
                Some(&self.calls.details_focus),
                action(cx, Self::start_call),
            )
            .h(gpui::px(48.))
            .flex_1()
            .child(Icon::Phone.element(gpui::px(32.), color))
            .tooltip(move |_, app| tooltip(palette, hint.into(), app))
            .debug_selector(move || id.into())
    }

    /// Возвращает доступность звонка в карточке текущего собеседника.
    pub(super) fn peer_call_availability(&self, _cx: &App) -> Option<bool> {
        (self.has_access() && !self.favorites_presentation && cfg!(feature = "livekit-calls"))
            .then(|| self.calls.pending.is_none() && !self.address.route.scope.stream_id.is_nil())
    }

    /// Запускает звонок Workspace из шапки или правой панели.
    pub(super) fn start_call(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "livekit-calls")]
        self.create_workspace_call(cx);
        #[cfg(not(feature = "livekit-calls"))]
        let _ = cx;
    }

    /// Оставляет отказ в чате и возвращает возможность нажать кнопку ещё раз.
    pub(super) fn call_error(&self, palette: Palette, cx: &Context<Self>) -> Option<Div> {
        if !self.has_access() {
            return None;
        }
        if let Some(choices) = &self.calls.choices {
            let locale = Preferences::read_for(cx, &self.address.route.owner).language;
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .child(locale.tr("call.messageTitle"))
                    .children(choices.iter().map(|(id, date)| {
                        let id = *id;
                        div()
                            .id((gpui::ElementId::Uuid(id), "workspace-call-choice"))
                            .child(date.clone())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.calls.choices = None;
                                cx.emit(super::OpenWorkspaceCall {
                                    address: view.address.clone(),
                                    message: Uuid::nil(),
                                    meet: id,
                                });
                                cx.notify();
                            }))
                    }))
                    .child(
                        div()
                            .id("workspace-call-cancel")
                            .child(locale.tr("call.cancel"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.calls.choices = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        if !self.calls.failed {
            return None;
        }
        let locale = Preferences::read_for(cx, &self.address.route.owner).language;
        Some(
            label(
                palette,
                TextRole::Caption,
                locale.tr("desktop.conversation.calls.couldNotConfirmTheCallInvitation"),
            )
            .px_4()
            .py_1()
            .debug_selector(|| "conversation-call-error".into()),
        )
    }

    /// Определяет защищённый режим цели даже при временном отсутствии ключа.
    fn protected_call_route(&self, cx: &App) -> bool {
        self.sending
            .as_ref()
            .is_some_and(|sending| sending.view.read(cx).known_protected_destination())
    }

    /// Обновляет общий экран и рамку сведений, когда меняются кнопки звонка.
    fn refresh_call_controls(&self, cx: &mut Context<Self>) {
        if let Some(panel) = &self.details {
            panel.refresh_frame(cx);
        }
        cx.notify();
    }
}

#[cfg(feature = "livekit-calls")]
impl Conversation {
    /// Передаёт окну вход только для карточки, которая ещё есть в открытой истории.
    pub(super) fn open_workspace_call(
        &mut self,
        message: Uuid,
        meet: Uuid,
        cx: &mut Context<Self>,
    ) {
        if !self.has_access() {
            return;
        }
        let State::Ready(window) = &self.state else {
            return;
        };
        if !window
            .messages
            .iter()
            .any(|row| row.id == message && matches!(row.body, MessageBody::Call(id) if id == meet))
        {
            return;
        }
        cx.emit(super::OpenWorkspaceCall {
            address: self.address.clone(),
            message,
            meet,
        });
    }
}

#[cfg(feature = "livekit-calls")]
impl Conversation {
    /// Создаёт встречу обычной темы и передаёт подтверждённый UUID окну.
    fn create_workspace_call(&mut self, cx: &mut Context<Self>) {
        if !self.has_access() || self.favorites_presentation || self.calls.pending.is_some() {
            return;
        }
        let Some(runtime) = self.calls.runtime.clone() else {
            return;
        };
        let protected = self.protected_call_route(cx);
        let meet = *self.calls.create_id.get_or_insert_with(Uuid::new_v4);
        let address = self.address.clone();
        self.calls.failed = false;
        self.calls.choices = None;
        self.calls.pending = Some(cx.spawn(async move |weak, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    if protected {
                        let calls = services
                            .messenger
                            .list_workspace_calls(
                                &services.sync,
                                &address.route.owner,
                                address.generation,
                                address.route.scope,
                            )
                            .await?;
                        if !calls.is_empty() {
                            return Ok(calls
                                .into_iter()
                                .map(|call| (call.uuid, call.created_at))
                                .collect::<Vec<_>>());
                        }
                    }
                    services
                        .messenger
                        .create_workspace_call(
                            &services.sync,
                            &address.route.owner,
                            address.generation,
                            address.route.scope,
                            meet,
                        )
                        .await
                        .map(|call| vec![(call.uuid, call.created_at)])
                })
                .await;
            let _ = weak.update(cx, |view, cx| {
                let Some(result) = reply.for_current(Some(&view.address)) else {
                    return;
                };
                view.calls.pending.take();
                if !view.has_access() {
                    return;
                }
                match result {
                    Ok(Ok(calls)) if calls.len() > 1 && protected => {
                        view.calls.choices = Some(calls);
                    }
                    Ok(Ok(calls)) if calls.len() == 1 && (protected || calls[0].0 == meet) => {
                        let card_id = calls[0].0;
                        view.calls.create_id = None;
                        cx.emit(super::OpenWorkspaceCall {
                            address: view.address.clone(),
                            message: Uuid::nil(),
                            meet: card_id,
                        });
                    }
                    _ => view.calls.failed = true,
                }
                view.refresh_call_controls(cx);
            });
        }));
        self.refresh_call_controls(cx);
    }
}

impl Conversation {
    /// Проверяет видимую карточку встречи и обновляет её до завершения.
    pub(super) fn observe_workspace_meet(
        &mut self,
        topic: Uuid,
        meet: Uuid,
        cx: &mut Context<Self>,
    ) {
        let key = (topic, meet);
        if !self.has_access()
            || self.calls.checks.contains_key(&key)
            || matches!(
                self.calls.statuses.get(&key),
                Some(CallCardStatus::Failed | CallCardStatus::Ended)
            )
        {
            return;
        }
        let Some(runtime) = self.calls.runtime.clone() else {
            return;
        };
        let address = self.address.clone();
        if topic.is_nil()
            || address
                .route
                .scope
                .topic_id
                .is_some_and(|expected| expected != topic)
        {
            return;
        }
        self.calls.checks.insert(
            key,
            cx.spawn(async move |weak, cx| {
                let reply = runtime
                    .conversation(address, move |services, address| async move {
                        services
                            .messenger
                            .check_workspace_meet(
                                &services.auth,
                                &address.route.owner,
                                address.generation,
                                topic,
                                meet,
                            )
                            .await
                    })
                    .await;
                let status = match reply.value {
                    Ok(Ok(true)) => CallCardStatus::Ended,
                    Ok(Ok(false)) => CallCardStatus::Available,
                    _ => CallCardStatus::Failed,
                };
                let _ = weak.update(cx, |view, cx| {
                    if view.has_access()
                        && view.calls.statuses.get(&key) != Some(&CallCardStatus::Ended)
                    {
                        view.calls.statuses.insert(key, status);
                        cx.notify();
                    }
                });
                if status == CallCardStatus::Available {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(15))
                        .await;
                }
                let _ = weak.update(cx, |view, cx| {
                    view.calls.checks.remove(&key);
                    cx.notify();
                });
            }),
        );
    }

    /// Обновляет карточку после подтверждённого завершения встречи.
    #[cfg(feature = "livekit-calls")]
    pub(in crate::gpui_client) fn workspace_meet_did_end(
        &mut self,
        message: Uuid,
        meet: Uuid,
        cx: &mut Context<Self>,
    ) {
        let State::Ready(window) = &self.state else {
            return;
        };
        let Some(row) = window.messages.iter().find(|row| {
            row.id == message && matches!(row.body, MessageBody::Call(id) if id == meet)
        }) else {
            return;
        };
        let key = (row.topic_id, meet);
        self.calls.checks.remove(&key);
        self.calls.statuses.insert(key, CallCardStatus::Ended);
        cx.notify();
    }

    /// Повторяет проверку после ошибки сети.
    #[cfg(feature = "livekit-calls")]
    pub(super) fn retry_workspace_meet(&mut self, topic: Uuid, meet: Uuid, cx: &mut Context<Self>) {
        self.calls.statuses.remove(&(topic, meet));
        self.calls.checks.remove(&(topic, meet));
        self.observe_workspace_meet(topic, meet, cx);
        cx.notify();
    }
}
