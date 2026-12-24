//! Оборачивает содержимое панели и по запросу добавляет ручку изменения ширины.
//! Ручка принимает мышь и клавиатуру, а экран применяет выбранный размер.

use std::{cell::RefCell, ops::RangeInclusive, rc::Rc};

use gpui::{
    App, Context, CursorStyle, DispatchPhase, Div, FocusHandle, MouseButton, MouseUpEvent, Pixels,
    Render, SharedString, Stateful, Subscription, WeakEntity, Window, canvas, div, prelude::*, px,
};

use super::{Palette, popup};

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

const HANDLE_WIDTH: Pixels = px(8.);
const INDICATOR_WIDTH: Pixels = px(2.);
const INDICATOR_INSET: Pixels = px(12.);

/// Край панели, за который пользователь может потянуть.
#[derive(Clone, Copy)]
pub enum ResizeEdge {
    Left,  // Панель растёт при движении указателя влево.
    Right, // Панель растёт при движении указателя вправо.
}

impl ResizeEdge {
    /// Переводит движение указателя в прибавку к ширине панели.
    fn width_delta(self, movement: Pixels) -> Pixels {
        match self {
            Self::Left => -movement,
            Self::Right => movement,
        }
    }
}

/// Действие экрана при выборе ширины. Второй аргумент отмечает подтверждение размера.
pub type PanelResizeCallback = dyn Fn(Pixels, bool, &mut Window, &mut App);

/// Настройки активной ручки на время текущей отрисовки.
pub struct PanelResize<'a> {
    pub id: &'static str,                   // Идентификатор ручки внутри панели.
    pub handle: &'a PanelResizeHandle,      // Фокус и жест, общие для кадров одной панели.
    pub edge: ResizeEdge,                   // Левая или правая граница панели.
    pub bounds: RangeInclusive<Pixels>,     // Допустимая ширина в логических пикселях.
    pub label: SharedString,                // Переведённая всплывающая подпись ручки.
    pub palette: Palette,                   // Тема и видимость клавиатурного фокуса.
    pub on_resize: Rc<PanelResizeCallback>, // Получает новую ширину и признак подтверждения.
}

/// Состояние ручки, которое экран хранит до закрытия панели.
pub struct PanelResizeHandle {
    focus: FocusHandle,                  // Позиция ручки в обходе фокуса.
    gesture: Rc<RefCell<ResizeGesture>>, // Начало нажатия и связь с активным жестом GPUI.
}

impl PanelResizeHandle {
    /// Создаёт ручку, в которую можно перейти клавишей Tab.
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus: focus.tab_stop(true),
            gesture: Rc::default(),
        }
    }

    /// Возвращает фокус ручки для управления с уровня экрана.
    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// Возвращает последнее сообщение ручки, пока GPUI ведёт перетаскивание.
    pub fn preview_width(&self) -> Option<Pixels> {
        let gesture = self.gesture.borrow();
        gesture.active_start()?;
        gesture.last_width
    }

    /// Сбрасывает предпросмотр без подтверждения, когда экран убирает ручку.
    pub fn cancel(&self, window: &mut Window, app: &mut App) {
        ResizeGesture::cancel(&self.gesture, window, app);
    }
}

/// Координата нажатия и видимая ширина панели в начале жеста.
#[derive(Clone, Copy)]
struct ResizeStart {
    x: Pixels,     // Положение указателя в логических пикселях окна.
    width: Pixels, // Ширина панели при нажатии.
}

impl ResizeStart {
    /// Рассчитывает ширину по смещению от начальной точки, без скачка к краю ручки.
    fn width_at(self, x: Pixels, edge: ResizeEdge, bounds: &RangeInclusive<Pixels>) -> Pixels {
        (self.width + edge.width_delta(x - self.x)).clamp(*bounds.start(), *bounds.end())
    }
}

