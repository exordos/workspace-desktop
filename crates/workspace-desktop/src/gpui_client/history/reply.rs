//! Выбирает сообщение или фрагмент из истории и передаёт намерение в редактор разговора.

use std::{
    cell::RefCell,
    ops::{Range, RangeInclusive},
    rc::Rc,
};

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, HighlightStyle, KeyDownEvent, MouseButton, Pixels,
    Point, SharedString, Stateful, TextLayout, WeakEntity, Window, div, prelude::*,
};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;
use workspace_core::messenger::{
    encryption::fragments::{FragmentDisplayKind, fragment_display_spans},
    forward::forward_spans,
    quote::{self, Block},
    references::{WorkspaceReferenceTarget, external_link_references, media_references},
    sticker_reference::standalone_sticker_id,
};
use workspace_core::storage::media::MediaKind;

use super::{
    Conversation, State,
    attachments::{media_title, media_title_key},
    inline_references::{measure_styled_text, references},
    message_menu::MenuHit,
};
use crate::gpui_client::{
    composer::{ReplyAction, ReplyQuote, ReplyText},
    preferences::Language,
    ui::{
        MessageMetadataSize, Palette, QuoteSurface, TextRole, label, quote_body_text,
        reply_quote_frame, text_role,
    },
};

/// Выделение одного проверенного снимка тела.
struct Fragment {
    id: Uuid,              // Сообщение, в котором началось выделение.
    body: SharedString,    // Версия текста, из которой рассчитаны байты.
    allowed: Range<usize>, // Непрерывный обычный участок без скрытых элементов.
    anchor: usize,         // Исходная позиция курсора.
    caret: usize,          // Последняя позиция во время растягивания диапазона.
}

impl Fragment {
    /// Возвращает диапазон независимо от направления мыши.
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
}

/// Цель быстрого ответа и выделение одной строки виртуального списка.
#[derive(Default)]
pub(super) struct Selection {
    fragment: Option<Fragment>, // Выделение мышью. Допустим только текущий текст источника.
    hovered: Option<Uuid>,      // Сообщение под указателем.
    focused: Option<Uuid>,      // Последняя строка, на которой установлен фокус истории.
}

impl Selection {
    /// Возвращает последнюю строку с клавиатурным фокусом истории.
    pub(super) fn focused(&self, focus: &FocusHandle, window: &Window) -> Option<Uuid> {
        self.focused.filter(|_| focus.is_focused(window))
    }

    /// Сбрасывает указатели на исчезнувшие строки и выделение старой версии тела.
    pub(super) fn retain_current<'a>(&mut self, body: impl Fn(Uuid) -> Option<&'a str>) {
        if let Some(fragment) = &self.fragment
            && body(fragment.id) != Some(fragment.body.as_ref())
        {
            if self.focused == Some(fragment.id) {
                self.focused = None;
            }
            self.fragment = None;
        }
        self.hovered = self.hovered.filter(|&id| body(id).is_some());
        self.focused = self.focused.filter(|&id| body(id).is_some());
    }

    /// Выбирает выделенный фрагмент, затем строку с фокусом или под указателем.
    fn target(&self, history_focused: bool) -> Option<Uuid> {
        self.fragment
            .as_ref()
            .filter(|fragment| !fragment.range().is_empty())
            .map(|fragment| fragment.id)
            .or_else(|| history_focused.then_some(self.focused).flatten())
            .or(self.hovered)
    }

    /// Берёт только текст, выделенный в совпадающей версии строки.
    pub(super) fn fragment(&self, id: Uuid, text: &str) -> Option<String> {
        let selected = self.fragment.as_ref()?;
        if selected.id != id || selected.body.as_ref() != text {
            return None;
        }
        let range = selected.range();
        let clipped = range.start.max(selected.allowed.start)..range.end.min(selected.allowed.end);
        let fragment = text.get(clipped)?;
        (!fragment.trim().is_empty()).then(|| fragment.to_owned())
    }
}

