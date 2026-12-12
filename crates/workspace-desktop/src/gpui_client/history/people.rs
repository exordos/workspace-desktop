//! Подписывает видимую историю на аватары и получает краткие имена по точным UUID.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use futures::{StreamExt, stream};
use gpui::{App, Context, ImageSource, Task};
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext, SessionGeneration},
    messenger::MessengerSource,
    sync::Sync,
};

use super::{Conversation, quick_actions::HistoryPerson};
use crate::gpui_client::runtime::RuntimeClient;

const PROFILE_BATCH: usize = 16;
const PROFILE_CONCURRENCY: usize = 4;

/// Читает публичное имя участника в пределах текущего входа.
pub(super) async fn reference_name(
    messenger: &MessengerSource,
    sync: &Sync,
    owner: &OwnerContext,
    generation: SessionGeneration,
    id: Uuid,
) -> Option<String> {
    messenger
        .reference_user_profile(sync, owner, generation, id)
        .await
        .ok()
        .flatten()
        .map(|profile| profile.display_name)
        .filter(|name| !name.trim().is_empty())
}

/// Короткие подписи только для людей, которые ещё нужны видимой истории.
#[derive(Default)]
pub(super) struct HistoryPeople {
    pub(super) labels: Rc<HashMap<Uuid, HistoryPerson>>, // Готовые публичные имена кадра.
    known_peer: Option<Uuid>, // Собеседник, чьё имя уже есть в каталоге текущего входа.
    checked: HashSet<Uuid>,   // Проверенные UUID, в том числе недоступные владельцу.
    request: Option<Task<()>>, // Один пакет, пока пользователь может прокрутить ленту дальше.
}

impl HistoryPeople {
    /// Убирает только данные людей, которые больше не нужны видимой области.
    pub(super) fn retain(&mut self, users: &[Uuid]) {
        let visible = |id: &Uuid| users.binary_search(id).is_ok();
        self.checked.retain(visible);
        if self.labels.keys().any(|id| !visible(id)) {
            Rc::make_mut(&mut self.labels).retain(|id, _| visible(id));
        }
    }

    /// Использует подпись лички для видимого собеседника и обновляет её при смене каталога.
    fn use_known_peer(&mut self, peer: Option<(Uuid, &str)>) {
        let next = peer.map(|(id, _)| id);
        if self.known_peer != next
            && let Some(previous) = self.known_peer
        {
            Rc::make_mut(&mut self.labels).remove(&previous);
            self.checked.remove(&previous);
        }
        self.known_peer = next;
        if let Some((id, name)) = peer
            && self
                .labels
                .get(&id)
                .is_none_or(|person| person.name.as_ref() != name)
        {
            Rc::make_mut(&mut self.labels).insert(id, name.to_owned().into());
        }
    }
}

impl Conversation {
    /// Собирает декодированные фотографии только для людей, нужных видимым строкам.
    pub(super) fn history_avatar_images(&self, app: &App) -> HashMap<Uuid, ImageSource> {
        self.history_avatar_users
            .iter()
            .copied()
            .filter_map(|id| Some((id, self.history_avatars.image(id, app)?)))
            .collect()
    }

    /// Показывает тесту имя из принятого снимка разрешённых профилей.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_history_person_name(&self, id: Uuid) -> Option<&str> {
        self.history_people
            .labels
            .get(&id)
            .map(|person| person.name.as_ref())
    }

    /// Проверяет текущий вид единственного аватара в той же проекции, из которой рисуется кнопка.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_single_reaction_avatar_is_photo(
        &self,
        message: Uuid,
        emoji: &str,
        cx: &Context<Self>,
    ) -> Option<bool> {
        let locale = super::Preferences::read_for(cx, &self.address.route.owner).language;
        let controls = self.reaction_controls(locale, cx)?;
        let avatars = super::quick_actions::reaction_avatars(
            controls.groups(message),
            &self.history_avatar_images(cx),
            &self.history_people.labels,
        );
        let [avatar] = avatars.get(emoji)?.as_slice() else {
            return None;
        };
        Some(matches!(
            avatar,
            super::quick_actions::ReactionAvatar::Photo(_)
        ))
    }

    /// Запрашивает точные профили в текущем входе и принимает лишь ещё нужные подписи.
    pub(super) fn refresh_history_people(
        &mut self,
        runtime: &RuntimeClient,
        cx: &mut Context<Self>,
    ) {
        let peer = self
            .heading
            .direct_peer_id
            .zip(self.heading.chat.as_deref())
            .filter(|(id, name)| {
                self.history_avatar_users.binary_search(id).is_ok() && !name.trim().is_empty()
            });
        self.history_people.use_known_peer(peer);
        if self.history_people.request.is_some() {
            return;
        }
        let waiting: Vec<_> = self
            .history_avatar_users
            .iter()
            .copied()
            .filter(|id| {
                self.history_people.known_peer != Some(*id)
                    && !self.history_people.checked.contains(id)
            })
            .take(PROFILE_BATCH)
            .collect();
        if waiting.is_empty() {
            return;
        }
        let address = self.address.clone();
        let runtime = runtime.clone();
        let task = cx.spawn(async move |view, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let owner = &address.route.owner;
                    let generation = address.generation;
                    let messenger = &services.messenger;
                    let sync = &services.sync;
                    stream::iter(waiting)
                        .map(|id| async move {
                            let name = reference_name(messenger, sync, owner, generation, id).await;
                            (id, name)
                        })
                        .buffer_unordered(PROFILE_CONCURRENCY)
                        .collect::<Vec<_>>()
                        .await
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.address != reply.address || !view.has_access() || !view.avatars_visible {
                    return;
                }
                view.history_people.request.take();
                let Ok(profiles) = reply.value else {
                    return;
                };
                let mut changed = false;
                for (id, name) in profiles {
                    if view.history_avatar_users.binary_search(&id).is_err()
                        || view.history_people.known_peer == Some(id)
                    {
                        continue;
                    }
                    view.history_people.checked.insert(id);
                    if let Some(name) = name {
                        Rc::make_mut(&mut view.history_people.labels).insert(id, name.into());
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
                view.refresh_history_people(&runtime, cx);
            });
        });
        self.history_people.request = Some(task);
    }
}
