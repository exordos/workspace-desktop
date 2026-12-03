//! Хранит выбор сообщений открытого разговора, рисует галочки и вызывает групповые действия.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use super::Conversation;
use crate::gpui_client::{
    preferences::{Language, Preferences, shortcuts::matching},
    ui::{
        Button, ButtonAppearance, Icon, Palette, activate_click, animation::Motion,
        checkbox::Checkbox, click_is_stationary, popup::tooltip,
    },
};
use gpui::{
    App, ClickEvent, Div, ElementId, FocusHandle, Hsla, KeyDownEvent, MouseButton, Stateful,
    WeakEntity, Window, div, prelude::*, px, rgb,
};
use uuid::Uuid;

/// Выбор в порядке кликов. Ревизия связывает ответ групповой команды с исходным набором.
pub(super) struct MessageSelection {
    ids: Vec<Uuid>, // Публичные UUID подтверждённых сообщений в порядке отметки.
    revision: u64,  // Меняется при изменении набора, включая отмену выбора.
    pressed_row: Rc<Cell<Option<Uuid>>>, // Строка, принявшая мышь без вложенной кнопки.
    checkboxes: Rc<RefCell<HashMap<Uuid, FocusHandle>>>, // Фокус галочек видимых и недавно видимых строк.
    footer_focus: FocusHandle, // Область фокуса нижней панели и её кнопок.
}

impl MessageSelection {
    /// Создаёт незаполненный выбор и область фокуса нижней панели.
    pub(super) fn new(footer_focus: FocusHandle) -> Self {
        Self {
            ids: Vec::new(),
            revision: 0,
            pressed_row: Rc::default(),
            checkboxes: Rc::default(),
            footer_focus,
        }
    }

    /// Показывает, требуется ли рисовать режим выбора.
    pub(super) fn is_active(&self) -> bool {
        !self.ids.is_empty()
    }

