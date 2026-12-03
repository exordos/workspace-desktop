//! Проверяет наведение и обход оконных кнопок с клавиатуры.

use gpui::{
    ClickEvent, Context, FocusHandle, KeyBinding, KeyUpEvent, Keystroke, Modifiers, Render,
    TestAppContext, VisualTestContext, Window, div, point, prelude::*, px,
};

use crate::gpui_client::{
    NextControl, next_control,
    ui::{Palette, ThemeMode, activate_click},
};

use super::WindowHeader;

/// Тестовая панель хранит число кликов по появляющейся кнопке.
struct HoverControls {
    clicks: usize,          // Число указательных и клавиатурных нажатий.
    button: FocusHandle,    // Фокус оконной кнопки.
    elsewhere: FocusHandle, // Следующая остановка Tab за пределами группы.
}

impl Render for HoverControls {
    /// Показывает одну кнопку в той же постоянной правой зоне, что и оконные контролы.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = cx.entity().downgrade();
        let palette = Palette::for_mode(ThemeMode::Dark);
        div()
            .w(px(240.))
            .h(px(60.))
            .flex()
            .justify_end()
            .on_action(next_control)
            .child(WindowHeader::hover_controls(
                px(48.),
                window,
                cx,
                |visible| {
                    let indicator_width = if visible { 1. } else { 0. };
                    let button = div()
                        .id("hover-test-control")
                        .debug_selector(|| "hover-test-control".into())
                        .size(px(32.))
                        .flex_none()
                        .child(
                            div()
                                .debug_selector(|| "hover-test-visibility".into())
                                .w(px(indicator_width)),
                        );
                    div().child(activate_click(
                        button,
                        Some(&self.button),
                        palette,
                        move |event, _, app| {
                            if visible || matches!(event, ClickEvent::Keyboard(_)) {
                                let _ = target.update(app, |view, _| view.clicks += 1);
                            }
                        },
                    ))
                },
            ))
            .child(div().track_focus(&self.elsewhere.clone().tab_stop(true)))
    }
}

/// Считывает ширину индикатора, который отражает видимость группы в текущем кадре.
fn controls_visible(ui: &mut VisualTestContext) -> bool {
    ui.debug_bounds("hover-test-visibility").unwrap().size.width == px(1.)
}

/// Проверяет, что мышь показывает кнопки только при наведении и не нажимает скрытую кнопку.
#[gpui::test]
fn hidden_window_controls_show_and_receive_click_on_hover(cx: &mut TestAppContext) {
    let (root, ui) = cx.add_window_view(|_, cx| HoverControls {
        clicks: 0,
        button: cx.focus_handle(),
        elsewhere: cx.focus_handle(),
    });
    ui.run_until_parked();
    assert!(!controls_visible(ui));

    let control = ui.debug_bounds("hover-test-control").unwrap();
    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 0));
    assert!(!controls_visible(ui));

    let hover_region = ui.debug_bounds("window-control-hover-region").unwrap();
    assert_eq!(hover_region.size.width, px(48.));
    ui.simulate_mouse_move(point(px(100.), px(30.)), None, Modifiers::none());
    ui.run_until_parked();
    assert!(!controls_visible(ui));
    ui.simulate_mouse_move(hover_region.center(), None, Modifiers::none());
    ui.run_until_parked();
    assert!(controls_visible(ui));

    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 1));
}

/// Проверяет, что Tab показывает кнопку без мыши, а уход указателя не мешает Enter и пробелу.
#[gpui::test]
fn window_controls_stay_visible_and_work_while_focused(cx: &mut TestAppContext) {
    cx.update(|app| app.bind_keys([KeyBinding::new("tab", NextControl, None)]));
    let (root, ui) = cx.add_window_view(|window, cx| {
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere);
        HoverControls {
            clicks: 0,
            button: cx.focus_handle(),
            elsewhere,
        }
    });
    ui.run_until_parked();
    assert!(!controls_visible(ui));

    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    assert!(ui.update(|window, app| root.read(app).button.is_focused(window)));
    assert!(controls_visible(ui));

    let hover_region = ui.debug_bounds("window-control-hover-region").unwrap();
    ui.simulate_mouse_move(hover_region.center(), None, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_mouse_move(point(px(100.), px(30.)), None, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.update(|window, app| root.read(app).button.is_focused(window)));
    assert!(controls_visible(ui));
    for key in ["enter", "space"] {
        ui.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
    }
    ui.read(|app| assert_eq!(root.read(app).clicks, 2));

    ui.simulate_keystrokes("tab");
    ui.run_until_parked();
    assert!(ui.update(|window, app| root.read(app).elsewhere.is_focused(window)));
    assert!(!controls_visible(ui));
    let control = ui.debug_bounds("hover-test-control").unwrap();
    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 2));
}
