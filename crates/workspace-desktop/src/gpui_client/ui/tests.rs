//! Проверяет активацию примитивов и расположение текста в узком окне GPUI.

use gpui::{
    Context, FocusHandle, Modifiers, Render, TestAppContext, Window, div, point, prelude::*, px,
    size,
};

use super::{theme::relative_luminance, *};

gpui::actions!(ui_tests, [NextFocus]);

/// Панель тестирует маршруты событий, которые получает экран.
struct Controls {
    container: FocusHandle, // Начальный фокус панели перед клавишей Tab.
    active: FocusHandle,    // Постоянный фокус доступной кнопки.
    blocked: FocusHandle,   // Недоступный элемент не должен попасть в обход Tab.
    presses: usize,         // Сколько действий получил экран.
    blocked_presses: usize, // Вызовы, которые ошибочно прошли через недоступную кнопку.
    hovered: bool,          // Указатель находится над доступной кнопкой.
}

impl Render for Controls {
    /// Показывает активную и недоступную кнопку в порядке обхода Tab.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_mode(ThemeMode::Dark).with_window_input(window, cx);
        let active_entity = cx.entity().downgrade();
        let blocked_entity = active_entity.clone();
        let mut blocked = Button::new("blocked", "Недоступная");
        blocked.disabled = true;
        div()
            .track_focus(&self.container)
            .size_full()
            .flex()
            .flex_col()
            .items_start()
            .child(track_focus_input(cx))
            .on_action(|_: &NextFocus, window, _| window.focus_next())
            .child(
                blocked
                    .render(palette, Some(&self.blocked), move |_, app| {
                        let _ = blocked_entity.update(app, |view, _| view.blocked_presses += 1);
                    })
                    .debug_selector(|| "blocked-button".into()),
            )
            .child(
                Button::new("active", "Доступная")
                    .render(palette, Some(&self.active), move |_, app| {
                        let _ = active_entity.update(app, |view, _| view.presses += 1);
                    })
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        view.hovered = *hovered;
                        cx.notify();
                    }))
                    .debug_selector(|| "active-button".into()),
            )
    }
}

/// Недоступные кнопки пропускает Tab, а рабочая получает Enter, пробел и клик.
#[gpui::test]
fn buttons_accept_mouse_and_keyboard_only_when_enabled(cx: &mut TestAppContext) {
    cx.update(|app| app.bind_keys([gpui::KeyBinding::new("tab", NextFocus, None)]));
    let (root, ui) = cx.add_window_view(|window, cx| {
        let container = cx.focus_handle();
        window.focus(&container);
        Controls {
            container,
            active: cx.focus_handle(),
            blocked: cx.focus_handle(),
            presses: 0,
            blocked_presses: 0,
            hovered: false,
        }
    });
    ui.run_until_parked();
    assert!(!ui.update(|window, app| Palette::for_window(window, app).keyboard_focus_visible()));
    ui.simulate_keystrokes("tab");
    ui.update(|window, app| {
        assert!(
            root.read(app).active.is_focused(window),
            "Tab должен обойти недоступную кнопку"
        );
        assert!(!root.read(app).blocked.is_focused(window));
        assert!(Palette::for_window(window, app).keyboard_focus_visible());
    });
    // GPUI превращает отпускание Enter и пробела в активацию кнопки.
    for key in ["enter", "space"] {
        ui.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).expect("клавиша активации"),
        });
    }
    let blocked = ui
        .debug_bounds("blocked-button")
        .expect("видна недоступная кнопка");
    let active = ui
        .debug_bounds("active-button")
        .expect("видна доступная кнопка");
    ui.simulate_mouse_move(active.center(), None, Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert!(root.read(app).hovered, "указатель должен войти в кнопку"));
    assert!(ui.update(|window, app| Palette::for_window(window, app).keyboard_focus_visible()));
    ui.simulate_click(active.center(), Modifiers::none());
    ui.update(|window, app| {
        assert!(root.read(app).active.is_focused(window));
        assert!(!Palette::for_window(window, app).keyboard_focus_visible());
    });
    ui.simulate_keystrokes("down");
    ui.update(|window, app| {
        assert!(root.read(app).active.is_focused(window));
        assert!(Palette::for_window(window, app).keyboard_focus_visible());
    });
    ui.simulate_click(blocked.center(), Modifiers::none());
    ui.simulate_mouse_move(point(px(250.), px(150.)), None, Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| {
        let view = root.read(app);
        assert!(!view.hovered, "указатель должен покинуть кнопку");
        assert_eq!(
            view.presses, 3,
            "Enter, пробел и клик должны дать три действия"
        );
        assert_eq!(
            view.blocked_presses, 0,
            "недоступная кнопка не должна вызывать действие"
        );
    });
}

