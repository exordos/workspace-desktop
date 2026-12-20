//! Хранит группы баннеров, связывает их с подтверждённым чтением и вызывает адаптер ОС.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui::{AnyWindowHandle, Context};
use uuid::Uuid;
use workspace_core::{
    storage::{HistoryScope, HistoryTime},
    sync::{SyncChange, SyncUpdate},
};

use super::{AccountSession, Client, RuntimeEvent, WindowPlatform, keeps_session};
use crate::platform::notifications::NotificationClick;

const READ_ATTEMPTS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(250),
    Duration::from_millis(750),
    Duration::from_secs(2),
];
const READ_HINT_LIFETIME: Duration = Duration::from_secs(4);

/// Адресует группу в рамках одного входа и одной лички или темы.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct GroupKey {
    session: AccountSession, // Владелец и поколение входа.
    scope: HistoryScope,     // Точный стрим или пара стрим и тема.
}

/// Хранит идентификатор баннера и все входящие, о которых он сообщил.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Group {
    id: String, // Уникальный идентификатор ОС на весь срок жизни этой группы.
    latest: (Uuid, Option<HistoryTime>), // Цель клика и её время на сервере, если оно известно.
    messages: Vec<Uuid>, // Сообщения в порядке поступления кандидатов.
}

/// Отдельная запись для проверки вызовов ОС через штатный маршрут окна.
#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum NotificationCommand {
    Show(String, NotificationClick), // Обновление баннера с идентификатором и целью.
    Remove(String),                  // Снятие ожидающего или доставленного баннера.
}

/// Реестр окна и память о повторах на срок жизни входа.
#[derive(Default)]
pub(super) struct NotificationGroups {
    pub(super) window: Option<AnyWindowHandle>, // Окно для проверки фокуса при событии из Core.
    groups: HashMap<GroupKey, Group>,           // Баннеры, которые ещё могут присутствовать в ОС.
    seen: HashMap<AccountSession, HashSet<Uuid>>, // Уже обработанные UUID, в том числе после снятия.
    read_hints: HashMap<(AccountSession, Option<HistoryScope>), Instant>, // Недавний сигнал без UUID.
    read_checks: HashMap<String, bool>, // Сверка по ID баннера и признак нового сигнала во время неё.
    #[cfg(test)]
    pub(super) commands: Vec<NotificationCommand>, // Вызовы системного адаптера в тесте окна.
}

impl NotificationGroups {
    /// Добавляет входящее один раз, сохраняя системный идентификатор при обновлении.
    fn register(
        &mut self,
        click: &NotificationClick,
        created_at: Option<HistoryTime>,
    ) -> Option<(GroupKey, Group)> {
        let message = Uuid::parse_str(&click.target.message_id).ok()?;
        let key = GroupKey {
            session: AccountSession {
                owner: click.target.context.clone(),
                generation: click.generation,
            },
            scope: click.target.scope,
        };
        if !self
            .seen
            .entry(key.session.clone())
            .or_default()
            .insert(message)
        {
            return None;
        }
        let group = self.groups.entry(key.clone()).or_insert_with(|| Group {
            id: Uuid::new_v4().simple().to_string(),
            latest: (message, created_at.clone()),
            messages: Vec::new(),
        });
        // Порядок доставки событий может отличаться от времени отправки сообщения.
        if (created_at.as_ref(), message) > (group.latest.1.as_ref(), group.latest.0) {
            group.latest = (message, created_at);
        }
        group.messages.push(message);
        Some((key, group.clone()))
    }

    /// Применяет подтверждение только к снимку, который Core проверил целиком.
    fn confirm_read(&mut self, key: &GroupKey, checked: &Group) -> Option<String> {
        (self.groups.get(key) == Some(checked))
            .then(|| self.groups.remove(key))
            .flatten()
            .map(|group| group.id)
    }

    /// Запоминает область чтения даже до появления группы.
    fn remember_read_hint(&mut self, session: AccountSession, scope: Option<HistoryScope>) {
        self.prune_read_hints();
        self.read_hints.insert((session, scope), Instant::now());
    }

