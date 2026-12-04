//! Удерживает редактор исходного чата, пока его диктовка заканчивается в фоне.
//! При возврате новый экран получает тот же редактор вместе с его черновиком.

use gpui::{Context, Entity};
use uuid::Uuid;
use workspace_core::sync::{HistoryRevocation, SyncUpdate};

use super::{Client, keeps_session};
use crate::gpui_client::{
    composer::Composer,
    contracts::{ChatEntry, ConversationAddress},
};

/// Композер, оставленный в окне после перехода из разговора.
pub(super) struct ParkedDictation {
    address: ConversationAddress, // Исходный вход и область истории.
    draft: Option<Uuid>,          // Точный черновик, если его открыли из списка.
    composer: Entity<Composer>,   // Редактор, который принимает результаты распознавания.
}

impl Client {
    /// Сохраняет только редактор с активной диктовкой, не удерживая историю чата.
    pub(super) fn park_current_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(conversation) = &self.conversation else {
            return;
        };
        let address = conversation.read(cx).address().clone();
        let Some((composer, draft)) =
            conversation.update(cx, |view, cx| view.take_dictation_composer(cx))
        else {
            return;
        };
        if !keeps_session(
            self.shell.accounts(),
            &address.route.owner,
            address.generation,
        ) {
            composer.update(cx, Composer::revoke_draft);
            return;
        }
        composer.update(cx, Composer::park_dictation);
        if composer.read(cx).has_active_dictation() {
            self.parked_dictations.push(ParkedDictation {
                address,
                draft,
                composer,
            });
        }
    }

    /// Возвращает редактор этой темы независимо от позиции открываемой истории.
    pub(super) fn resume_parked_dictation(
        &mut self,
        address: &ConversationAddress,
        draft: Option<Uuid>,
        cx: &Context<Self>,
    ) -> Option<Entity<Composer>> {
        if address.route.entry == ChatEntry::Archived {
            return None;
        }
        let matches_chat = |item: &ParkedDictation| {
            item.address.generation == address.generation
                && item.address.route.owner == address.route.owner
                && item.address.route.scope == address.route.scope
        };
        let index = self
            .parked_dictations
            .iter()
            .rposition(|item| {
                matches_chat(item)
                    && match draft {
                        Some(id) => {
                            item.composer.read(cx).dictation_draft_id().or(item.draft) == Some(id)
                        }
                        None => item.draft.is_none(),
                    }
            })
            .or_else(|| {
                // При обычном возврате подхватываем и диктовку из явно открытого черновика.
                if draft.is_none() {
                    self.parked_dictations.iter().rposition(matches_chat)
                } else {
                    None
                }
            })?;
        Some(self.parked_dictations.remove(index).composer)
    }

    /// Отзывает черновики завершившегося входа или области, к которой больше нет доступа.
    pub(super) fn retain_dictations(
        &mut self,
        keep: impl Fn(&ConversationAddress, &Composer) -> bool,
        cx: &mut Context<Self>,
    ) {
        self.parked_dictations.retain(|item| {
            if keep(&item.address, item.composer.read(cx)) {
                true
            } else {
                item.composer.update(cx, Composer::revoke_draft);
                false
            }
        });
    }

    /// Прерывает фоновую диктовку по тому же событию Sync, что отзывает черновик.
    pub(super) fn revoke_dictations(
        &mut self,
        update: &SyncUpdate,
        revoked: Option<HistoryRevocation>,
        cx: &mut Context<Self>,
    ) {
        self.retain_dictations(
            |address, composer| {
                if address.route.owner != update.context || address.generation != update.generation
                {
                    return true;
                }
                let scope = address.route.scope;
                match revoked {
                    None => false,
                    Some(HistoryRevocation::Stream(stream)) => scope.stream_id != stream,
                    Some(HistoryRevocation::Topic {
                        stream_id,
                        topic_id,
                    }) => {
                        scope.stream_id != stream_id
                            || scope
                                .topic_id
                                .or(composer.dictation_draft_topic())
                                .is_some_and(|topic| topic != topic_id)
                    }
                }
            },
            cx,
        );
    }
}