/// Проверяет, что загрузка видна, повторное действие гасится, а отмена идёт отдельно.
#[gpui::test]
fn button_progress_blocks_repeat_and_routes_cancel(cx: &mut TestAppContext) {
    let palette = Palette::for_mode(ThemeMode::Dark);
    assert_eq!(
        super::controls::progress_indicator_color(palette, ButtonAppearance::Neutral, true),
        palette.accent,
        "недоступность не должна приглушать кольцо загрузки"
    );

    struct LoadingActions {
        starts: usize,  // Повторные клики не должны перезапускать действие.
        cancels: usize, // Счётчик отдельного пути отмены.
    }

    impl Render for LoadingActions {
        /// Показывает обычную загруженную кнопку и отдельную отменяемую.
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::for_mode(ThemeMode::Dark);
            let target = cx.entity().downgrade();
            let cancel_target = target.clone();
            let action = Button::new("loading-action", "Загрузка")
                .with_progress(
                    ButtonProgress::Determinate {
                        min: 0.0,
                        max: 100.0,
                        value: 100.0,
                    },
                    false,
                )
                .with_progress_selector("loading-action-ring")
                .render(palette, None, move |_, app| {
                    let _ = target.update(app, |view, _| view.starts += 1);
                })
                .debug_selector(|| "loading-action-button".into());
            let cancel = Button::new("loading-cancel", "Отмена")
                .with_progress(ButtonProgress::Indeterminate, false)
                .with_progress_selector("loading-cancel-ring")
                .render_cancellable(
                    palette,
                    None,
                    |_, _| panic!("отмена не должна повторно запускать действие"),
                    move |_, app| {
                        let _ = cancel_target.update(app, |view, _| view.cancels += 1);
                    },
                )
                .debug_selector(|| "loading-cancel-button".into());
            let invalid = Button::new("invalid-progress", "Неверный диапазон")
                .with_progress(
                    ButtonProgress::Determinate {
                        min: 100.0,
                        max: 0.0,
                        value: 50.0,
                    },
                    false,
                )
                .with_progress_selector("invalid-progress-ring")
                .render(palette, None, |_, _| {});
            div()
                .flex()
                .gap_2()
                .child(action)
                .child(cancel)
                .child(invalid)
        }
    }

    let (root, ui) = cx.add_window_view(|_, _| LoadingActions {
        starts: 0,
        cancels: 0,
    });
    ui.run_until_parked();
    let action_ring = ui.debug_bounds("loading-action-ring").expect("кольцо хода");
    let cancel_ring = ui
        .debug_bounds("loading-cancel-ring")
        .expect("кольцо отменяемой операции");
    assert!(action_ring.size.width > px(0.));
    assert_eq!(action_ring.size.width, px(26.));
    assert!(cancel_ring.size.width > px(0.));
    let percent = ui
        .debug_bounds("loading-action-ring-percent")
        .expect("процент находится в центре кольца");
    assert!(percent.size.width > px(0.));
    assert!(
        percent.size.width <= action_ring.size.width - px(5.),
        "100% должен помещаться во внутренний диаметр кольца"
    );
    assert!(ui.debug_bounds("loading-cancel-ring-percent").is_none());
    assert!(ui.debug_bounds("invalid-progress-ring").is_some());
    assert!(ui.debug_bounds("invalid-progress-ring-percent").is_none());
    let action_button = ui
        .debug_bounds("loading-action-button")
        .expect("кнопка загрузки");
    assert_eq!(action_button.size.height, px(32.));
    assert!(action_ring.size.height <= action_button.size.height);
    let cancel_button = ui
        .debug_bounds("loading-cancel-button")
        .expect("кнопка отмены");
    ui.simulate_click(action_button.center(), Modifiers::none());
    ui.simulate_click(cancel_button.center(), Modifiers::none());
    ui.read(|app| {
        let actions = root.read(app);
        assert_eq!(
            actions.starts, 0,
            "загрузка должна блокировать повторное действие"
        );
        assert_eq!(
            actions.cancels, 1,
            "отдельный обработчик должен отменить загрузку"
        );
    });
}

