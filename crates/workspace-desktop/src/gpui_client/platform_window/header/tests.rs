//! Проверяет раскладку системной полосы, клик без наведения и доступ с клавиатуры.

use gpui::{
    Context, FocusHandle, KeyBinding, KeyUpEvent, Keystroke, Modifiers, Render, TestAppContext,
    Window, deferred, div, point, prelude::*, px, size,
};

use crate::gpui_client::{
    NextControl, next_control,
    ui::{Palette, ThemeMode, activate_click},
};

use super::WindowHeader;

/// Собирает системную полосу с безопасным тестовым действием.
struct TitleBarView {
    clicks: usize,       // Число указательных и клавиатурных нажатий.
    button: FocusHandle, // Фокус кнопки в системной полосе.
    body: FocusHandle,   // Фокус содержимого окна под полосой.
}

impl Render for TitleBarView {
    /// Показывает полосу над содержимым и перекрывающим его слоем приложения.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = cx.entity().downgrade();
        let palette = Palette::for_mode(ThemeMode::Dark);
        let button = div()
            .id("test-window-button")
            .debug_selector(|| "test-window-button".into())
            .w(px(46.))
            .h(px(32.));
        let button = activate_click(button, Some(&self.button), palette, move |_, _, app| {
            let _ = target.update(app, |view, _| view.clicks += 1);
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_action(next_control)
            .child(WindowHeader::row(
                px(32.),
                palette,
                div().debug_selector(|| "test-window-drag-area".into()),
                Some(div().flex_none().child(button)),
            ))
            .child(
                div()
                    .id("test-window-body")
                    .debug_selector(|| "test-window-body".into())
                    .track_focus(&self.body.clone().tab_stop(true))
                    .flex_1(),
            )
            .child(deferred(div().absolute().inset_0().occlude()).with_priority(5))
    }
}

/// Проверяет, что кнопка находится над содержимым и работает сразу, даже с открытым оверлеем.
#[gpui::test]
fn title_bar_reserves_only_control_height_and_accepts_input_without_hover(cx: &mut TestAppContext) {
    cx.update(|app| app.bind_keys([KeyBinding::new("tab", NextControl, None)]));
    let (root, ui) = cx.add_window_view(|window, cx| {
        let body = cx.focus_handle();
        window.focus(&body);
        TitleBarView {
            clicks: 0,
            button: cx.focus_handle(),
            body,
        }
    });
    ui.simulate_resize(size(px(700.), px(600.)));
    ui.simulate_mouse_move(point(px(300.), px(200.)), None, Modifiers::none());
    ui.run_until_parked();

    let bar = ui.debug_bounds("workspace-window-titlebar").unwrap();
    let drag = ui.debug_bounds("test-window-drag-area").unwrap();
    let button = ui.debug_bounds("test-window-button").unwrap();
    let body = ui.debug_bounds("test-window-body").unwrap();
    assert_eq!(bar.size, size(px(700.), px(32.)));
    assert_eq!(body.top(), bar.bottom());
    assert_eq!(button.right(), bar.right());
    assert_eq!(button.top(), bar.top());
    assert_eq!(drag.right(), button.left());

    ui.simulate_click(button.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 1));
    ui.update(|window, app| window.focus(&root.read(app).body));
    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    assert!(ui.update(|window, app| root.read(app).button.is_focused(window)));
    for key in ["enter", "space"] {
        ui.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
    }
    ui.read(|app| assert_eq!(root.read(app).clicks, 3));
}