/// Общая привязка живых строк к открытому экрану и одному выделению.
#[derive(Clone)]
pub(super) struct ReplyControls {
    pub conversation: WeakEntity<Conversation>, // Действия закрытого разговора пропадут.
    pub focus: FocusHandle,                     // Точка фокуса истории для быстрого ответа.
    pub selection: Rc<RefCell<Selection>>,      // Общий диапазон из одной строки списка.
    pub message_selection_clicks: bool, // Обычное нажатие по тексту может отметить всю строку.
}

impl ReplyControls {
    /// Пересчитывает общую область выделения в байты одного видимого блока тела.
    pub(super) fn source_range(
        &self,
        id: Uuid,
        body: &SharedString,
        span: Range<usize>,
    ) -> Option<Range<usize>> {
        let selection = self.selection.borrow();
        let selected = selection
            .fragment
            .as_ref()
            .filter(|selected| selected.id == id && selected.body == *body)?;
        let range = selected.range();
        let clipped = range.start.max(span.start).max(selected.allowed.start)
            ..range.end.min(span.end).min(selected.allowed.end);
        (!clipped.is_empty()).then(|| clipped.start - span.start..clipped.end - span.start)
    }

    /// Отличает щелчок по ссылке от жеста, выделившего текст той же строки.
    pub(super) fn has_selection(&self, id: Uuid, body: &SharedString) -> bool {
        self.source_range(id, body, 0..body.len()).is_some()
    }

    /// Запоминает исходный байт при нажатии и переводит фокус в историю.
    pub(super) fn start_selection(
        &self,
        id: Uuid,
        body: SharedString,
        index: usize,
        window: &mut Window,
    ) {
        self.start_selection_in(id, body.clone(), 0..body.len(), index, window);
    }

    /// Начинает выделение только внутри непрерывного разрешённого участка тела.
    pub(super) fn start_selection_in(
        &self,
        id: Uuid,
        body: SharedString,
        allowed: Range<usize>,
        index: usize,
        window: &mut Window,
    ) {
        if allowed.start > allowed.end || allowed.end > body.len() {
            return;
        }
        let index = index.clamp(allowed.start, allowed.end);
        let mut selection = self.selection.borrow_mut();
        selection.focused = Some(id);
        selection.fragment = Some(Fragment {
            id,
            body,
            allowed,
            anchor: index,
            caret: index,
        });
        window.focus(&self.focus);
        window.refresh();
    }

    /// Продлевает жест только в блоке, где он начался.
    pub(super) fn extend_selection(
        &self,
        id: Uuid,
        span: RangeInclusive<usize>,
        index: usize,
        window: &mut Window,
    ) {
        if let Some(selection) = self.selection.borrow_mut().fragment.as_mut()
            && selection.id == id
            && span.contains(&selection.anchor)
            && index != selection.caret
        {
            selection.caret = index.clamp(selection.allowed.start, selection.allowed.end);
            window.refresh();
        }
    }

    /// Продлевает выделение в пределах исходного безопасного участка.
    pub(super) fn extend_selection_in(
        &self,
        id: Uuid,
        allowed: Range<usize>,
        index: usize,
        window: &mut Window,
    ) {
        if let Some(selection) = self.selection.borrow_mut().fragment.as_mut()
            && selection.id == id
            && selection.allowed == allowed
        {
            let index = index.clamp(allowed.start, allowed.end);
            if index == selection.caret {
                return;
            }
            selection.caret = index;
            window.refresh();
        }
    }

