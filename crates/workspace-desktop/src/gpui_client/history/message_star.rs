//! Меняет личную отметку из меню истории и согласует события со снимками ленты.

use std::collections::{HashMap, HashSet};

use gpui::{Context, Div, InteractiveElement, Styled};
use uuid::Uuid;
use workspace_core::{messenger::message_actions::MessageTarget, storage::HistoryMessage};

use super::{Conversation, State};
use crate::gpui_client::{
    contracts::ConversationReply,
    preferences::Language,
    ui::{Palette, TextRole, label},
};

/// Запросы открытого разговора и отметки, пришедшие во время чтения истории.
#[derive(Default)]
pub(super) struct MessageStars {
    pending: HashSet<Uuid>, // Размещения, для которых ещё выполняется команда.
    during_read: HashMap<Uuid, bool>, // Поправки только к уже запущенному чтению.
    failed: bool,           // Активный экран показывает ошибку последней команды.
}

impl MessageStars {
    /// Помечает размещение ожидающим и убирает прошлую ошибку перед новой командой.
    pub(super) fn begin(&mut self, id: Uuid) {
        self.pending.insert(id);
        self.failed = false;
    }

    /// Начинает очередное чтение. Новый снимок уже возьмёт записанные в Core отметки.
    pub(super) fn begin_read(&mut self) {
        self.during_read.clear();
    }

    /// Сохраняет подтверждённое событие поверх уже прочитанного устаревшего снимка.
    pub(super) fn reconcile(&self, rows: &mut [HistoryMessage]) {
        for row in rows {
            if let Some(&starred) = self.during_read.get(&row.id) {
                row.starred = Some(starred);
            }
        }
    }

    /// Убирает ошибку закрытого снимка, сохраняя блокировку выполняющихся команд.
    pub(super) fn clear_visible(&mut self) {
        self.begin_read();
        self.failed = false;
    }
}

impl Conversation {
    /// Проверяет размещение и доступность фоновой команды.
    pub(super) fn can_set_message_star(&self, row: &HistoryMessage) -> bool {
        let scope = self.address.route.scope;
        self.avatar_runtime.is_some()
            && !self.message_stars.pending.contains(&row.id)
            && !row.stream_id.is_nil()
            && !row.topic_id.is_nil()
            && row.stream_id == scope.stream_id
            && scope.topic_id.is_none_or(|topic| topic == row.topic_id)
    }

    /// Выполняет только одну команду для размещения в текущем входе.
    pub(super) fn set_message_star(
        &mut self,
        row: &HistoryMessage,
        starred: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = self.avatar_runtime.clone() else {
            return;
        };
        if !self.can_set_message_star(row) {
            return;
        }
        let id = row.id;
        self.message_stars.begin(id);
        let address = self.address.clone();
        let target = MessageTarget {
            scope: address.route.scope,
            topic_id: row.topic_id,
            message_id: id,
        };
        let operation = Uuid::new_v4();
        log::debug!("gpui_history op_id={operation} event=message_star_requested message_id={id}");
        cx.notify();
        cx.spawn(async move |entity, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    services
                        .messenger
                        .set_message_star(
                            &services.auth,
                            &services.sync,
                            &address.route.owner,
                            address.generation,
                            target,
                            starred,
                        )
                        .await
                })
                .await;
            let success = matches!(reply.value, Ok(Ok(())));
            log::debug!(
                "gpui_history op_id={operation} event=message_star_completed message_id={id} success={success}"
            );
            let _ = entity.update(cx, |view, cx| {
                view.finish_message_star(
                    id,
                    ConversationReply {
                        address: reply.address,
                        value: success,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Завершает запрос только на экране, который его отправил.
    pub(super) fn finish_message_star(
        &mut self,
        id: Uuid,
        reply: ConversationReply<bool>,
        cx: &mut Context<Self>,
    ) {
        let Some(success) = reply.for_current(Some(self.address())) else {
            return;
        };
        if !self.message_stars.pending.remove(&id) {
            return;
        }
        // Даже при повторной установке Core присылает подтверждённое значение отдельным событием.
        if !success {
            self.message_stars.failed = self.has_access();
        }
        cx.notify();
    }

    /// Меняет только личное поле видимой строки, сохраняя тело и открытые вложения.
    pub(super) fn apply_message_star(&mut self, id: Uuid, starred: bool, cx: &mut Context<Self>) {
        if self.active.is_some() {
            self.message_stars.during_read.insert(id, starred);
        }
        if let State::Ready(history) = &mut self.state
            && let Some(row) = history.messages.iter_mut().find(|row| row.id == id)
        {
            row.starred = Some(starred);
        }
        self.viewport.set_message_star(id, starred);
        cx.notify();
    }

    /// Показывает ошибку команды там же, где ошибки действий над сообщением.
    pub(super) fn message_star_error(&self, palette: Palette, language: Language) -> Option<Div> {
        self.message_stars.failed.then(|| {
            label(palette, TextRole::Caption, language.tr("message.starError"))
                .px_4()
                .py_1()
                .debug_selector(|| "history-star-error".into())
        })
    }

    /// Возвращает состояние значка подтверждённой строки для теста окна.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_message_starred(&self, id: Uuid) -> Option<bool> {
        self.viewport.tested_message_starred(id)
    }
}