    /// Проверяет, нужен ли REST для только что зарегистрированной группы.
    fn has_read_hint(&mut self, key: &GroupKey) -> bool {
        self.prune_read_hints();
        self.read_hints.keys().any(|(session, scope)| {
            *session == key.session
                && scope.is_none_or(|scope| read_affects_group(scope, key.scope))
        })
    }

    /// Убирает устаревшие подсказки, чтобы обычный показ снова опирался только на локальные флаги.
    fn prune_read_hints(&mut self) {
        self.read_hints
            .retain(|_, received| received.elapsed() < READ_HINT_LIFETIME);
    }

    /// Убирает группы и историю повторов завершившихся входов.
    fn retain_sessions(&mut self, keep: impl Fn(&AccountSession) -> bool) -> Vec<String> {
        self.seen.retain(|session, _| keep(session));
        self.read_hints.retain(|(session, _), _| keep(session));
        let mut removed = Vec::new();
        self.groups.retain(|key, group| {
            let keep = keep(&key.session);
            if !keep {
                removed.push(group.id.clone());
            }
            keep
        });
        removed
    }
}

/// Сопоставляет область флагов с группой. Группа лички может включать строки разных тем.
fn read_affects_group(update: HistoryScope, group: HistoryScope) -> bool {
    update.stream_id == group.stream_id
        && update
            .topic_id
            .zip(group.topic_id)
            .is_none_or(|(a, b)| a == b)
}