/// Хранит начало нажатия через кадры и распознаёт собственное перетаскивание GPUI.
#[derive(Default)]
struct ResizeGesture {
    start: Option<ResizeStart>, // None, пока левую кнопку не нажали на ручке.
    preview: Option<WeakEntity<DragPreview>>, // None до начала нативного перетаскивания.
    last_width: Option<Pixels>, // Последняя ширина, которую ручка отправила экрану.
}

impl ResizeGesture {
    /// Возвращает начало только пока живо перетаскивание этой ручки.
    fn active_start(&self) -> Option<ResizeStart> {
        self.preview.as_ref()?.upgrade()?;
        self.start
    }

    /// Запоминает изменение, даже если следующий кадр ещё не отрисован.
    fn preview_width(&mut self, next: Pixels, displayed: Pixels) -> bool {
        if next == self.last_width.unwrap_or(displayed) {
            return false;
        }
        self.last_width = Some(next);
        true
    }

    /// Отбрасывает предпросмотр и завершает перетаскивание этой ручки.
    fn cancel(gesture: &RefCell<Self>, window: &mut Window, app: &mut App) {
        let gesture = std::mem::take(&mut *gesture.borrow_mut());
        if gesture.active_start().is_some() {
            app.stop_active_drag(window);
        }
    }

    /// Подтверждает ширину на отпускании или последнее изменение при остановке жеста.
    fn finish(
        gesture: &RefCell<Self>,
        release: impl FnOnce(ResizeStart) -> Option<Pixels>,
        apply: &PanelResizeCallback,
        window: &mut Window,
        app: &mut App,
    ) -> bool {
        let (start, gesture) = {
            let mut gesture = gesture.borrow_mut();
            let Some(start) = gesture.active_start() else {
                return false;
            };
            (start, std::mem::take(&mut *gesture))
        };
        if let Some(next) = release(start).or(gesture.last_width)
            && (next != start.width || gesture.last_width.is_some())
        {
            apply(next, true, window, app);
        }
        app.stop_active_drag(window);
        true
    }
}

/// Значение перетаскивания, которое GPUI отличает от переносов другого содержимого.
struct ResizeDrag;

/// Пустой нативный предпросмотр. Вместо изображения ручка подсвечивает границу панели.
struct DragPreview {
    _activation: Subscription, // Завершает жест при потере активности окна.
}

