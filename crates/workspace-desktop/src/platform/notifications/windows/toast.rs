//! Формирует XML баннера и хранит показанные уведомления вместе с их целями.
//! Эти операции можно проверить без запуска WinRT.

use std::collections::HashMap;

use super::NotificationClick;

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

/// Держит последнюю версию баннера и её системный тег до закрытия группы.
pub(super) struct PendingToast<T> {
    pub(super) tag: String,           // Один тег Windows на все версии группы.
    pub(super) resource: Option<T>,   // Живой баннер и подписки, нужные для клика и Hide.
    revision: u64,                    // Номер версии, которую породило событие из Windows.
    click: Option<NotificationClick>, // Цель до клика или отзыва.
}

/// Сопоставляет группы с системными баннерами текущего процесса.
pub(super) struct PendingToasts<T> {
    entries: HashMap<String, PendingToast<T>>, // Баннер по идентификатору группы.
}

impl<T> PendingToasts<T> {
    /// Создаёт пустой список системных баннеров.
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Повторно использует тег группы или выделяет новый для первого баннера.
    pub(super) fn tag(&self, group: &str) -> String {
        self.entries.get(group).map_or_else(
            || uuid::Uuid::new_v4().simple().to_string(),
            |entry| entry.tag.clone(),
        )
    }

    /// Сохраняет показанный баннер и освобождает подписки прежней версии.
    pub(super) fn replace(
        &mut self,
        group: String,
        tag: String,
        revision: u64,
        click: NotificationClick,
        resource: T,
    ) {
        self.entries.insert(
            group,
            PendingToast {
                tag,
                resource: Some(resource),
                revision,
                click: Some(click),
            },
        );
    }

    /// Возвращает точную цель один раз и игнорирует запоздавшие события прежних версий.
    pub(super) fn take_click(&mut self, group: &str, revision: u64) -> Option<NotificationClick> {
        let entry = self.entries.get_mut(group)?;
        (entry.revision == revision)
            .then(|| entry.click.take())
            .flatten()
    }

    /// Освобождает объект и обработчики завершённого баннера, оставляя его тег.
    pub(super) fn finish(&mut self, group: &str, revision: u64) {
        if let Some(entry) = self.entries.get_mut(group)
            && entry.revision == revision
        {
            entry.click = None;
            entry.resource = None;
        }
    }

    /// Отзывает цель, сохраняя системный объект для Hide и тег для очистки.
    pub(super) fn revoke(&mut self, group: &str) -> Option<&PendingToast<T>> {
        let entry = self.entries.get_mut(group)?;
        entry.click = None;
        Some(entry)
    }

    /// Освобождает системные ресурсы группы после удаления записи Windows.
    pub(super) fn remove(&mut self, group: &str) {
        self.entries.remove(group);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
        storage::HistoryScope,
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
                scope: HistoryScope {
                    stream_id: uuid::Uuid::nil(),
                    topic_id: None,
                },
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

    /// Замена сохраняет системный тег, выдаёт только свежую цель и освобождает старую подписку.
    #[test]
    fn replacement_ignores_old_callbacks_and_matches_latest_click_once() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        let tag = pending.tag("group");
        let latest = sample_click("message-b", 6);
        for (revision, click) in [(1, sample_click("message-a", 6)), (2, latest.clone())] {
            pending.replace(
                "group".into(),
                tag.clone(),
                revision,
                click,
                Subscription(dropped.clone()),
            );
            assert_eq!(pending.tag("group"), tag);
        }
        assert_eq!(dropped.get(), 1);
        assert!(pending.take_click("group", 1).is_none());
        assert_eq!(pending.take_click("group", 2), Some(latest));
        assert!(pending.take_click("group", 2).is_none());
        pending.remove("group");
        assert_eq!(dropped.get(), 2);
    }

    /// Завершение старой версии не освобождает новый баннер, а актуальный оставляет тег.
    #[test]
    fn notification_finish_releases_native_resource_but_keeps_tag() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        let tag = pending.tag("group");
        pending.replace(
            "group".into(),
            tag.clone(),
            2,
            sample_click("message", 6),
            Subscription(dropped.clone()),
        );
        pending.finish("group", 1);
        assert_eq!(dropped.get(), 0);
        pending.finish("group", 2);
        assert_eq!(dropped.get(), 1);
        assert_eq!(pending.tag("group"), tag);
        assert!(pending.take_click("group", 2).is_none());
    }

    /// Отзыв убирает цель, оставляя объект и тег для удаления из Windows.
    #[test]
    fn revoke_keeps_resource_until_native_removal() {
        let dropped = Rc::new(Cell::new(0));
        let mut pending = PendingToasts::new();
        let tag = pending.tag("group");
        pending.replace(
            "group".into(),
            tag.clone(),
            1,
            sample_click("message", 6),
            Subscription(dropped.clone()),
        );
        let entry = pending.revoke("group").unwrap();
        assert_eq!(entry.tag, tag);
        assert!(Rc::ptr_eq(&entry.resource.as_ref().unwrap().0, &dropped));
        assert!(pending.take_click("group", 1).is_none());
        assert_eq!(dropped.get(), 0);
        pending.remove("group");
        assert_eq!(dropped.get(), 1);
    }
}