    /// Показывает участок подписи с резервом времени и выделением по исходным байтам.
    pub(super) fn selectable_span(
        &self,
        id: Uuid,
        body: &SharedString,
        span: Range<usize>,
        visible: SharedString,
        metadata: Option<MessageMetadataSize>,
        (palette, window): (Palette, &Window),
    ) -> Stateful<Div> {
        let body = body.clone();
        let start = span.start;
        let end = span.end;
        let range = self.source_range(id, &body, span);
        let highlights = range
            .map(|range| {
                vec![(
                    range,
                    HighlightStyle {
                        background_color: Some(palette.accent_soft),
                        ..HighlightStyle::default()
                    },
                )]
            })
            .unwrap_or_default();
        let mut text = text_role(palette, TextRole::Body);
        let (styled, width) = measure_styled_text(
            visible.clone(),
            highlights.iter().cloned(),
            &mut text,
            window,
            metadata,
        );
        let layout = styled.layout().clone();
        let drag_layout = layout.clone();
        let mouse_layout = layout.clone();
        let menu = self.conversation.clone();
        let link_layout = layout.clone();
        let link_body = body.clone();
        let controls = self.clone();
        let drag = self.clone();
        let drag_visible = visible.clone();
        let mouse_visible = visible.clone();
        text.w(width)
            .min_w_0()
            .max_w_full()
            .id(SharedString::from(format!(
                "selectable-history-{id}-{start}"
            )))
            .debug_selector(move || format!("history-reply-body-{id}"))
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let index = start + byte_at(&mouse_layout, &mouse_visible, event.position);
                controls.start_selection(id, body.clone(), index, window);
                if !controls.message_selection_clicks {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                let Some(link) = link_layout
                    .index_for_position(event.position)
                    .ok()
                    .and_then(|byte| {
                        external_link_references(&link_body)
                            .into_iter()
                            .find(|link| link.range.contains(&(start + byte)))
                    })
                else {
                    return;
                };
                let _ = menu.update(cx, |view, cx| {
                    view.open_message_menu(id, event.position, MenuHit::Link(link.href), window, cx)
                });
                cx.stop_propagation();
            })
            .on_mouse_move(move |event, window, _| {
                if event.dragging() {
                    let index = start + byte_at(&drag_layout, &drag_visible, event.position);
                    drag.extend_selection(id, start..=end, index, window);
                }
            })
            .child(if let Some(metadata) = metadata {
                metadata.wrap(styled, visible, highlights)
            } else {
                styled.into_any_element()
            })
    }

    /// Сохраняет выделение и передаёт правый клик в меню сообщения.
    pub(super) fn row(&self, id: Uuid, inner: Div) -> Stateful<Div> {
        let menu = self.conversation.clone();
        let select = self.selection.clone();
        let focus = self.focus.clone();
        let focus_select = self.selection.clone();
        inner
            .relative()
            .id(SharedString::from(format!("history-reply-row-{id}")))
            .on_hover(move |hovered, _, _| {
                let mut selection = select.borrow_mut();
                if *hovered {
                    selection.hovered = Some(id);
                } else if selection.hovered == Some(id) {
                    selection.hovered = None;
                }
            })
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                let mut selection = focus_select.borrow_mut();
                selection.focused = Some(id);
                if selection
                    .fragment
                    .as_ref()
                    .is_some_and(|fragment| fragment.id != id)
                {
                    selection.fragment = None;
                }
                if !window.default_prevented() {
                    window.focus(&focus);
                }
                window.refresh();
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                let _ = menu.update(cx, |view, cx| {
                    view.open_message_menu(id, event.position, MenuHit::Bubble, window, cx)
                });
                cx.stop_propagation();
            })
    }
}

/// Приводит координату к целой границе UTF-8 внутри нужной строки.
pub(super) fn byte_at(layout: &TextLayout, text: &str, position: Point<Pixels>) -> usize {
    let index = layout
        .index_for_position(position)
        .unwrap_or_else(|index| index);
    let index = text.floor_char_boundary(index.min(text.len()));
    let Some(letter) = text[index..].graphemes(true).next() else {
        return index;
    };
    let next = index + letter.len();
    if let (Some(start), Some(end)) = (
        layout.position_for_index(index),
        layout.position_for_index(next),
    ) && start.y == end.y
        && {
            let midpoint = start.x + (end.x - start.x) / 2.;
            if start.x <= end.x {
                position.x >= midpoint
            } else {
                position.x <= midpoint
            }
        }
    {
        return next;
    }
    index
}

impl Conversation {
    /// Выполняет быстрый ответ над выделением, строкой с фокусом или под указателем.
    pub(super) fn reply_hotkey(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::gpui_client::preferences::{Preferences, shortcuts::matching};
        if event.is_held
            || self.message_menu.is_open()
            || matching(
                &event.keystroke,
                Preferences::read_for(cx, &self.address.route.owner),
                crate::gpui_client::dictation::ui_enabled(cx),
            )
            .is_none_or(|shortcut| shortcut.id != "interface.quoteMessage")
        {
            return;
        }
        let selection = self.viewport.selection();
        let target = selection
            .borrow()
            .target(self.history_focus.is_focused(window));
        if let Some(id) = target
            && self.reply_to(id, ReplyAction::Add, window, cx)
        {
            cx.stop_propagation();
        }
    }