impl Render for DragPreview {
    /// Не рисует ничего под указателем.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Размещает содержимое на заданной ширине. Без настроек панель получает только содержимое.
pub fn resizable_panel(
    panel: Stateful<Div>,
    width: Pixels,
    content: impl IntoElement,
    resize: Option<PanelResize<'_>>,
    window: &Window,
) -> Stateful<Div> {
    panel
        .relative()
        .w(width)
        .h_full()
        .flex_none()
        .child(div().size_full().overflow_hidden().child(content))
        .children(resize.map(|resize| resize_handle(width, resize, window)))
}

/// Добавляет интерактивную область на границу панели и связывает её с событиями GPUI.
fn resize_handle(width: Pixels, config: PanelResize<'_>, window: &Window) -> Stateful<Div> {
    let PanelResize {
        id,
        handle,
        edge,
        bounds,
        label,
        palette,
        on_resize,
    } = config;
    let gesture = &handle.gesture;
    let highlighted = gesture.borrow().active_start().is_some()
        || palette.keyboard_focus_visible() && handle.focus().is_focused(window);

    let pressed = gesture.clone();
    let drag_start = gesture.clone();
    let dragging = gesture.clone();
    let released = gesture.clone();
    let escaped = gesture.clone();
    let release_bounds = bounds.clone();
    let start_bounds = bounds.clone();
    let keyboard_bounds = bounds.clone();
    let start_resize = on_resize.clone();
    let preview_resize = on_resize.clone();
    let commit_resize = on_resize.clone();
    let escape_resize = on_resize.clone();

    let hit_area = div()
        .id(id)
        .debug_selector(move || id.to_string())
        .track_focus(handle.focus())
        .group(id)
        .absolute()
        .top_0()
        .bottom_0()
        .w(HANDLE_WIDTH)
        .cursor(CursorStyle::ResizeLeftRight)
        .occlude()
        .tooltip(move |_, app| popup::tooltip(palette, label.clone(), app))
        .on_mouse_down(MouseButton::Left, move |event, _, _| {
            *pressed.borrow_mut() = ResizeGesture {
                start: Some(ResizeStart {
                    x: event.position.x,
                    width,
                }),
                ..ResizeGesture::default()
            };
        })
        .on_drag(ResizeDrag, move |_, _, window, app| {
            let gesture = drag_start.clone();
            let apply = start_resize.clone();
            let preview = app.new(|cx| DragPreview {
                _activation: cx.observe_window_activation(window, move |_, window, cx| {
                    if !window.is_window_active() {
                        ResizeGesture::finish(&gesture, |_| None, &*apply, window, cx);
                    }
                }),
            });
            let start = {
                let mut gesture = drag_start.borrow_mut();
                gesture.preview = Some(preview.downgrade());
                gesture.start
            };
            // GPUI начинает жест на первом движении через порог. Применяем и этот кадр.
            if let Some(start) = start {
                let next = start.width_at(window.mouse_position().x, edge, &start_bounds);
                if drag_start.borrow_mut().preview_width(next, width) {
                    start_resize(next, false, window, app);
                }
            }
            preview
        })
        .on_drag_move(
            move |event: &gpui::DragMoveEvent<ResizeDrag>, window, app| {
                let start = dragging.borrow().active_start();
                if let Some(start) = start
                    && event.event.pressed_button == Some(MouseButton::Left)
                {
                    let next = start.width_at(event.event.position.x, edge, &bounds);
                    if dragging.borrow_mut().preview_width(next, width) {
                        preview_resize(next, false, window, app);
                    }
                }
            },
        )
        .capture_key_down(move |event, window, app| {
            if event.keystroke.key == "escape"
                && ResizeGesture::finish(&escaped, |_| None, &*escape_resize, window, app)
            {
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .on_key_down(move |event, window, app| {
            let stroke = &event.keystroke;
            if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
                return;
            }
            let step = px(if stroke.modifiers.shift { 40. } else { 16. });
            let next = match stroke.key.as_str() {
                "left" => width + edge.width_delta(-step),
                "right" => width + edge.width_delta(step),
                "home" => *keyboard_bounds.start(),
                "end" => *keyboard_bounds.end(),
                _ => return,
            }
            .clamp(*keyboard_bounds.start(), *keyboard_bounds.end());
            if next != width {
                on_resize(next, true, window, app);
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(
            div()
                .absolute()
                .left((HANDLE_WIDTH - INDICATOR_WIDTH) / 2.)
                .top(INDICATOR_INSET)
                .bottom(INDICATOR_INSET)
                .w(INDICATOR_WIDTH)
                .rounded_full()
                .when(highlighted, |indicator| indicator.bg(palette.accent))
                .group_hover(id, move |indicator| indicator.bg(palette.accent)),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let gesture = released.clone();
                    let bounds = release_bounds.clone();
                    let commit = commit_resize.clone();
                    // При отпускании над соседним экраном обычный on_mouse_up ручки не сработает.
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        // GPUI завершает перетаскивание при отпускании любой кнопки мыши.
                        let finished = event.button == MouseButton::Left
                            && ResizeGesture::finish(
                                &gesture,
                                |start| Some(start.width_at(event.position.x, edge, &bounds)),
                                &*commit,
                                window,
                                app,
                            );
                        if !finished {
                            ResizeGesture::cancel(&gesture, window, app);
                        }
                    });
                },
            )
            .absolute(),
        );

    match edge {
        ResizeEdge::Left => hit_area.left(-HANDLE_WIDTH / 2.),
        ResizeEdge::Right => hit_area.right(-HANDLE_WIDTH / 2.),
    }
}