/// Один и тот же длинный разговор в обеих темах.
struct NarrowRow(ThemeMode); // Палитра тестового окна.

impl Render for NarrowRow {
    /// Рисует разговор, чьи название и превью не помещаются целиком.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w_full().child(
            ChatRow {
                id: "narrow".into(),
                avatar: Avatar::from_initials("ДЧ"),
                title: "Название очень длинного разговора с несколькими словами".into(),
                preview: Some(ChatRowPreview {
                    sender: Some("Собеседник".into()),
                    text: "Очень длинное превью\nсообщения".into(),
                }),
                time: Some("10:13".into()),
                unread: Some((123, BadgeTone::Accent)),
                mention: true,
                selected: true,
                disabled: false,
            }
            .render(Palette::for_mode(self.0), None, |_, _| {})
            .debug_selector(|| "narrow-chat-row".into()),
        )
    }
}

/// Название сжимается раньше счётчиков, поэтому они остаются в пределах окна.
#[gpui::test]
fn chat_title_does_not_displace_metadata_in_narrow_window(cx: &mut TestAppContext) {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let (_, ui) = cx.add_window_view(|_, _| NarrowRow(mode));
        ui.simulate_resize(size(px(184.), px(140.)));
        ui.run_until_parked();
        let row = ui.debug_bounds("narrow-chat-row").expect("строка чата");
        let title = ui.debug_bounds("chat-row-title").expect("название чата");
        let metadata = ui
            .debug_bounds("chat-row-metadata")
            .expect("время и счётчики");
        let avatar = ui.debug_bounds("avatar").expect("аватар строки");
        let unread = ui.debug_bounds("unread-badge").expect("бейдж счётчика");
        let mention = ui.debug_bounds("mention-badge").expect("бейдж упоминания");
        assert!(title.size.width > px(0.), "{mode:?}. {title:?}");
        assert!(
            title.right() < metadata.left(),
            "{mode:?}. {title:?} {metadata:?}"
        );
        assert!(
            metadata.right() <= row.right() && row.right() <= px(184.),
            "{mode:?}. {row:?} {metadata:?}"
        );
        assert_eq!(
            row.size.height,
            px(60.),
            "{mode:?}. длинный текст не должен увеличить высоту: {row:?}"
        );
        assert_eq!(avatar.size, size(px(40.), px(40.)));
        assert_eq!(unread.size.height, px(20.));
        assert!(unread.size.width >= px(20.));
        assert_eq!(mention.size, size(px(20.), px(20.)));
    }
}

/// Не даёт светлому тексту на синем счётчике или приглушённому фону снизить читаемость.
#[test]
fn unread_badges_keep_text_contrast_in_both_themes() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let palette = Palette::for_mode(mode);
        for (foreground, background) in [
            (palette.badge_text, palette.unread),
            (palette.muted_badge_text, palette.unread_muted),
        ] {
            let a = relative_luminance(foreground);
            let b = relative_luminance(background);
            let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(contrast >= 4.5, "{mode:?}: {contrast:.2}:1");
        }
    }
}

/// Проверяет читаемость подписи, статуса и рамки фокуса на рабочих поверхностях.
#[test]
fn status_text_and_focus_keep_contrast_in_both_themes() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let p = Palette::for_mode(mode);
        for (name, foreground, background, minimum) in [
            (
                "подпись выбранной строки",
                p.text_secondary,
                p.card_selected,
                4.5,
            ),
            ("время исходящего", p.message_time, p.message_own, 4.5),
            ("время входящего", p.message_time, p.message, 4.5),
            ("ошибка в редакторе", p.danger, p.surface, 4.5),
            ("рамка поля", p.focus, p.field, 3.),
            ("рамка выбранной строки", p.focus, p.card_selected, 3.),
            ("рамка истории", p.focus, p.background, 3.),
        ] {
            let a = relative_luminance(foreground);
            let b = relative_luminance(background);
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= minimum, "{mode:?}, {name}: {ratio:.2}:1");
        }
    }
}