    /// Открывает ответ на сообщение или его выделенный фрагмент из быстрой панели.
    pub(super) fn quick_reply(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.reply_to(id, ReplyAction::Replace, window, cx);
    }

    /// Проверяет, что на каждую отмеченную строку можно ответить в текущей теме.
    pub(super) fn selection_reply_enabled(&self, ids: &[Uuid], cx: &App) -> bool {
        !ids.is_empty()
            && self.local_composer_visible()
            && self
                .sending
                .as_ref()
                .is_some_and(|sending| sending.view.read(cx).reply_action_enabled(cx))
            && ids.iter().all(|id| self.reply_text(*id).is_some())
    }

    /// Передаёт редактору все целые цитаты в порядке отметок после проверки каждой строки.
    pub(super) fn reply_to_selected_messages(
        &mut self,
        ids: &[Uuid],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sending) = self
            .sending
            .as_ref()
            .filter(|_| self.local_composer_visible())
        else {
            return false;
        };
        let Some(quotes) = ids
            .iter()
            .map(|id| self.quote_for_fragment(*id, None))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        let applied = sending.view.update(cx, |composer, cx| {
            composer.reply_to_messages(quotes, window, cx)
        });
        if applied {
            log::debug!(
                "gpui_history event=message_selection_reply_applied count={} stream_id={}",
                ids.len(),
                self.address.route.scope.stream_id,
            );
        }
        applied
    }

    /// Передаёт проверенное серверное сообщение только редактору текущего разговора.
    fn reply_to(
        &mut self,
        id: Uuid,
        action: ReplyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(quote) = self.reply_quote(id) else {
            return false;
        };
        self.apply_reply(action, quote, window, cx)
    }

    /// Отвечает на выделение, которое было видно при открытии меню.
    pub(super) fn reply_to_selection(
        &mut self,
        id: Uuid,
        action: ReplyAction,
        fragment: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(quote) = self.quote_for_fragment(id, fragment) {
            self.apply_reply(action, quote, window, cx);
        }
    }

    /// Проверяет готовность редактора и показывает проверенную цитату.
    fn apply_reply(
        &mut self,
        action: ReplyAction,
        quote: ReplyQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = quote.id;
        let Some(sending) = &self.sending else {
            return false;
        };
        if !sending.view.read(cx).reply_action_enabled(cx) {
            return false;
        }
        let op_id = Uuid::new_v4();
        log::debug!(
            "gpui_history op_id={op_id} event=reply_target_accepted source_id={id} fragment={}",
            quote.fragment.is_some()
        );
        sending
            .view
            .update(cx, |composer, cx| composer.reply(action, quote, window, cx));
        cx.notify();
        true
    }

    /// Ищет подтверждённую непустую строку этого окна.
    fn reply_text(&self, id: Uuid) -> Option<&str> {
        let State::Ready(history) = &self.state else {
            return None;
        };
        history
            .messages
            .iter()
            .find(|message| message.id == id && !id.is_nil())
            .and_then(|message| message.body.markdown())
            .filter(|text| !text.trim().is_empty())
    }

    /// Получает автора и фрагмент только из актуального окна подтверждённой истории.
    fn reply_quote(&self, id: Uuid) -> Option<ReplyQuote> {
        let text = self.reply_text(id)?;
        let fragment = self.viewport.selection().borrow().fragment(id, text);
        self.quote_for_fragment(id, fragment)
    }

    /// Собирает цитату из подтверждённого источника и уже найденного выделения.
    fn quote_for_fragment(&self, id: Uuid, fragment: Option<String>) -> Option<ReplyQuote> {
        let text = self.reply_text(id)?;
        let author = self
            .viewport
            .source_author(id, self.reply_peer())
            .unwrap_or(ReplyText::Label("desktop.messenger.participant"));
        let preview = fragment.as_deref().map_or_else(
            || reply_preview(text, true),
            |text| reply_preview(text, false),
        );
        Some(ReplyQuote {
            id,
            author,
            preview,
            fragment,
        })
    }

    /// Показывает сохранённое выделение только если оно ещё есть в доступном сообщении.
    pub(super) fn restored_reply_quote(
        &self,
        id: Uuid,
        fragment: Option<&str>,
    ) -> Option<ReplyQuote> {
        let text = self.reply_text(id)?;
        if fragment.is_some_and(|fragment| !text.contains(fragment)) {
            return None;
        }
        let mut quote = self.reply_quote(id)?;
        quote.fragment = fragment.map(str::to_owned);
        if let Some(fragment) = fragment {
            quote.preview = reply_preview(fragment, false);
        }
        Some(quote)
    }

    /// Использует известное имя из каталога только для обычной лички.
    pub(super) fn reply_peer(&self) -> Option<&str> {
        self.heading
            .direct
            .then_some(self.heading.chat.as_deref())
            .flatten()
    }
}

