//! Открывает окно вокруг первого непрочитанного сообщения без выдачи отметки о прочтении.

use super::{ChatConversation, HistoryEdge};
use crate::sections::SectionReadError;
use workspace_core::{
    messenger::history::OpenHistoryError, notification_target::NotificationTarget,
};

/// Серверная граница непрочитанного и возможность поставить её в список Android.
#[derive(uniffi::Record)]
pub struct ChatUnreadAnchor {
    pub message_id: String, // Публичный UUID первой непрочитанной строки.
    pub topic_id: String,   // Фактическая тема, в том числе в личке.
    pub eligible: bool,     // Core может отметить строку только после наблюдения.
    pub in_window: bool,    // Android может прокрутить открытое окно к этому UUID.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Переходит к серверной границе текущего разговора и публикует новое окно.
    pub async fn focus_first_unread(&self) -> Result<Option<ChatUnreadAnchor>, SectionReadError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        let Some(anchor) = services
            .source
            .first_unread(&services.sync, &self.owner, self.generation, self.scope)
            .await?
        else {
            self.services()?;
            return Ok(None);
        };
        let target = anchor.boundary.target;
        let message_id = target.message_id.to_string();
        let opening = match self.scope.topic_id {
            Some(topic) => {
                services
                    .source
                    .open_topic_history_with_media(
                        &services.sync,
                        &self.owner,
                        self.generation,
                        self.scope.stream_id,
                        topic,
                        target.message_id,
                    )
                    .await
            }
            None => {
                services
                    .source
                    .open_direct_history_with_media(
                        &services.sync,
                        &NotificationTarget {
                            context: self.owner.clone(),
                            scope: self.scope,
                            message_id: message_id.clone(),
                        },
                        self.generation,
                    )
                    .await
            }
        };
        self.services()?;
        let closed = self.closed.borrow();
        if *closed {
            return Err(SectionReadError::StaleSession);
        }
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || {
                let in_window = match opening {
                    Ok(opening) => {
                        state.window_id = opening.window.id;
                        self.publish_change();
                        opening.window.messages.iter().any(|message| {
                            message.id == target.message_id
                                && !matches!(
                                    message.body,
                                    workspace_core::storage::MessageBody::KeyService { .. }
                                )
                        })
                    }
                    Err(OpenHistoryError::MessageMissing) if !anchor.eligible => false,
                    Err(error) => return Err(error.into()),
                };
                Ok(Some(ChatUnreadAnchor {
                    message_id,
                    topic_id: target.topic_id.to_string(),
                    eligible: anchor.eligible,
                    in_window,
                }))
            })?
    }

    /// Догружает сообщения после открытой границы непрочитанного.
    pub async fn load_newer(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        let current = services.sync.refresh_history_window(
            &self.owner,
            self.generation,
            self.scope,
            state.window_id,
        )?;
        if current.is_some_and(|window| window.newer == HistoryEdge::Unchecked) {
            self.refresh_newer_edge(&services, &mut state).await?;
            self.publish_change();
            return Ok(());
        }
        let window = services
            .source
            .load_newer_history(
                &services.sync,
                &self.owner,
                self.generation,
                self.scope,
                state.window_id,
            )
            .await?;
        self.services()?;
        state.window_id = window.id;
        self.publish_change();
        Ok(())
    }
}