    /// Снимает все отметки. Возвращает true, если режим выбора был активен.
    pub(super) fn clear(&mut self) -> bool {
        if !self.is_active() {
            return false;
        }
        self.ids.clear();
        self.pressed_row.set(None);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Оставляет выбранные UUID, всё ещё принадлежащие подтверждённому окну.
    pub(super) fn retain(&mut self, available: impl Fn(Uuid) -> bool) {
        let before = self.ids.len();
        self.ids.retain(|&id| available(id));
        if before != self.ids.len() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Снимает существующую отметку или добавляет UUID в конец выбора.
    fn toggle(&mut self, id: Uuid) {
        if let Some(index) = self.ids.iter().position(|selected| *selected == id) {
            self.ids.remove(index);
        } else {
            self.ids.push(id);
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Снимок для видимых строк виртуального списка.
pub(super) struct SelectionControls {
    selected: HashSet<Uuid>,             // Быстрый поиск текущей отметки по UUID.
    pressed_row: Rc<Cell<Option<Uuid>>>, // Разрешение клика между кадрами виртуального списка.
    checkboxes: Rc<RefCell<HashMap<Uuid, FocusHandle>>>, // Точки фокуса галочек строк по UUID.
    conversation: WeakEntity<Conversation>, // Доставляет действие открытому разговору.
    locale: Language,                    // Язык подписей и подсказок строки.
    motion: Motion,                      // Настройка анимаций для отметки.
}

impl SelectionControls {
    /// Возвращает, отмечен ли переданный UUID.
    pub(super) fn checked(&self, id: Uuid) -> bool {
        self.selected.contains(&id)
    }

    /// Подсвечивает всю строку под указателем и переключает выбор при обычном клике.
    pub(super) fn clickable_row(&self, row: Div, id: Uuid, palette: Palette) -> Stateful<Div> {
        let target = self.conversation.clone();
        let pressed = self.pressed_row.clone();
        let released = pressed.clone();
        row.id((ElementId::from(id), "selectable-history-row"))
            .debug_selector(move || format!("history-selection-row-{id}"))
            .hover(|style| style.bg(palette.text.opacity(0.05)))
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                // Сфокусированная вложенная кнопка уже обработала нажатие мыши.
                pressed.set((!window.default_prevented()).then_some(id));
            })
            .on_click(move |event, window, cx| {
                if matches!(event, ClickEvent::Mouse(_))
                    && released.replace(None) == Some(id)
                    && click_is_stationary(event)
                {
                    let _ =
                        target.update(cx, |view, cx| view.toggle_message_selection(id, window, cx));
                }
            })
    }

    /// Рисует отметку с отдельной зоной нажатия и клавиатурным фокусом.
    pub(super) fn checkbox(
        &self,
        id: Uuid,
        checked: bool,
        palette: Palette,
        cx: &mut App,
    ) -> Stateful<Div> {
        let target = self.conversation.clone();
        let focus = self
            .checkboxes
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let caption = self.locale.tr(if checked {
            "desktop.conversation.selection.deselect"
        } else {
            "message.select"
        });
        activate_click(
            div()
                .id((ElementId::from(id), "history-selection-checkbox"))
                .debug_selector(move || format!("history-selection-checkbox-{id}"))
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(gpui::transparent_black())
                .tooltip(move |_, cx| tooltip(palette, caption.into(), cx))
                .child(
                    div()
                        .debug_selector(move || format!("history-selection-checked-{id}-{checked}"))
                        .child(Checkbox::message(
                            "selection-indicator",
                            checked,
                            palette,
                            selection_green(),
                            self.motion,
                        )),
                ),
            Some(&focus),
            palette,
            move |event, window, cx| {
                cx.stop_propagation();
                if click_is_stationary(event) {
                    let _ = target.update(cx, |view, cx| {
                        view.toggle_message_selection(id, window, cx);
                    });
                }
            },
        )
    }
}

/// Возвращает зелёный, которым макет отмечает выбранное сообщение.
fn selection_green() -> Hsla {
    rgb(0x26c038).into()
}

/// Добавляет зелёную отметку к исходной подложке пузыря текущей темы.
pub(super) fn selected_bubble_color(background: Hsla) -> Hsla {
    background.blend(selection_green().opacity(0.2))
}

impl Conversation {
    /// Проверяет, что команда выбора относится к строке текущего окна.
    pub(super) fn can_select_message(&self, id: Uuid) -> bool {
        self.has_access() && self.viewport.can_select_message(id)
    }

    /// Переключает отметку и возвращает фокус истории при выходе из режима.
    pub(super) fn toggle_message_selection(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_select_message(id) {
            return;
        }
        if !self.message_selection.is_active() {
            *self.viewport.selection().borrow_mut() = Default::default();
        }
        self.message_selection.toggle(id);
        if !self.message_selection.is_active() {
            window.focus(&self.history_focus);
        }
        cx.notify();
    }

    /// Даёт диалогу маркер текущего выбора до запуска групповой операции.
    pub(super) fn message_selection_revision(&self) -> u64 {
        self.message_selection.revision
    }

    /// Возвращает порядок отметок для сквозной проверки выбора через рабочее окно.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_message_selection_ids(&self) -> &[Uuid] {
        &self.message_selection.ids
    }

    /// Завершает только тот выбор, с которым стартовала успешная групповая операция.
    pub(super) fn finish_message_selection(&mut self, revision: u64, cx: &mut Context<Self>) {
        if revision == self.message_selection.revision && self.message_selection.clear() {
            cx.notify();
        }
    }

    /// Переносит в список только состояние, которое требуется видимым галочкам.
    pub(super) fn selection_controls(&self, cx: &Context<Self>) -> Option<Rc<SelectionControls>> {
        self.message_selection.is_active().then(|| {
            Rc::new(SelectionControls {
                selected: self.message_selection.ids.iter().copied().collect(),
                pressed_row: self.message_selection.pressed_row.clone(),
                checkboxes: self.message_selection.checkboxes.clone(),
                conversation: cx.entity().downgrade(),
                locale: Preferences::read_for(cx, &self.address.route.owner).language,
                motion: Motion::from_preference(Preferences::animations_enabled(cx)),
            })
        })
    }

    /// Закрывает режим выбора и возвращает клавиатурный фокус в историю.
    fn cancel_message_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.message_selection.clear() {
            window.focus(&self.history_focus);
            cx.notify();
        }
    }

    /// Переносит фокус исчезнувших элементов выбора, если человек находился в них.
    pub(super) fn restore_removed_selection_focus(&self, window: &mut Window, cx: &Context<Self>) {
        let selection = &self.message_selection;
        let active = selection.is_active();
        let checkbox_lost = selection.checkboxes.borrow().iter().any(|(&id, focus)| {
            focus.is_focused(window) && (!active || !self.can_select_message(id))
        });
        if checkbox_lost || (!active && selection.footer_focus.contains_focused(window, cx)) {
            window.focus(if self.has_access() {
                &self.history_focus
            } else {
                &self.screen_focus
            });
        }
        selection
            .checkboxes
            .borrow_mut()
            .retain(|&id, _| active && self.can_select_message(id));
    }

    /// Применяет выбранные цитаты, оставляя выбор при недоступности операции.
    fn reply_to_message_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.message_selection.ids.clone();
        let revision = self.message_selection_revision();
        if self.reply_to_selected_messages(&ids, window, cx) {
            self.finish_message_selection(revision, cx);
        }
    }