/// Данные цитаты из текущего окна истории и режим её отображения.
#[derive(Default)]
pub(super) struct HistoryQuote {
    pub author: SharedString,          // Подпись автора оригинала.
    pub snippet: SharedString,         // Весь доступный текст или точный выбранный фрагмент.
    pub available: bool,               // Оригинал найден в подтверждённой истории.
    pub openable: bool,                // Можно запросить переход к оригиналу.
    pub full: bool,                    // Показывать тело с переносами.
    pub thumbnail: Option<AnyElement>, // Первая картинка оригинала целой цитаты.
}

/// Показывает доступную в истории цитату или честное пояснение при отсутствии источника.
pub(super) fn history_quote(
    palette: Palette,
    own: bool,
    quote: HistoryQuote,
    language: Language,
) -> Div {
    let body = div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .children(quote_body_text(palette, quote.snippet, quote.full))
        .when(!quote.available, |body| {
            body.child(label(
                palette,
                TextRole::Caption,
                language.tr(if quote.openable {
                    "desktop.messenger.history.openOriginal"
                } else {
                    "desktop.messenger.history.sourceUnavailable"
                }),
            ))
        });
    reply_quote_frame(
        palette,
        if own {
            QuoteSurface::TintedMessage
        } else {
            QuoteSurface::Message
        },
        quote.author,
        body,
        quote.thumbnail,
    )
}

/// Оставляет открытый текст и ключи подписей, чтобы превью меняло язык вместе с вкладкой.
fn reply_preview(markdown: &str, skip_quotes: bool) -> ReplyText {
    if standalone_sticker_id(markdown).is_some() {
        return ReplyText::Label("desktop.messenger.stickers.messagePreview");
    }
    let mut spans: Vec<_> = fragment_display_spans(markdown)
        .into_iter()
        .map(|span| {
            (
                span.range,
                (span.kind != FragmentDisplayKind::Definition)
                    .then_some(ReplyText::Label("e2ee.secretFragment")),
            )
        })
        .chain(
            forward_spans(markdown)
                .into_iter()
                .map(|span| (span.range, Some(ReplyText::Label("message.forwarded")))),
        )
        .chain(references(markdown).into_iter().map(|reference| {
            let caption = match &reference.target {
                Some(WorkspaceReferenceTarget::Time(time)) => ReplyText::Time(time.clone()),
                Some(WorkspaceReferenceTarget::User { silent: false, .. })
                    if reference.legacy_mention() =>
                {
                    ReplyText::Mixed(vec![
                        ReplyText::Source("@".into()),
                        ReplyText::Label("message.unknownMention"),
                    ])
                }
                Some(WorkspaceReferenceTarget::User { silent: false, .. })
                    if !reference.label.starts_with('@') =>
                {
                    ReplyText::Source(format!("@{}", reference.label))
                }
                _ => ReplyText::Source(reference.label),
            };
            (reference.range, Some(caption))
        }))
        .collect();
    let media = if skip_quotes {
        media_references(markdown)
    } else {
        Vec::new()
    };
    // У фото будет одна миниатюра. Документы и видео сохраняют свои текстовые подписи.
    for file in &media {
        let caption = (file.kind != MediaKind::Image).then(|| {
            media_title(file).map_or_else(
                || ReplyText::Label(media_title_key(file.kind)),
                |name| ReplyText::Source(name.to_owned()),
            )
        });
        spans.push((file.range.clone(), caption));
    }
    spans.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let blocks = if skip_quotes {
        quote::blocks(markdown)
    } else {
        vec![Block::Text(markdown)]
    };
    let mut preview = Vec::new();
    for part in blocks {
        let Block::Text(text) = part else {
            continue;
        };
        // Блок ссылается на тот же Markdown, в котором найдены служебные ссылки.
        let start = text.as_ptr().addr() - markdown.as_ptr().addr();
        if let Some(text) = preview_block(text, start, &spans) {
            if !preview.is_empty() {
                preview.push(ReplyText::Source("\n".into()));
            }
            preview.push(text);
        }
    }
    if preview.is_empty() {
        ReplyText::Label(
            media
                .first()
                .map_or("composer.quote", |file| media_title_key(file.kind)),
        )
    } else {
        ReplyText::Mixed(preview)
    }
}

