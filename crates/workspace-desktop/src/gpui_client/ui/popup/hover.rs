//! Управляет предпросмотром выпадающей панели и её закреплением по клику.

use std::time::Duration;

use gpui::{
    Context, DispatchPhase, IntoElement, MouseExitEvent, MouseMoveEvent, Task, canvas, prelude::*,
};

/// Пауза для перехода указателя от кнопки к панели и обратно.
const CLOSE_DELAY: Duration = Duration::from_millis(350);

/// Область, которая удерживает открытый предпросмотр.
pub(in crate::gpui_client::ui) enum HoverRegion {
    Trigger, // Кнопка открытия панели.
    Surface, // Сама всплывающая панель.
}

/// Определяет срок показа панели и поведение её фокуса.
#[derive(Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Closed, // Панель скрыта.
    Preview, // Панель открыта наведением без перевода фокуса.
    Pinned,  // Панель закреплена действием пользователя.
}

/// Состояние выпадающей панели, которое хранит её владелец.
#[derive(Default)]
pub(in crate::gpui_client::ui) struct HoverMenu {
    mode: Mode,                   // Текущий режим показа.
    trigger_hovered: bool,        // Указатель над кнопкой.
    surface_hovered: bool,        // Указатель над открытой панелью.
    close_task: Option<Task<()>>, // Таймер закрытия, пока указатель вне обеих областей.
}

impl HoverMenu {
    /// Показывает, нужно ли отрисовать панель.
    pub fn is_open(&self) -> bool {
        self.mode != Mode::Closed
    }

    /// Показывает, нужно ли подключить клавиатурное управление панелью.
    pub fn is_pinned(&self) -> bool {
        self.mode == Mode::Pinned
    }

    /// Закрепляет панель или закрывает её при повторном нажатии.
    pub fn toggle_pin(&mut self) {
        if self.is_pinned() {
            self.dismiss();
        } else {
            self.close_task = None;
            self.mode = Mode::Pinned;
        }
    }

    /// Закрывает панель и отменяет запланированное закрытие.
    pub fn dismiss(&mut self) {
        *self = Self::default();
    }

    /// Обрабатывает вход и выход указателя из кнопки или панели.
    pub fn hover_changed<V: 'static>(
        view: &mut V,
        cx: &mut Context<V>,
        menu: fn(&mut V) -> &mut Self,
        region: HoverRegion,
        hovered: bool,
    ) {
        let state = menu(view);
        if state.is_pinned() {
            return;
        }

        match region {
            HoverRegion::Trigger => state.trigger_hovered = hovered,
            HoverRegion::Surface if state.mode == Mode::Preview => state.surface_hovered = hovered,
            HoverRegion::Surface => return,
        }
        if state.trigger_hovered || state.surface_hovered {
            state.close_task = None;
            if state.trigger_hovered && state.mode == Mode::Closed {
                state.mode = Mode::Preview;
                cx.notify();
            }
        } else {
            state.close_later(cx, menu);
        }
    }

    /// Следит за уходом указателя из окна, когда панель открыта наведением.
    pub fn watch_window_exit<V: 'static>(
        cx: &Context<V>,
        menu: fn(&mut V) -> &mut Self,
    ) -> impl IntoElement {
        let owner = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let exiting = owner.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, app| {
                    if phase == DispatchPhase::Capture {
                        let _ = exiting.update(app, |view, cx| menu(view).close_later(cx, menu));
                    }
                });
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, _, app| {
                    if phase == DispatchPhase::Capture {
                        let _ = owner.update(app, |view, _| {
                            let state = menu(view);
                            // GPUI может не сообщить о повторном входе в ту же область.
                            // Если указатель пришёл в другое место, on_hover сообщит об уходе.
                            if state.trigger_hovered || state.surface_hovered {
                                state.close_task = None;
                            }
                        });
                    }
                });
            },
        )
        .absolute()
    }

    /// Запускает единственный таймер, который относится к текущему предпросмотру.
    fn close_later<V: 'static>(&mut self, cx: &Context<V>, menu: fn(&mut V) -> &mut Self) {
        if self.mode != Mode::Preview || self.close_task.is_some() {
            return;
        }
        let delay = cx.background_executor().timer(CLOSE_DELAY);
        self.close_task = Some(cx.spawn(async move |owner, cx| {
            delay.await;
            let _ = owner.update(cx, |view, cx| {
                menu(view).dismiss();
                cx.notify();
            });
        }));
    }
}