impl Client {
    /// Сверяет чтение и входы независимо от выбранного аккаунта и открытой страницы.
    pub(super) fn sync_notification_groups(
        &mut self,
        event: &RuntimeEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            RuntimeEvent::Accounts(accounts) => {
                let removed = self.notification_groups.retain_sessions(|session| {
                    keeps_session(accounts, &session.owner, session.generation)
                });
                for id in removed {
                    self.remove_message_notification(id, cx);
                }
                // Пока вход восстанавливался, подтверждение чтения могло прийти раньше снимка.
                self.reconcile_notification_groups(|_| true, false, cx);
            }
            RuntimeEvent::Sync(SyncUpdate {
                context,
                generation,
                change,
                ..
            }) => {
                let (scope, verify_on_server) = match change {
                    SyncChange::HistoryReadChanged { scope } => (Some(*scope), false),
                    SyncChange::HistoryReadRevalidate { scope } => {
                        self.notification_groups.remember_read_hint(
                            AccountSession {
                                owner: context.clone(),
                                generation: *generation,
                            },
                            *scope,
                        );
                        (*scope, true)
                    }
                    SyncChange::MessengerSourceReady => (None, true),
                    _ => return,
                };
                self.reconcile_notification_groups(
                    |key| {
                        key.session.owner == *context
                            && key.session.generation == *generation
                            && scope.is_none_or(|scope| read_affects_group(scope, key.scope))
                    },
                    verify_on_server,
                    cx,
                );
            }
            RuntimeEvent::SyncLagged => self.reconcile_notification_groups(|_| true, true, cx),
            RuntimeEvent::Stopped(_) => {
                for id in self.notification_groups.retain_sessions(|_| false) {
                    self.remove_message_notification(id, cx);
                }
            }
            _ => {}
        }
    }

    /// Передаёт новый снимок баннера системному адаптеру и сверяет чтение.
    pub(super) fn show_message_notification(
        &mut self,
        mut click: NotificationClick,
        created_at: Option<HistoryTime>,
        cx: &mut Context<Self>,
    ) {
        if self.notification_conversation_visible(&click, cx) {
            return;
        }
        let Some((key, group)) = self.notification_groups.register(&click, created_at) else {
            return;
        };
        click.target.message_id = group.latest.0.to_string();
        #[cfg(test)]
        self.notification_groups
            .commands
            .push(NotificationCommand::Show(group.id.clone(), click.clone()));
        let label = self.labels.get(&click.target.context.account_id);
        WindowPlatform::show_notification(cx, &group.id, click, label.map(String::as_str));
        if self.notification_groups.has_read_hint(&key) {
            self.revalidate_notification(key, group.id, cx);
        } else {
            self.check_notification_read(key, group, cx);
        }
    }

    /// Проверяет, виден ли тот же разговор в активном рабочем окне.
    fn notification_conversation_visible(
        &self,
        click: &NotificationClick,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(window) = self.notification_groups.window else {
            return false;
        };
        if !self.shell.conversation().is_some_and(|address| {
            address.route.owner == click.target.context
                && address.generation == click.generation
                && address.route.scope == click.target.scope
        }) {
            return false;
        }
        window
            .update(cx, |_, window, app| {
                window.is_window_active() && self.conversation_read_surface_visible(window, app)
            })
            .unwrap_or(false)
    }

    /// Запускает сверку каждого подходящего баннера.
    fn reconcile_notification_groups(
        &mut self,
        matches: impl Fn(&GroupKey) -> bool,
        verify_on_server: bool,
        cx: &mut Context<Self>,
    ) {
        let groups: Vec<_> = self
            .notification_groups
            .groups
            .iter()
            .filter(|(key, _)| matches(key))
            .map(|(key, group)| (key.clone(), group.clone()))
            .collect();
        for (key, group) in groups {
            if verify_on_server {
                self.revalidate_notification(key, group.id, cx);
            } else {
                self.check_notification_read(key, group, cx);
            }
        }
    }

    /// Проверяет локальные флаги без запроса к серверу.
    fn check_notification_read(&self, key: GroupKey, group: Group, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        cx.spawn(async move |client, cx| {
            if runtime
                .notification_messages_read(
                    key.session.clone(),
                    key.scope,
                    group.messages.clone(),
                    false,
                )
                .await
            {
                let _ = client.update(cx, |client, cx| {
                    client.apply_notification_read(&key, &group, cx)
                });
            }
        })
        .detach();
    }

    /// Сверяет серверные флаги последовательно для одного баннера и ограничивает повторы.
    fn revalidate_notification(&mut self, key: GroupKey, id: String, cx: &mut Context<Self>) {
        if let Some(pending) = self.notification_groups.read_checks.get_mut(&id) {
            *pending = true;
            return;
        }
        self.notification_groups
            .read_checks
            .insert(id.clone(), false);
        let runtime = self.runtime.clone();
        cx.spawn(async move |client, cx| {
            'check: loop {
                for delay in READ_ATTEMPTS {
                    if !delay.is_zero() {
                        cx.background_executor().timer(delay).await;
                    }
                    let Ok(Some(group)) = client.update(cx, |client, _| {
                        client
                            .notification_groups
                            .groups
                            .get(&key)
                            .filter(|group| group.id == id)
                            .cloned()
                    }) else {
                        break 'check;
                    };
                    let read = runtime
                        .notification_messages_read(
                            key.session.clone(),
                            key.scope,
                            group.messages.clone(),
                            true,
                        )
                        .await;
                    if read
                        && client
                            .update(cx, |client, cx| {
                                client.apply_notification_read(&key, &group, cx)
                            })
                            .unwrap_or(true)
                    {
                        break 'check;
                    }
                }
                // Новый сигнал во время последней попытки получает свою серию без параллельного REST.
                if !client
                    .update(cx, |client, _| {
                        client
                            .notification_groups
                            .read_checks
                            .get_mut(&id)
                            .is_some_and(std::mem::take)
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
            let _ = client.update(cx, |client, _| {
                client.notification_groups.read_checks.remove(&id)
            });
        })
        .detach();
    }

    /// Снимает только ту версию группы, которую полностью подтвердил Core.
    fn apply_notification_read(
        &mut self,
        key: &GroupKey,
        group: &Group,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.notification_groups.confirm_read(key, group) else {
            return false;
        };
        self.remove_message_notification(id, cx);
        true
    }

    /// Снимает одно уведомление мессенджера, которое могло ещё ожидать показа.
    fn remove_message_notification(&mut self, id: String, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.notification_groups
            .commands
            .push(NotificationCommand::Remove(id.clone()));
        WindowPlatform::remove_notification(cx, &id);
    }
}

#[cfg(test)]
mod tests {
    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
    };

    use super::*;

    /// Создаёт событие с адресом входа, темы и сообщения.
    fn click(
        owner: &str,
        generation: u64,
        topic: Option<u128>,
        message: u128,
    ) -> NotificationClick {
        NotificationClick {
            generation: SessionGeneration(generation),
            target: NotificationTarget {
                context: OwnerContext {
                    account_id: AccountId(owner.to_owned()),
                    server: "https://workspace.test".into(),
                    organization_id: "org".into(),
                    project_id: "project".into(),
                    user_id: owner.into(),
                },
                scope: HistoryScope {
                    stream_id: Uuid::from_u128(1),
                    topic_id: topic.map(Uuid::from_u128),
                },
                message_id: Uuid::from_u128(message).to_string(),
            },
        }
    }

    #[test]
    /// Событие темы проверяет личку целиком и не сверяет чужую тему канала.
    fn notification_read_from_topic_affects_only_matching_topic_or_whole_stream() {
        let scope = |stream, topic: Option<u128>| HistoryScope {
            stream_id: Uuid::from_u128(stream),
            topic_id: topic.map(Uuid::from_u128),
        };
        let update = scope(1, Some(2));
        assert!(read_affects_group(update, scope(1, None)));
        assert!(read_affects_group(update, update));
        assert!(!read_affects_group(update, scope(1, Some(3))));
        assert!(!read_affects_group(update, scope(4, None)));
        assert!(read_affects_group(scope(1, None), update));
    }

    #[test]
    /// Проверяет склейку, границы группы и повтор после удаления баннера.
    fn group_is_per_session_and_exact_scope() {
        let mut registry = NotificationGroups::default();
        let (key, first) = registry
            .register(&click("a", 1, Some(2), 10), None)
            .unwrap();
        let (_, second) = registry
            .register(&click("a", 1, Some(2), 11), None)
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.messages, [Uuid::from_u128(10), Uuid::from_u128(11)]);
        assert!(
            registry
                .register(&click("a", 1, Some(2), 10), None)
                .is_none()
        );

        for target in [
            click("a", 1, Some(3), 12),
            click("a", 1, None, 13),
            click("b", 1, Some(2), 10),
            click("a", 2, Some(2), 10),
        ] {
            let (_, other) = registry.register(&target, None).unwrap();
            assert_ne!(other.id, first.id);
        }
        assert_eq!(registry.confirm_read(&key, &second), Some(first.id));
        assert_eq!(registry.groups.len(), 4);
        assert!(
            registry
                .register(&click("a", 1, Some(2), 10), None)
                .is_none()
        );
    }

    #[test]
    /// Проверяет, что поздно доставленное старое событие не меняет цель клика.
    fn click_keeps_newest_server_message_despite_delivery_order() {
        let earlier = HistoryTime::parse("2026-01-01T00:00:00Z");
        let later = HistoryTime::parse("2026-01-01T00:00:01Z");
        let mut registry = NotificationGroups::default();
        let (_, newest) = registry
            .register(&click("a", 1, Some(2), 10), later.clone())
            .unwrap();
        let (_, delayed) = registry
            .register(&click("a", 1, Some(2), 12), earlier)
            .unwrap();
        assert_eq!(delayed.id, newest.id);
        assert_eq!(delayed.latest.0, Uuid::from_u128(10));
        assert_eq!(delayed.messages.len(), 2);

        let (_, tie) = registry
            .register(&click("a", 1, Some(2), 11), later)
            .unwrap();
        assert_eq!(tie.latest.0, Uuid::from_u128(11));
        let (_, without_time) = registry
            .register(&click("a", 1, Some(2), 13), None)
            .unwrap();
        assert_eq!(without_time.latest.0, Uuid::from_u128(11));
        assert!(without_time.messages.contains(&Uuid::from_u128(13)));
    }

    #[test]
    /// Проверяет, что завершившаяся сверка не закроет новое сообщение или новый вход.
    fn late_reads_and_logout_only_remove_their_own_snapshot() {
        let mut registry = NotificationGroups::default();
        let (key, checked) = registry
            .register(&click("a", 1, Some(2), 10), None)
            .unwrap();
        let (_, updated) = registry
            .register(&click("a", 1, Some(2), 11), None)
            .unwrap();
        let (replacement, next) = registry
            .register(&click("a", 2, Some(2), 10), None)
            .unwrap();

        assert_eq!(registry.confirm_read(&key, &checked), None);
        assert_eq!(
            registry.retain_sessions(|session| session == &replacement.session),
            [updated.id]
        );
        assert_eq!(registry.confirm_read(&key, &checked), None);
        assert_eq!(registry.confirm_read(&replacement, &next), Some(next.id));
    }
}
