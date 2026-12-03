//! Хранит вкладки ответов открытого разговора и показывает их над полем ввода.

mod draft;

use std::{
    borrow::Cow,
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};

use gpui::{Context, Div, FocusHandle, Pixels, ScrollHandle, Window, div, prelude::*, px};
use uuid::Uuid;
use workspace_core::{
    messenger::{
        emoji_shortcodes,
        encryption::ProtectedMessage,
        quote::{self, ProtectedReplyText},
    },
    storage::{HistoryMessage, HistoryTime},
};

use super::Composer;
use crate::gpui_client::{
    conversation::GuardedText,
    preferences::{Language, Preferences},
    ui::{
        Button, ButtonAppearance, Palette, QuoteSurface, TextRole, quote_preview,
        reply_quote_frame, text_role,
    },
};

mod drag;

use drag::ActiveDrag;

/// Действие над источником ответа.
#[derive(Clone, Copy)]
pub(in crate::gpui_client) enum ReplyAction {
    Replace, // Начать ответ или сменить источник в активной вкладке.
    Add,     // Создать отдельную вкладку, даже если источник уже процитирован.
}

/// Снимок подтверждённого сообщения, выбранного в текущем разговоре.
pub(in crate::gpui_client) struct ReplyQuote {
    pub id: Uuid,                 // Публичный UUID исходной строки.
    pub author: ReplyText,        // Имя из истории или ключ запасной подписи.
    pub preview: ReplyText,       // Фрагмент сообщения или ключ его состояния.
    pub fragment: Option<String>, // Выделенный фрагмент для параметра ссылки.
}

/// Текст цитаты из источника или подпись приложения для текущего языка.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::gpui_client) enum ReplyText {
    Source(String),      // Текст или имя из истории.
    Label(&'static str), // Ключ подписи интерфейса.
    Mixed(Vec<Self>),    // Текст с отдельными подписями защищённых фрагментов и пересылок.
    Time(HistoryTime),   // Момент из сообщения, показываемый в поясе читателя.
}

impl ReplyText {
    /// Использует язык текущего окна только для текста приложения.
    pub(in crate::gpui_client) fn display(&self, language: Language) -> Cow<'_, str> {
        match self {
            Self::Source(text) => Cow::Borrowed(text),
            Self::Label(key) => Cow::Borrowed(language.tr(key)),
            Self::Time(time) => Cow::Owned(crate::platform::message_time::format_local_time(
                time,
                language.code(),
            )),
            Self::Mixed(parts) => {
                let mut text = String::new();
                for part in parts {
                    text.push_str(&part.display(language));
                }
                Cow::Owned(text)
            }
        }
    }
}

/// Одна вкладка с отдельным ответом.
struct Tab {
    id: Uuid,          // Локальный ID для кнопок, сохраняется при смене и перестановке.
    quote: ReplyQuote, // Источник текущего ответа.
    creation: u64,     // Порядок создания, который не меняется при перестановке.
    restored: bool,    // Превью нужно заново сверять с показанным окном.
    protected: Option<ProtectedReply>, // Точная версия источника при защищённом ответе.
    answer: String,    // Ввод, сохранённый при последнем уходе с вкладки.
    focus: FocusHandle, // Постоянный фокус кнопки выбора.
    remove_focus: FocusHandle, // Отдельный фокус кнопки удаления.
}

/// Снимок и отзывный доступ к целому исходному сообщению для ответа.
struct ProtectedReply {
    original: HistoryMessage, // Версия конверта, которую Core сверит перед отправкой.
    access: Arc<ProtectedMessage>, // После отзыва ответ не отправляется из прежней вкладки.
    mounted: Weak<()>,        // Источник остаётся принятой записью текущего окна истории.
    preview: Option<Arc<ProtectedReplyText>>, // Допуск исходника после проверки рабочего потока.
}

