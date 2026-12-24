//! Проверяет включение ручки, направление левой границы, подтверждение и отмену жеста.

use gpui::{Modifiers, TestAppContext, point};

use super::*;
use crate::gpui_client::ui::ThemeMode;

const PANEL: &str = "test-resizable-panel";
const HANDLE: &str = "test-resize-handle";

/// Правая панель со своим размером, которую тест переключает между двумя режимами.
struct TestPanel {
    handle: PanelResizeHandle,    // Постоянный фокус и состояние ручки.
    resizable: bool,              // Разрешено ли менять ширину.
    width: Pixels,                // Ширина, которую показывает панель.
    changes: Vec<(Pixels, bool)>, // Полученные ширины и отметки подтверждения.
}

impl Render for TestPanel {
    /// Показывает панель справа и оставляет свободную область для перетаскивания.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        div()
            .size_full()
            .flex()
            .child(div().flex_1())
            .child(resizable_panel(
                div().id(PANEL).debug_selector(|| PANEL.to_string()),
                self.handle.preview_width().unwrap_or(self.width),
                div(),
                self.resizable.then(|| PanelResize {
                    id: HANDLE,
                    handle: &self.handle,
                    edge: ResizeEdge::Left,
                    bounds: px(100.)..=px(280.),
                    label: "Изменить ширину".into(),
                    palette: Palette::for_mode(ThemeMode::Dark),
                    on_resize: Rc::new(move |width, commit, _, app| {
                        let _ = panel.update(app, |view, cx| {
                            if commit {
                                view.width = width;
                            }
                            view.changes.push((width, commit));
                            cx.notify();
                        });
                    }),
                }),
                window,
            ))
    }
}

/// Общая панель может скрыть разделитель и затем получить полный цикл жеста на левой границе.
#[gpui::test]
fn optional_left_handle_confirms_a_drag_back_to_its_start(cx: &mut TestAppContext) {
    let (panel, ui) = cx.add_window_view(|_, cx| TestPanel {
        handle: PanelResizeHandle::new(cx.focus_handle()),
        resizable: false,
        width: px(200.),
        changes: Vec::new(),
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds(HANDLE).is_none());
    let initial_panel = ui.debug_bounds(PANEL).unwrap();
    assert_eq!(initial_panel.size.width, px(200.));

    ui.update(|_, app| {
        panel.update(app, |view, cx| {
            view.resizable = true;
            cx.notify();
        });
    });
    ui.run_until_parked();
    let handle = ui.debug_bounds(HANDLE).unwrap();
    assert_eq!(handle.center().x, initial_panel.left());
    let start = point(handle.center().x + px(2.), handle.center().y);
    let outside = point(start.x - px(100.), start.y);

    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(280.));
    ui.read(|app| {
        let panel = panel.read(app);
        assert_eq!(panel.width, px(200.));
        assert_eq!(panel.handle.preview_width(), Some(px(280.)));
    });
    assert_eq!(
        ui.read(App::active_drag_cursor_style),
        Some(CursorStyle::ResizeLeftRight)
    );

    ui.simulate_mouse_move(start, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    assert!(!ui.read(App::has_active_drag));
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(200.));
    ui.read(|app| {
        assert_eq!(panel.read(app).handle.preview_width(), None);
        assert_eq!(
            panel.read(app).changes,
            [(px(280.), false), (px(200.), false), (px(200.), true)]
        );
    });
}

/// Отпускание правой кнопки отбрасывает предпросмотр. Следующий жест работает штатно.
#[gpui::test]
fn releasing_another_mouse_button_cancels_the_preview(cx: &mut TestAppContext) {
    let (panel, ui) = cx.add_window_view(|_, cx| TestPanel {
        handle: PanelResizeHandle::new(cx.focus_handle()),
        resizable: true,
        width: px(200.),
        changes: Vec::new(),
    });
    ui.run_until_parked();
    let start = ui.debug_bounds(HANDLE).unwrap().center();
    let outside = point(start.x - px(20.), start.y);
    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    assert!(ui.read(App::has_active_drag));
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(220.));

    ui.simulate_mouse_down(outside, MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(outside, MouseButton::Right, Modifiers::none());
    assert!(!ui.read(App::has_active_drag));
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(200.));
    ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    ui.read(|app| {
        let panel = panel.read(app);
        assert_eq!(panel.handle.preview_width(), None);
        assert_eq!(panel.changes, [(px(220.), false)]);
    });

    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(220.));
    ui.read(|app| {
        assert_eq!(
            panel.read(app).changes,
            [(px(220.), false), (px(220.), false), (px(220.), true)]
        );
    });
}

/// Потеря активности и Escape прекращают жест на последней показанной ширине.
#[gpui::test]
fn finishes_a_drag_when_the_window_loses_focus_or_escape_is_pressed(cx: &mut TestAppContext) {
    let (panel, ui) = cx.add_window_view(|_, cx| TestPanel {
        handle: PanelResizeHandle::new(cx.focus_handle()),
        resizable: true,
        width: px(200.),
        changes: Vec::new(),
    });
    ui.update(|window, _| window.activate_window());
    ui.run_until_parked();
    assert!(ui.update(|window, _| window.is_window_active()));

    for (moved, loses_focus) in [(px(220.), false), (px(240.), true)] {
        let start = ui.debug_bounds(HANDLE).unwrap().center();
        let outside = point(start.x - px(20.), start.y);
        ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
        assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, moved);
        assert!(ui.read(App::has_active_drag));

        if loses_focus {
            ui.deactivate_window();
        } else {
            ui.simulate_keystrokes("escape");
        }
        assert!(!ui.read(App::has_active_drag));
        ui.read(|app| {
            let panel = panel.read(app);
            assert_eq!(panel.handle.preview_width(), None);
            assert_eq!(panel.width, moved);
            assert_eq!(panel.changes.last(), Some(&(moved, true)));
        });
        ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    }
}

/// После скрытия ручки деактивация окна и отпускание мыши не подтверждают её предпросмотр.
#[gpui::test]
fn hiding_the_handle_cancels_the_preview(cx: &mut TestAppContext) {
    let (panel, ui) = cx.add_window_view(|_, cx| TestPanel {
        handle: PanelResizeHandle::new(cx.focus_handle()),
        resizable: true,
        width: px(200.),
        changes: Vec::new(),
    });
    ui.update(|window, _| window.activate_window());
    ui.run_until_parked();
    let start = ui.debug_bounds(HANDLE).unwrap().center();
    let outside = point(start.x - px(20.), start.y);
    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(220.));

    ui.update(|window, app| {
        panel.update(app, |view, cx| {
            view.handle.cancel(window, cx);
            view.resizable = false;
            cx.notify();
        });
    });
    ui.deactivate_window();
    ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    assert!(!ui.read(App::has_active_drag));

    // Проверяем бывшую позицию ручки вводом. GPUI хранит отладочные границы старого кадра.
    ui.update(|window, _| window.activate_window());
    ui.run_until_parked();
    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    assert!(!ui.read(App::has_active_drag));
    ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    assert_eq!(ui.debug_bounds(PANEL).unwrap().size.width, px(200.));
    ui.read(|app| assert_eq!(panel.read(app).changes, [(px(220.), false)]));
}
