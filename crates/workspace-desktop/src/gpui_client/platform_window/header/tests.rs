//! Проверяет, что кнопки заголовка скрыты до наведения, а область наведения остаётся активной.

use gpui::{Context, Modifiers, Render, TestAppContext, Window, div, point, prelude::*, px};

use super::WindowHeader;

/// Тестовая панель хранит число кликов по появляющейся кнопке.
struct HoverControls {
    clicks: usize, // Число кликов, дошедших до кнопки после её показа.
}

impl Render for HoverControls {
    /// Показывает одну кнопку в той же постоянной правой зоне, что и оконные контролы.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = cx.entity().downgrade();
        let control = div()
            .id("hover-test-control")
            .debug_selector(|| "hover-test-control".into())
            .size(px(32.))
            .flex_none()
            .on_click(move |_, _, app| {
                let _ = target.update(app, |view, cx| {
                    view.clicks += 1;
                    cx.notify();
                });
            });
        div()
            .w(px(240.))
            .h(px(60.))
            .flex()
            .justify_end()
            .child(WindowHeader::hover_controls(div().child(control), px(48.)))
    }
}

/// Проверяет, что кнопка недоступна до наведения и принимает клик, пока указатель над группой.
#[gpui::test]
fn hidden_window_controls_show_and_receive_click_on_hover(cx: &mut TestAppContext) {
    let (root, ui) = cx.add_window_view(|_, _| HoverControls { clicks: 0 });
    ui.run_until_parked();
    let control = ui
        .debug_bounds("hover-test-control")
        .expect("скрытый слот должен сохранять раскладку");
    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 0, "скрытая кнопка недоступна"));

    let hover_region = ui
        .debug_bounds("window-control-hover-region")
        .expect("постоянная область наведения должна оставаться видимой");
    ui.simulate_mouse_move(hover_region.center(), None, Modifiers::none());
    ui.run_until_parked();

    let control = ui
        .debug_bounds("hover-test-control")
        .expect("кнопка должна появиться внутри области наведения");
    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 1));

    ui.simulate_mouse_move(point(px(0.), px(0.)), None, Modifiers::none());
    ui.run_until_parked();
    ui.simulate_click(control.center(), Modifiers::none());
    ui.read(|app| assert_eq!(root.read(app).clicks, 1, "кнопка скрывается после ухода"));
}