/// Ответы и отложенный обычный черновик одного открытого разговора.
#[derive(Default)]
pub(super) struct Replies {
    tabs: Vec<Tab>,           // Порядок сборки итогового сообщения.
    active: usize,            // Индекс поля, которое сейчас редактируется. Ноль при пустом списке.
    plain: String,            // Черновик до добавления первой независимой вкладки.
    pub revision: u64,        // Меняется при каждом изменении состава, порядка или выбора.
    scroll: ScrollHandle,     // Прокрутка пары «вкладка и удаление» как одного элемента.
    drag: Option<ActiveDrag>, // Источник текущего перетаскивания, если оно началось здесь.
    last_reveal: Rc<Cell<Option<(usize, u64, Pixels)>>>, // Последняя позиция, версия и ширина ряда.
}

impl Replies {
    /// Проверяет, есть ли ответ, включая ещё не сохранённый текст активной вкладки.
    pub(super) fn has_answer(&self, current: &str) -> bool {
        !current.trim().is_empty()
            || self
                .tabs
                .iter()
                .enumerate()
                .any(|(i, tab)| i != self.active && !tab.answer.trim().is_empty())
    }

    /// Возвращает обычный ввод или снимок отдельных цитат вместе с ответами.
    pub(super) fn markdown<'a>(&self, current: &'a str) -> Cow<'a, str> {
        self.assemble_markdown(current, |text| Cow::Borrowed(text))
    }

    /// Применяет подготовку к каждому ответу, сохраняя исходные цитаты.
    fn assemble_markdown<'a>(
        &self,
        current: &'a str,
        prepare_answer: impl for<'text> Fn(&'text str) -> Cow<'text, str>,
    ) -> Cow<'a, str> {
        if self.tabs.is_empty() {
            return prepare_answer(current);
        }
        let mut markdown = String::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            if index > 0 {
                markdown.push_str("\n\n");
            }
            // Ссылка хранит совместимую подпись, а панель ответа рисуется на языке окна.
            markdown.push_str(&quote::reference(
                tab.quote.id,
                &tab.quote.author.display(Language::Ru),
                tab.quote.fragment.as_deref(),
            ));
            let answer = if index == self.active {
                current
            } else {
                &tab.answer
            };
            if !answer.trim().is_empty() {
                markdown.push_str("\n\n");
                markdown.push_str(prepare_answer(answer).trim());
            }
        }
        Cow::Owned(markdown)
    }

    /// Снимает отдельный список проверяемых источников сразу при нажатии «Отправить».
    pub(super) fn sources(&self) -> Vec<quote::Source> {
        self.tabs
            .iter()
            .map(|tab| quote::Source {
                message_id: tab.quote.id,
                fragment: tab.quote.fragment.clone(),
            })
            .collect()
    }

    /// Возвращает исходные конверты для авторитетной проверки перед защищённой записью.
    pub(super) fn protected_sources(&self) -> Vec<HistoryMessage> {
        self.tabs
            .iter()
            .filter_map(|tab| Some(tab.protected.as_ref()?.original.clone()))
            .collect()
    }

    /// Проверяет доступ к каждой выбранной цитате до создания попытки отправки.
    pub(super) fn protected_current(&self) -> bool {
        self.tabs.iter().all(|tab| {
            tab.protected
                .as_ref()
                .is_some_and(|source| source.access.with_body(|_| ()).is_some())
        })
    }

    /// Запоминает текущий текст, прежде чем действие сможет сменить отображаемую вкладку.
    fn save_active(&mut self, current: &str) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.answer = current.to_owned();
        }
    }

    /// Убирает ссылки временных файлов из вводов, которые сейчас не показаны в поле.
    pub(super) fn rewrite_attachment_text(
        &mut self,
        mut rewrite: impl FnMut(&str) -> Option<String>,
    ) {
        let mut changed = false;
        for text in
            std::iter::once(&mut self.plain).chain(self.tabs.iter_mut().map(|tab| &mut tab.answer))
        {
            if let Some(updated) = rewrite(text) {
                *text = updated;
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Увеличивает версию снимка и возвращает текст, который следует показать.
    fn change(&mut self) -> String {
        self.revision = self.revision.wrapping_add(1);
        self.tabs
            .get(self.active)
            .map_or_else(|| self.plain.clone(), |tab| tab.answer.clone())
    }

    /// Начинает ответ, заменяет текущую цитату или добавляет ещё одну вкладку.
    fn quote(
        &mut self,
        action: ReplyAction,
        quote: ReplyQuote,
        protected: Option<ProtectedReply>,
        current: &str,
        cx: &Context<Composer>,
    ) -> String {
        self.save_active(current);
        match action {
            ReplyAction::Replace if !self.tabs.is_empty() => {
                let tab = &mut self.tabs[self.active];
                tab.quote = quote;
                tab.protected = protected;
                tab.restored = false;
            }
            action => {
                let answer = match action {
                    ReplyAction::Replace => current.to_owned(),
                    ReplyAction::Add => {
                        if self.tabs.is_empty() {
                            self.plain = current.to_owned();
                        }
                        String::new()
                    }
                };
                self.tabs.push(Tab {
                    id: Uuid::new_v4(),
                    quote,
                    answer,
                    creation: self.revision,
                    restored: false,
                    protected,
                    focus: cx.focus_handle(),
                    remove_focus: cx.focus_handle(),
                });
                self.active = self.tabs.len() - 1;
            }
        }
        self.change()
    }

    /// Добавляет вкладки в порядке выбора и переносит свободный черновик в первую новую вкладку.
    fn quote_many(
        &mut self,
        quotes: Vec<ReplyQuote>,
        current: &str,
        cx: &Context<Composer>,
    ) -> Option<String> {
        let mut quotes = quotes.into_iter();
        let first = quotes.next()?;
        let first_action = if self.tabs.is_empty() {
            ReplyAction::Replace
        } else {
            ReplyAction::Add
        };
        let mut text = self.quote(first_action, first, None, current, cx);
        for quote in quotes {
            text = self.quote(ReplyAction::Add, quote, None, &text, cx);
        }
        Some(text)
    }

    /// Выбирает вкладку и сохраняет текст прежнего ответа.
    fn select(&mut self, id: Uuid, current: &str) -> Option<String> {
        let index = self.index(id)?;
        if self.active == index {
            return None;
        }
        self.save_active(current);
        self.active = index;
        Some(self.change())
    }

    /// Убирает вкладку и выбирает соседнюю, а при выходе возвращает обычный черновик.
    fn remove(&mut self, id: Uuid, current: &str) -> Option<String> {
        let index = self.index(id)?;
        self.save_active(current);
        let removed = self.tabs.remove(index);
        if self.tabs.is_empty() {
            if self.plain.is_empty() {
                self.plain = removed.answer;
            }
            let text = self.change();
            self.plain.clear();
            return Some(text);
        }
        self.active = if self.active > index {
            self.active - 1
        } else {
            self.active.min(self.tabs.len() - 1)
        };
        Some(self.change())
    }

    /// Закрывает всю сессию ответов и восстанавливает обычный черновик.
    fn cancel(&mut self, current: &str) -> Option<String> {
        self.save_active(current);
        let first = self.tabs.iter().min_by_key(|tab| tab.creation)?;
        let draft = if self.plain.is_empty() {
            first.answer.clone()
        } else {
            std::mem::take(&mut self.plain)
        };
        self.clear();
        Some(draft)
    }

    /// Переставляет вкладку по позиции вставки, сохраняя активный ответ и его текст.
    fn reorder(&mut self, id: Uuid, insertion: usize) -> bool {
        let Some(source) = self.index(id) else {
            return false;
        };
        let insertion = insertion.min(self.tabs.len());
        let destination = insertion - usize::from(insertion > source);
        if destination == source {
            return false;
        }
        let active = self.tabs[self.active].id;
        let moved = self.tabs.remove(source);
        self.tabs.insert(destination, moved);
        self.active = self
            .index(active)
            .expect("активная вкладка осталась в списке");
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Отдаёт приоритет паре с клавиатурным фокусом, иначе выбирает активный ответ.
    fn reveal_index(&self, window: &Window) -> usize {
        self.tabs
            .iter()
            .position(|tab| tab.focus.is_focused(window) || tab.remove_focus.is_focused(window))
            .unwrap_or(self.active)
    }

    /// Возвращает позицию той же вкладки после предыдущих операций.
    fn index(&self, id: Uuid) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// Отделяет вкладки отправляемого сообщения от следующего ввода.
    pub(super) fn take_for_send(&mut self) -> Self {
        let previous = std::mem::take(self);
        self.revision = previous.revision.wrapping_add(1);
        previous
    }

    /// Возвращает исходные вкладки перед новыми. True означает, что исходный текст виден в поле.
    pub(super) fn restore_after_failed_send(&mut self, mut sent: Self, text: &str) -> bool {
        let revision = self.revision.wrapping_add(1);
        if self.tabs.is_empty() {
            *self = sent;
            self.revision = revision;
            return true;
        }

        if sent.tabs.is_empty() {
            return true;
        }
        sent.save_active(text);
        self.active += sent.tabs.len();
        sent.tabs.append(&mut self.tabs);
        self.tabs = sent.tabs;
        if !sent.plain.is_empty() {
            if !self.plain.is_empty() {
                sent.plain.push_str("\n\n");
            }
            sent.plain.push_str(&self.plain);
            self.plain = sent.plain;
        }
        self.revision = revision;
        false
    }

    /// Убирает все вкладки, например при отзыве доступа.
    pub(super) fn clear(&mut self) {
        self.tabs.clear();
        self.last_reveal.set(None);
        self.active = 0;
        self.plain.clear();
        self.revision = self.revision.wrapping_add(1);
    }
}

impl Composer {
    /// Раскрывает шорткоды новых ответов, оставляя прежнее содержимое при правке сообщения.
    pub(super) fn submission_markdown<'a>(&self, current: &'a str) -> Cow<'a, str> {
        if self.edit.is_some() {
            self.replies.markdown(current)
        } else {
            self.replies
                .assemble_markdown(current, emoji_shortcodes::expand_markdown)
        }
    }
}

/// Кнопка управления вкладками ответа.
#[derive(Clone, Copy)]
enum TabAction {
    Select(Uuid), // Показать конкретную вкладку.
    Remove(Uuid), // Удалить конкретную вкладку.
    Clear,        // Закрыть все вкладки и вернуться к обычному вводу.
}

impl Composer {
    /// Проверяет, нужен ли открытому предпросмотру кадр из обновившегося источника.
    pub(in crate::gpui_client) fn shows_reply_thumbnail(&self, id: Uuid) -> bool {
        self.replies
            .tabs
            .get(self.replies.active)
            .is_some_and(|tab| {
                tab.quote.id == id && tab.quote.fragment.is_none() && tab.protected.is_none()
            })
    }

    /// Ставит цитату в текущий доступный редактор и возвращает фокус ответа.
    pub(in crate::gpui_client) fn reply(
        &mut self,
        action: ReplyAction,
        quote: ReplyQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.editor.read(cx);
        if !self.reply_available() || editor.composing() {
            return;
        }
        let text = self.replies.quote(action, quote, None, editor.text(), cx);
        self.show_reply_text(text, true, window, cx);
    }

    /// Открывает все подготовленные цитаты за одно обновление редактора и черновика.
    pub(in crate::gpui_client) fn reply_to_messages(
        &mut self,
        quotes: Vec<ReplyQuote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.reply_action_enabled(cx) {
            return false;
        }
        let editor = self.editor.read(cx);
        let Some(text) = self.replies.quote_many(quotes, editor.text(), cx) else {
            return false;
        };
        self.show_reply_text(text, true, window, cx);
        true
    }

    /// Ставит ссылку на целый исходник в композере подтверждённой защищённой темы.
    pub(in crate::gpui_client) fn reply_protected(
        &mut self,
        original: HistoryMessage,
        access: Arc<ProtectedMessage>,
        mounted: Weak<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let editor = self.editor.read(cx);
        if !self.can_edit_protected()
            || self.edit.is_some()
            || editor.composing()
            || access.with_body(|text| !text.trim().is_empty()) != Some(true)
        {
            return false;
        }
        let quote = ReplyQuote {
            id: original.id,
            author: ReplyText::Label("desktop.messenger.participant"),
            preview: ReplyText::Label("desktop.messenger.history.encryptedMessage"),
            fragment: None,
        };
        let text = self.replies.quote(
            ReplyAction::Replace,
            quote,
            Some(ProtectedReply {
                original,
                access,
                mounted,
                preview: None,
            }),
            editor.text(),
            cx,
        );
        self.show_reply_text(text, true, window, cx);
        true
    }

    /// Принимает допуск только для текущей вкладки с той же версией открытого исходника.
    pub(in crate::gpui_client) fn accept_protected_reply_text(
        &mut self,
        original: &HistoryMessage,
        access: &Arc<ProtectedMessage>,
        preview: ProtectedReplyText,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self
            .replies
            .tabs
            .iter_mut()
            .filter_map(|tab| tab.protected.as_mut())
            .find(|source| {
                source.mounted.strong_count() > 0
                    && Arc::ptr_eq(&source.access, access)
                    && source.original.same_content(original)
            })
        else {
            return;
        };
        if preview.with_current(|| ()).is_some() {
            source.preview = Some(Arc::new(preview));
            cx.notify();
        }
    }

    /// Снимает ссылки на изменившийся или отозванный оригинал, сохраняя написанный ответ.
    pub(in crate::gpui_client) fn revoke_protected_replies(
        &mut self,
        changed: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        let invalid = |tab: &Tab| {
            tab.protected.as_ref().is_some_and(|source| {
                changed == Some(source.original.id) || source.access.with_body(|_| ()).is_none()
            })
        };
        if self.replies.tabs.iter().any(invalid) {
            let current = self.editor.read(cx).text().to_owned();
            if let Some(text) = self.replies.cancel(&current) {
                self.editor
                    .update(cx, |editor, cx| editor.show_reply(&text, cx));
                cx.notify();
            }
        }
    }

    /// Проверяет, открыт ли уже ответ, к которому можно добавить вкладку.
    pub(in crate::gpui_client) fn has_reply_tabs(&self) -> bool {
        !self.replies.tabs.is_empty()
    }

    /// Проверяет доступность цитирования для подтверждённой обычной темы.
    pub(in crate::gpui_client) fn reply_available(&self) -> bool {
        self.edit.is_none()
            && matches!(
                self.destination,
                super::Destination::Ready {
                    encrypted: false,
                    ..
                }
            )
    }

    /// Проверяет, можно ли изменить вкладки, сохранив системную композицию нетронутой.
    pub(in crate::gpui_client) fn reply_action_enabled(&self, app: &gpui::App) -> bool {
        self.reply_available() && !self.editor.read(app).composing()
    }

    /// Применяет действие к живой вкладке и показывает её редактор.
    fn reply_tab(
        &mut self,
        action: TabAction,
        mouse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.editor.read(cx);
        if editor.composing() {
            return;
        }
        let current = editor.text();
        let text = match action {
            TabAction::Select(id) => self.replies.select(id, current),
            TabAction::Remove(id) => self.replies.remove(id, current),
            TabAction::Clear => self.replies.cancel(current),
        };
        if let Some(text) = text {
            self.show_reply_text(
                text,
                mouse || matches!(action, TabAction::Remove(_) | TabAction::Clear),
                window,
                cx,
            );
        }
    }

    /// Возвращает текст нужной вкладки без вмешательства в системную композицию.
    fn show_reply_text(
        &mut self,
        text: String,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor
            .update(cx, |editor, cx| editor.show_reply(&text, cx));
        self.persist_draft(cx);
        if focus {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    /// Рисует переключатели и активный предпросмотр над полем.
    pub(super) fn render_replies(
        &self,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let current = self.replies.tabs.get(self.replies.active)?;
        let language = self.language(cx);
        let full = Preferences::read_for(cx, &self.address.route.owner).show_full_quote_text;
        let thumbnail = if current.quote.fragment.is_none() {
            self.reply_thumbnail.as_ref().and_then(|render| {
                render(
                    current.quote.id,
                    current.protected.as_ref().map(|source| &source.access),
                    palette,
                    cx,
                )
            })
        } else {
            None
        };
        let multiple = self.replies.tabs.len() > 1;
        let reveal_index = self.replies.reveal_index(window);
        let revision = self.replies.revision;
        let dragged = self.active_reply_drag(cx);
        let scroll = self.replies.scroll.clone();
        let last_reveal = self.replies.last_reveal.clone();
        let target = cx.entity().downgrade();
        let bar = div()
            .on_children_prepainted(move |_, window, app| {
                let next = Some((reveal_index, revision, scroll.bounds().size.width));
                if dragged.is_none() && last_reveal.replace(next) != next {
                    // При сужении фактическая ширина появляется только после размещения ряда.
                    let target = target.clone();
                    window.defer(app, move |window, app| {
                        let _ = target.update(app, |composer, _| {
                            if composer.replies.tabs.len() > 1
                                && composer.replies.last_reveal.get() == next
                            {
                                let index = composer.replies.reveal_index(window);
                                composer.replies.scroll.scroll_to_item(index);
                                window.refresh();
                            }
                        });
                    });
                }
            })
            .id("composer-reply-tabs")
            .debug_selector(|| "composer-reply-tabs".into())
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(&self.replies.scroll)
            .children(self.replies.tabs.iter().enumerate().map(|(index, tab)| {
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .when(dragged == Some(tab.id), |tab| tab.opacity(0.6))
                    .rounded_md()
                    .border_1()
                    .border_color(palette.border)
                    .bg(if index == self.replies.active {
                        palette.card_selected
                    } else {
                        palette.surface
                    })
                    .child(
                        self.reply_button(
                            (gpui::ElementId::Uuid(tab.id), "reply-tab"),
                            tab.quote.author.display(language).into_owned(),
                            TabAction::Select(tab.id),
                            Some(&tab.focus),
                            palette,
                            cx,
                        )
                        .max_w(px(180.))
                        .map(|button| self.reply_reorder_key(button, tab.id, palette, cx))
                        .map(|button| self.reply_drag_handle(button, tab, palette, cx))
                        .debug_selector(move || format!("composer-reply-tab-{index}")),
                    )
                    .child(
                        self.reply_button(
                            (gpui::ElementId::Uuid(tab.id), "reply-remove"),
                            "×",
                            TabAction::Remove(tab.id),
                            Some(&tab.remove_focus),
                            palette,
                            cx,
                        )
                        .debug_selector(move || format!("composer-reply-remove-{index}")),
                    )
            }));
        let strip = div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(self.reply_drag_target(bar.w_full(), cx))
            .children(
                dragged
                    .and_then(|_| self.replies.drop_slot(window.mouse_position()))
                    .map(|slot| slot.indicator(palette)),
            );
        let heading = language.tr_with(
            "desktop.messenger.composer.replyToAuthor",
            &[("author", &current.quote.author.display(language))],
        );
        let protected_text = current.protected.as_ref().and_then(|source| {
            let preview = source.preview.as_ref()?;
            (source.mounted.strong_count() > 0 && preview.with_current(|| ()).is_some()).then(
                || {
                    GuardedText::reply(
                        preview.clone(),
                        source.mounted.clone(),
                        language.tr("desktop.messenger.history.encryptedMessage"),
                        full,
                    )
                },
            )
        });
        let preview = if let Some(protected_text) = protected_text {
            reply_quote_frame(
                palette,
                QuoteSurface::Composer,
                heading,
                text_role(palette, TextRole::Body)
                    .min_w_0()
                    .child(protected_text)
                    .debug_selector(|| "composer-protected-quote-text".into()),
                thumbnail,
            )
        } else {
            quote_preview(
                palette,
                heading,
                current.quote.preview.display(language).trim().to_owned(),
                full,
                thumbnail,
            )
        }
        .flex_1()
        .id("composer-reply-preview-scroll")
        // Длинная цитата прокручивается внутри карточки и оставляет место для ввода.
        .when(full, |preview| preview.max_h(px(200.)).overflow_y_scroll())
        .debug_selector(|| "composer-reply-preview".into());
        let close = self
            .reply_button(
                "composer-reply-clear",
                "×",
                TabAction::Clear,
                None,
                palette,
                cx,
            )
            .debug_selector(|| "composer-reply-clear".into());
        let panel = div().flex().flex_col().min_w_0().gap_1();
        Some(if multiple {
            panel
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_start()
                        .child(strip)
                        .child(close),
                )
                .child(preview)
        } else {
            panel.child(
                div()
                    .flex()
                    .min_w_0()
                    .items_start()
                    .child(preview)
                    .child(close),
            )
        })
    }

    /// Переставляет активную вкладку с клавиатуры без новых кнопок в ряду.
    fn reply_reorder_key(
        &self,
        button: gpui::Stateful<Div>,
        id: Uuid,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let target = cx.entity().downgrade();
        let language = self.language(cx);
        button
            .tooltip(move |_, app| {
                crate::gpui_client::ui::popup::tooltip(
                    palette,
                    language
                        .tr("desktop.messenger.composer.reorderReply")
                        .into(),
                    app,
                )
            })
            .on_key_down(move |event, _, app| {
                let stroke = &event.keystroke;
                if !stroke.modifiers.shift
                    || stroke.modifiers.control
                    || stroke.modifiers.platform
                    || stroke.modifiers.alt
                {
                    return;
                }
                let right = match stroke.key.as_str() {
                    "right" => true,
                    "left" => false,
                    _ => return,
                };
                let _ = target.update(app, |composer, cx| {
                    if composer
                        .replies
                        .tabs
                        .get(composer.replies.active)
                        .is_some_and(|tab| tab.id == id)
                    {
                        let insertion = if right {
                            composer.replies.active + 2
                        } else {
                            composer.replies.active.saturating_sub(1)
                        };
                        composer.move_reply(id, insertion, cx);
                    }
                });
                app.stop_propagation();
            })
    }

    /// Записывает новый порядок без перезаписи текста и каретки активного ответа.
    fn move_reply(&mut self, id: Uuid, insertion: usize, cx: &mut Context<Self>) -> bool {
        if self.editor.read(cx).composing() || !self.replies.reorder(id, insertion) {
            return false;
        }
        self.validate_attachment_target(cx);
        self.persist_draft(cx);
        cx.notify();
        true
    }

    /// Включает штатное управление кнопками мышью и клавиатурой.
    fn reply_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<gpui::SharedString>,
        action: TabAction,
        focus: Option<&FocusHandle>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let mut button = Button::new(id, label);
        button.appearance = ButtonAppearance::Ghost;
        button.disabled = self.editor.read(cx).composing();
        let target = cx.entity().downgrade();
        button.render_event(palette, focus, move |event, window, app| {
            let mouse = event.mouse_position().is_some();
            let _ = target.update(app, |composer, cx| {
                composer.reply_tab(action, mouse, window, cx)
            });
        })
    }
}
