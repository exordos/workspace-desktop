//! Проверяет наведение, нажатие и фокус в выпадающем списке уведомлений.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{Modifiers, MouseExitEvent, TestAppContext, VisualTestContext, point, px, size};

use super::{Icon, Palette, TopBar, TopBarNotification, TopBarNotificationAction, bind_menu_keys};

const TRIGGER: &str = "workspace-notifications-trigger";
const POPOVER: &str = "workspace-notifications-popover";

/// Даёт действие для проверки колокольчика и взаимодействия со списком.
fn notification() -> TopBarNotification {
    TopBarNotification {
        id: "preview".into(),
        icon: Icon::Bell,
        title: "Уведомление".into(),
        description: "Действие доступно при наведении".into(),
        action_label: "Открыть".into(),
        action_disabled: false,
    }
}

/// Рисует кадр после изменения состояния и возвращает видимость выпадающей панели.
fn popover_is_visible(ui: &mut VisualTestContext) -> bool {
    ui.update(|window, app| window.draw(app).clear());
    ui.debug_bounds(POPOVER).is_some()
}

/// Указатель успевает перейти через зазор к действию. После ухода список закрывается.
#[gpui::test]
fn notification_preview_stays_open_across_the_gap_and_accepts_actions(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let (bar, ui) = cx.add_window_view(|window, cx| {
        let mut bar = TopBar::new(cx);
        bar.set_notifications(vec![notification()], window, cx);
        bar
    });
    let actions = Rc::new(Cell::new(0));
    ui.update(|_, app| {
        let actions = actions.clone();
        app.subscribe(&bar, move |_, _: &TopBarNotificationAction, _| {
            actions.set(actions.get() + 1);
        })
        .detach();
    });
    ui.simulate_resize(size(px(800.), px(600.)));
    let trigger = ui.debug_bounds(TRIGGER).expect("кнопка колокольчика");
    assert_eq!(trigger.size, size(px(36.), px(36.)));
    let focus_before = ui.update(|window, app| window.focused(app));

    ui.simulate_mouse_move(trigger.center(), None, Modifiers::none());
    ui.run_until_parked();
    let popover = ui.debug_bounds(POPOVER).expect("открыт предпросмотр");
    assert!(ui.update(|window, app| window.focused(app)) == focus_before);
    ui.simulate_mouse_move(
        point(trigger.center().x, (trigger.bottom() + popover.top()) / 2.),
        None,
        Modifiers::none(),
    );
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(250));
    assert!(popover_is_visible(ui));

    let action = ui
        .debug_bounds("workspace-notification-action-preview")
        .expect("действие в предпросмотре");
    ui.simulate_mouse_move(action.center(), None, Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(500));
    ui.simulate_click(action.center(), Modifiers::none());
    assert_eq!(actions.get(), 1);

    ui.simulate_mouse_move(point(px(400.), px(500.)), None, Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(351));
    ui.run_until_parked();
    assert!(!ui.read(|app| bar.read(app).notifications_menu.is_open()));

    ui.simulate_mouse_move(trigger.center(), None, Modifiers::none());
    assert!(ui.read(|app| bar.read(app).notifications_menu.is_open()));
    assert!(popover_is_visible(ui));
    ui.simulate_event(MouseExitEvent {
        position: point(px(810.), trigger.center().y),
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
    clock.advance_clock(Duration::from_millis(351));
    ui.run_until_parked();
    assert!(!ui.read(|app| bar.read(app).notifications_menu.is_open()));
}

/// Клик из предпросмотра закрепляет список. Escape возвращает фокус колокольчику.
#[gpui::test]
fn notification_preview_can_be_pinned_and_dismissed(cx: &mut TestAppContext) {
    cx.update(bind_menu_keys);
    let clock = cx.executor();
    let (bar, ui) = cx.add_window_view(|_, cx| TopBar::new(cx));
    ui.simulate_resize(size(px(800.), px(600.)));
    assert!(ui.debug_bounds(TRIGGER).is_none());
    ui.update(|window, app| {
        bar.update(app, |bar, cx| {
            bar.set_notifications(vec![notification()], window, cx);
        });
        window.draw(app).clear();
    });
    let trigger = ui.debug_bounds(TRIGGER).expect("кнопка колокольчика");
    ui.simulate_mouse_move(trigger.center(), None, Modifiers::none());
    ui.run_until_parked();
    assert!(popover_is_visible(ui));

    ui.simulate_click(trigger.center(), Modifiers::none());
    let outside = point(px(400.), px(500.));
    ui.simulate_mouse_move(outside, None, Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(500));
    ui.run_until_parked();
    assert!(popover_is_visible(ui));
    assert!(ui.update(|window, app| bar.read(app).menu_focus.is_focused(window)));

    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(!ui.read(|app| bar.read(app).notifications_menu.is_open()));
    assert!(ui.update(|window, app| bar.read(app).notifications_focus.is_focused(window)));

    ui.simulate_click(trigger.center(), Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| bar.read(app).notifications_menu.is_pinned()));
    assert!(popover_is_visible(ui));
    ui.simulate_click(outside, Modifiers::none());
    ui.run_until_parked();
    assert!(!ui.read(|app| bar.read(app).notifications_menu.is_open()));

    ui.simulate_click(trigger.center(), Modifiers::none());
    ui.update(|window, app| {
        let palette = Palette::for_window(window, app);
        bar.update(app, |bar, cx| {
            assert!(bar.notifications_menu.is_pinned());
            bar.set_notifications(Vec::new(), window, cx);
            assert!(bar.notifications_trigger(palette, cx).is_none());
            assert!(!bar.notifications_menu.is_open());
        });
        assert!(window.focused(app).is_none());
    });
}