/// Превращает размеченные ссылки в подписи, оставляя авторский текст дословно.
fn preview_block(
    text: &str,
    start: usize,
    spans: &[(Range<usize>, Option<ReplyText>)],
) -> Option<ReplyText> {
    let end = start + text.len();
    let mut cursor = start;
    let mut parts = Vec::new();
    for (range, caption) in spans {
        let visible_start = range.start.max(start);
        let visible_end = range.end.min(end);
        if visible_start >= visible_end || visible_end <= cursor {
            continue;
        }
        if visible_start >= cursor {
            parts.push(ReplyText::Source(
                text[cursor - start..visible_start - start].to_owned(),
            ));
            if let Some(caption) = caption {
                parts.push(caption.clone());
            }
        }
        cursor = visible_end;
    }
    if parts.is_empty() {
        return (!text.trim().is_empty()).then(|| ReplyText::Source(text.to_owned()));
    }
    parts.push(ReplyText::Source(text[cursor - start..].to_owned()));
    parts
        .iter()
        .any(|part| match part {
            ReplyText::Source(text) => !text.trim().is_empty(),
            _ => true,
        })
        .then_some(ReplyText::Mixed(parts))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Переводит только служебные вставки, даже если автор набрал такую же русскую строку.
    #[test]
    fn reply_preview_translates_service_spans_only() {
        let markdown = "Зашифрованный фрагмент [ключ](urn:secret:v9:bad) [снимок](urn:forward:bad)";
        for skip_quotes in [false, true] {
            let preview = reply_preview(markdown, skip_quotes);
            assert_eq!(
                preview.display(Language::En),
                "Зашифрованный фрагмент Encrypted fragment Forwarded message"
            );
            assert_eq!(
                preview.display(Language::Ru),
                "Зашифрованный фрагмент Зашифрованный фрагмент Пересланное сообщение"
            );
        }
    }

    /// Предпросмотр получает полный текст по обе стороны вложенной цитаты.
    #[test]
    fn reply_preview_keeps_visible_text_beyond_the_short_preview() {
        let first = "Начало длинного сообщения ".repeat(10);
        let first = first.trim_end();
        let nested = quote::reference(Uuid::from_u128(42), "Скрытый автор", None);
        let markdown = format!("{first}\n\n{nested}\n\nВторая часть\nПоследняя строка");
        let preview = reply_preview(&markdown, true);
        assert_eq!(
            preview.display(Language::Ru).trim(),
            format!("{first}\nВторая часть\nПоследняя строка")
        );
    }

    /// Сохраняет подпись и имя документа, а для одних фото показывает общий тип.
    #[test]
    fn quote_text_keeps_attachment_names_and_localized_photo_fallback() {
        let photo =
            "[source.png](urn:file:00000000-0000-0000-0000-000000000001?content_type=image/png)";
        let second_photo =
            "[other.png](urn:file:00000000-0000-0000-0000-000000000002?content_type=image/png)";
        let file = "[план](urn:file:00000000-0000-0000-0000-000000000003?name=plan.pdf&content_type=application/pdf)";
        let videos = "[clip.mov](urn:file:00000000-0000-0000-0000-000000000004?content_type=video/quicktime)";
        let markdown = format!("Подпись\n\n{photo}\n\n{second_photo}\n\n{file}\n\n{videos}");
        let files = media_references(&markdown);
        assert_eq!(files.len(), 4);
        let preview = reply_preview(&markdown, true);
        let text = preview.display(Language::En);
        assert!(
            text.contains("Подпись") && text.contains("plan.pdf") && text.contains("clip.mov"),
            "{text}"
        );
        assert!(!text.contains("urn:") && !text.contains(".png"), "{text}");
        let preview = reply_preview(photo, true);
        for (locale, title) in [(Language::En, "Photo"), (Language::Ru, "Фото")] {
            assert_eq!(preview.display(locale), title);
        }
    }

    /// Ограничивает цитату соседним обычным диапазоном и сохраняет UTF-8 границы.
    #[test]
    fn selection_fragment_does_not_cross_hidden_source_range() {
        let body: SharedString = "До секрет после".into();
        let allowed = 0.."До ".len();
        let selection = Selection {
            fragment: Some(Fragment {
                id: Uuid::nil(),
                body: body.clone(),
                allowed: allowed.clone(),
                anchor: 0,
                caret: body.len(),
            }),
            ..Selection::default()
        };

        assert_eq!(
            selection.fragment(Uuid::nil(), &body).as_deref(),
            Some("До ")
        );
        assert!(body.is_char_boundary(allowed.end));

        let allowed = body.len() - " после".len()..body.len();
        let selection = Selection {
            fragment: Some(Fragment {
                id: Uuid::nil(),
                body: body.clone(),
                allowed: allowed.clone(),
                anchor: body.len(),
                caret: 0,
            }),
            ..Selection::default()
        };
        assert_eq!(
            selection.fragment(Uuid::nil(), &body).as_deref(),
            Some(" после")
        );
        assert!(body.is_char_boundary(allowed.start));
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tail_selection_gpui_tests {
    use gpui::{Context, Render, StyledText, TestAppContext, div, px, size};

    use super::*;
    use crate::gpui_client::ui::{Palette, TextRole, text_role};

    /// Держит разметку текста рядом с зарезервированным местом для времени.
    struct TailSelectionProbe {
        layout: Option<TextLayout>, // GPUI хранит фактическую геометрию после prepaint.
        visible: SharedString,      // Видимый текст сообщения.
    }

    impl Render for TailSelectionProbe {
        /// Показывает короткое тело и место под время.
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            let palette = Palette::for_window(window, cx);
            let text = StyledText::new(self.visible.clone());
            self.layout = Some(text.layout().clone());
            div().size_full().child(
                text_role(palette, TextRole::Body)
                    .debug_selector(|| "tail-selection-probe".into())
                    .child(
                        MessageMetadataSize {
                            width: px(56.),
                            height: px(16.),
                        }
                        .wrap(text, self.visible.clone(), Vec::new()),
                    ),
            )
        }
    }

    /// Реальные позиции символа и хвоста дают drag-диапазон только исходного тела.
    #[gpui::test]
    fn click_and_drag_coordinates_on_tail_stay_inside_source_text(cx: &mut TestAppContext) {
        let body = "body";
        let visible: SharedString = body.into();
        let (view, ui) = cx.add_window_view(|_, _| TailSelectionProbe {
            layout: None,
            visible: visible.clone(),
        });
        ui.simulate_resize(size(px(640.), px(240.)));
        ui.run_until_parked();
        ui.read(|app| {
            let layout = view.read(app).layout.as_ref().unwrap();
            let click_point = layout.position_for_index(body.len() - 1).unwrap();
            let mut drag_point = layout.position_for_index(body.len()).unwrap();
            drag_point.x += px(20.);
            assert_eq!(layout.len(), body.len());
            let click_index = byte_at(layout, &visible, click_point);
            let drag_index = byte_at(layout, &visible, drag_point);
            let selected = click_index.min(drag_index)..click_index.max(drag_index);
            assert_eq!(click_index, body.len() - 1);
            assert_eq!(drag_index, body.len());
            assert_eq!(&body[selected], "y");
        });
    }
}
