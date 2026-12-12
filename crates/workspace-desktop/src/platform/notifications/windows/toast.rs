//! Формирует XML баннера и хранит показанные уведомления вместе с их целями.
//! Эти операции можно проверить без запуска WinRT.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::NotificationClick;

/// Верхняя граница числа живых подписок, если Windows не сообщила о завершении.
const MAX_PENDING: usize = 256;
/// Запас времени для очистки подписки, если событие от Windows потерялось.
const CALLBACK_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// Вставляет текст в шаблон Windows с двумя строками.
pub(super) fn toast_xml(title: &str, body: &str) -> String {
    let mut xml = String::from(r#"<toast><visual><binding template="ToastGeneric"><text>"#);
    append_xml_text(&mut xml, title);
    xml.push_str("</text><text>");
    append_xml_text(&mut xml, body);
    xml.push_str("</text></binding></visual></toast>");
    xml
}

/// Экранирует разметку и заменяет символы, запрещённые в XML 1.0.
fn append_xml_text(xml: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            '\'' => xml.push_str("&apos;"),
            '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                xml.push('\u{fffd}');
            }
            _ => xml.push(character),
        }
    }
}

/// Держит ресурсы подписки и цель до завершения каждого баннера.
struct PendingToast<T> {
    _resource: T,             // Подписки и сам баннер живут до удаления записи.
    click: NotificationClick, // Цель вместе с поколением входа.
    expires_at: Instant,      // Момент резервной очистки при отсутствии события Windows.
}

/// Сопоставляет внутренние номера баннеров с их подписками и целями.
pub(super) struct PendingToasts<T> {
    entries: BTreeMap<u64, PendingToast<T>>, // Номера растут в порядке отправки.
}

impl<T> PendingToasts<T> {
    /// Создаёт пустой список показанных баннеров.
    pub(super) fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Отправляет уже подписанный баннер и оставляет подписки только при успехе.
    pub(super) fn deliver<E>(
        &mut self,
        id: u64,
        click: NotificationClick,
        resource: T,
        show: impl FnOnce(&T) -> Result<(), E>,
    ) -> Result<(), E> {
        show(&resource)?;
        if self.entries.len() >= MAX_PENDING {
            self.entries.pop_first();
        }
        self.entries.insert(
            id,
            PendingToast {
                _resource: resource,
                click,
                expires_at: Instant::now() + CALLBACK_LIFETIME,
            },
        );
        Ok(())
    }

    /// Снимает подписки и возвращает точную цель только для первого события по номеру.
    pub(super) fn finish(&mut self, id: u64) -> Option<NotificationClick> {
        self.entries.remove(&id).map(|pending| pending.click)
    }

    /// Удаляет просроченные подписки и сообщает, когда снова проверить список.
    pub(super) fn expire(&mut self, now: Instant) -> Option<Duration> {
        while let Some((_, entry)) = self.entries.first_key_value() {
            if entry.expires_at > now {
                return Some(entry.expires_at - now);
            }
            self.entries.pop_first();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
    };

    use super::*;

    /// Строит цель с различимыми сообщением и поколением входа.
    fn sample_click(message: &str, generation: u64) -> NotificationClick {
        NotificationClick {
            target: NotificationTarget {
                context: OwnerContext {
                    account_id: AccountId("account".into()),
                    server: "https://workspace.example.test".into(),
                    organization_id: "organization".into(),
                    project_id: "project".into(),
                    user_id: "user".into(),
                },
                conversation_id: "conversation".into(),
                message_id: message.into(),
            },
            generation: SessionGeneration(generation),
        }
    }

    /// Имитирует подписку и фиксирует момент её освобождения.
    struct Subscription(Rc<Cell<usize>>); // Число освобождённых подписок.

    impl Drop for Subscription {
        /// Увеличивает счётчик снятых подписок.
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// Текст сообщения не становится разметкой и сохраняет читаемые символы.
    #[test]
    fn toast_text_is_escaped() {
        assert_eq!(
            toast_xml("Имя <&>", "\"Текст\" '\0\n"),
            "<toast><visual><binding template=\"ToastGeneric\"><text>Имя &lt;&amp;&gt;</text><text>&quot;Текст&quot; &apos;�\n</text></binding></visual></toast>"
        );
    }

    /// Событие возвращает только свою цель и освобождает ресурс ровно один раз.
    #[test]
    fn finish_matches_exact_click_once() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        let click = sample_click("message-a", 5);
        let other_click = sample_click("message-b", 6);
        for (id, target) in [(1, click.clone()), (2, other_click.clone())] {
            pending
                .deliver(id, target, Subscription(dropped.clone()), |_| {
                    Ok::<_, ()>(())
                })
                .unwrap();
        }

        assert_eq!(pending.finish(2), Some(other_click));
        assert_eq!(pending.finish(2), None);
        assert_eq!(dropped.get(), 1);
        assert_eq!(pending.finish(1), Some(click));
        assert_eq!(dropped.get(), 2);
    }

    /// Ошибка показа возвращается вызывающему коду и немедленно снимает подписку.
    #[test]
    fn synchronous_show_failure_releases_subscription() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        let result = pending.deliver(
            1,
            sample_click("message", 5),
            Subscription(dropped.clone()),
            |_| Err("показ отклонён"),
        );

        assert_eq!(result, Err("показ отклонён"));
        assert_eq!(pending.finish(1), None);
        assert_eq!(dropped.get(), 1);
    }

    /// Уведомления без ответа освобождаются по сроку и при заполнении списка.
    #[test]
    fn orphaned_subscriptions_are_bounded_and_expire() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        for id in 0..=MAX_PENDING as u64 {
            pending
                .deliver(
                    id,
                    sample_click("message", 5),
                    Subscription(dropped.clone()),
                    |_| Ok::<_, ()>(()),
                )
                .unwrap();
        }
        assert_eq!(dropped.get(), 1);
        assert_eq!(pending.finish(0), None);
        assert!(pending.expire(Instant::now()).is_some());
        assert_eq!(pending.expire(Instant::now() + CALLBACK_LIFETIME), None);
        assert_eq!(dropped.get(), MAX_PENDING + 1);
    }
}