    /// Передаёт Escape и горячую клавишу ответа активному режиму выбора.
    pub(super) fn handle_message_selection_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.message_selection.is_active() || self.message_menu.is_open() || event.is_held {
            return false;
        }
        let key = &event.keystroke;
        if key.key == "escape" && !key.modifiers.modified() {
            self.cancel_message_selection(window, cx);
            return true;
        }
        if matching(
            key,
            Preferences::read_for(cx, &self.address.route.owner),
            crate::gpui_client::dictation::ui_enabled(cx),
        )
        .is_some_and(|shortcut| shortcut.id == "interface.quoteMessage")
            && self.selection_reply_enabled(&self.message_selection.ids, cx)
        {
            self.reply_to_message_selection(window, cx);
            return true;
        }
        false
    }

    /// Показывает счётчик и действия над текущим набором под виртуальным списком.
    pub(super) fn render_message_selection(
        &self,
        palette: Palette,
        locale: Language,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let ids = &self.message_selection.ids;
        if ids.is_empty() {
            return None;
        }
        let cancel_target = cx.entity().downgrade();
        let reply_target = cancel_target.clone();
        let forward_target = cancel_target.clone();
        let count = ids.len().to_string();
        let action_caption = |key| {
            locale.tr_with(
                "desktop.conversation.selection.actionCount",
                &[("action", locale.tr(key)), ("count", &count)],
            )
        };
        let cancel = Button::new(
            "history-selection-cancel",
            locale.tr("desktop.conversation.selection.cancel"),
        );
        let mut reply = Button::new("history-selection-reply", action_caption("message.reply"));
        reply.appearance = ButtonAppearance::Primary;
        reply.icon = Some(Icon::Reply);
        reply.disabled = !self.selection_reply_enabled(ids, cx);
        let mut forward = Button::new(
            "history-selection-forward",
            action_caption("message.forward"),
        );
        forward.appearance = ButtonAppearance::Primary;
        forward.icon = Some(Icon::Forward);
        forward.disabled = !self.selection_forward_enabled(ids);
        let cancel_palette = Palette {
            card: palette.background.blend(palette.text.opacity(0.05)),
            text: palette.accent,
            ..palette
        };
        Some(
            div()
                .id("history-selection-bar")
                .track_focus(&self.message_selection.footer_focus)
                .debug_selector(|| "history-selection-bar".into())
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_3()
                .px_3()
                .py_3()
                .bg(palette.background)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_2()
                        .right_2()
                        .h(px(1.))
                        .bg(palette.text.opacity(0.1)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(
                            forward
                                .render_with_icon_size(palette, None, px(28.), move |window, cx| {
                                    let _ = forward_target.update(cx, |view, cx| {
                                        let ids = view.message_selection.ids.clone();
                                        if view.selection_forward_enabled(&ids) {
                                            view.open_selected_messages_forward(ids, window, cx);
                                        }
                                    });
                                })
                                .h(px(40.))
                                .px_4()
                                .rounded(px(8.))
                                .debug_selector(|| "history-selection-forward".into()),
                        )
                        .child(
                            reply
                                .render_with_icon_size(palette, None, px(28.), move |window, cx| {
                                    let _ = reply_target.update(cx, |view, cx| {
                                        view.reply_to_message_selection(window, cx)
                                    });
                                })
                                .h(px(40.))
                                .px_4()
                                .rounded(px(8.))
                                .debug_selector(|| "history-selection-reply".into()),
                        ),
                )
                .child(
                    cancel
                        .render(cancel_palette, None, move |window, cx| {
                            let _ = cancel_target
                                .update(cx, |view, cx| view.cancel_message_selection(window, cx));
                        })
                        .h(px(40.))
                        .px_4()
                        .rounded(px(8.))
                        .ml_auto()
                        .debug_selector(|| "history-selection-cancel".into()),
                ),
        )
    }
}
