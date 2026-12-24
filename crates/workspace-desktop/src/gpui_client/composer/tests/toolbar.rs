//! Проверяет раскрытие и редактирование через рабочее окно разговора.

use super::*;

/// Проверяет размер и положение SVG в раскрытой панели, включая буквенные значки.
#[gpui::test]
fn toolbar_icons_use_centered_square_slots(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    click(ui, "composer-toolbar-toggle");

    for selector in [
        "composer-insert-time-icon",
        "composer-format-link-icon",
        "composer-format-bold-icon",
        "composer-format-italic-icon",
        "composer-format-strike-icon",
        "composer-format-numbered-icon",
        "composer-format-bulleted-icon",
        "composer-format-quote-icon",
        "composer-format-block-icon",
        "composer-format-inline-icon",
        "composer-format-spoiler-icon",
    ] {
        let icon = ui.debug_bounds(selector).unwrap();
        let button = ui.debug_bounds(selector.trim_end_matches("-icon")).unwrap();
        assert_eq!(icon.size, size(px(24.), px(24.)), "{selector}");
        assert_eq!(icon.center(), button.center(), "{selector}");
    }
}

/// Раскрытие сохраняет размеры поля, а форматирование сохраняет Unicode и защищает IME.
#[gpui::test]
fn toolbar_formats_text_without_submitting_or_disturbing_ime(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Отбор 🧩");
    ui.simulate_keystrokes("secondary-a");
    let compact_field = ui.debug_bounds("conversation-composer-field").unwrap();
    let compact_send = ui.debug_bounds("conversation-send").unwrap();
    let compact_toggle = ui.debug_bounds("composer-toolbar-toggle").unwrap();
    let compact_editor = ui.debug_bounds("workspace-composer-editor").unwrap();
    assert_eq!(compact_field.size.height, px(40.));
    assert_eq!(compact_send.size, size(px(40.), px(36.)));
    #[cfg(target_os = "macos")]
    {
        let compact_dictation = ui.debug_bounds("composer-dictation-toggle").unwrap();
        assert!(compact_dictation.left() >= compact_editor.right());
        assert_eq!(compact_dictation.left() - compact_field.right(), px(20.));
    }
    assert_eq!(compact_editor.left() - compact_field.left(), px(48.));
    assert!(compact_toggle.left() < compact_editor.left());
    assert!(
        compact_field.right() - compact_editor.right() <= px(16.),
        "поле должно занимать ширину до правого внутреннего отступа: {compact_field:?}, {compact_editor:?}"
    );
    assert!(ui.debug_bounds("composer-toolbar").is_none());

    click(ui, "composer-toolbar-toggle");
    let composer = ui.debug_bounds("conversation-composer").unwrap();
    let surface = ui.debug_bounds("composer-inner-field-surface").unwrap();
    let toolbar = ui.debug_bounds("composer-toolbar").unwrap();
    let field = ui.debug_bounds("conversation-composer-field").unwrap();
    let send = ui.debug_bounds("conversation-send").unwrap();
    let toggle = ui.debug_bounds("composer-toolbar-toggle").unwrap();
    let editor_bounds = ui.debug_bounds("workspace-composer-editor").unwrap();
    assert_eq!(field.size.height, compact_field.size.height);
    assert_eq!(send.size, compact_send.size);
    assert_eq!(field.top() - composer.top(), px(20.));
    assert_eq!(field.left() - composer.left(), px(20.));
    assert_eq!(surface.top() - composer.top(), px(12.));
    assert_eq!(surface.left() - composer.left(), px(12.));
    assert_eq!(surface.size.height, px(56.));
    assert_eq!(field.top() - surface.top(), px(8.));
    assert_eq!(field.left() - surface.left(), px(8.));
    assert_eq!(composer.right() - send.right(), px(20.));
    assert_eq!(composer.bottom() - toolbar.bottom(), px(12.));
    assert_eq!(send.size, size(px(40.), px(36.)));
    #[cfg(target_os = "macos")]
    {
        let dictation = ui.debug_bounds("composer-dictation-toggle").unwrap();
        assert!(dictation.left() >= editor_bounds.right());
        assert_eq!(dictation.left() - field.right(), px(20.));
        assert_eq!(send.left() - dictation.right(), px(8.));
    }
    assert_eq!(editor_bounds.left() - field.left(), px(20.));
    assert_eq!(toolbar.left(), field.left());
    assert_eq!(toolbar.right(), field.right());
    assert_eq!(toolbar.top() - field.bottom(), px(12.));
    assert_eq!(toolbar.size.height, px(32.));
    assert_eq!(toggle.left() - toolbar.left(), px(8.));
    assert_eq!(toggle.left(), compact_toggle.left());
    assert_eq!(toggle.size, size(px(32.), px(32.)));

    // Вставка времени идёт перед форматированием даже без доступных файлов.
    let commands = [
        "composer-toolbar-toggle",
        "composer-insert-time",
        "composer-format-link",
        "composer-format-bold",
        "composer-format-italic",
        "composer-format-strike",
        "composer-format-numbered",
        "composer-format-bulleted",
        "composer-format-quote",
        "composer-format-block",
        "composer-format-inline",
        "composer-format-spoiler",
    ]
    .map(|selector| ui.debug_bounds(selector).unwrap());
    for command in &commands {
        assert_eq!(command.size, size(px(32.), px(32.)));
        assert_eq!(command.top(), toolbar.top());
    }
    // Внутри группы начертаний кнопки стоят вплотную, разделитель даёт зазор 17 px.
    for (pair, gap) in commands
        .windows(2)
        .zip([8., 17., 0., 0., 0., 17., 8., 17., 8., 8., 8.])
    {
        assert_eq!(pair[1].left() - pair[0].right(), px(gap));
    }
    assert!(commands.last().unwrap().right() <= toolbar.right());
    assert!(ui.debug_bounds("composer-attach-file").is_none());
    assert!(
        ui.debug_bounds("composer-format-encrypted-spoiler")
            .is_none()
    );

    click(ui, "composer-format-bold");
    assert_eq!(draft(&view, ui), "**Отбор 🧩**");
    ui.simulate_keystrokes("shift-enter h");
    assert_eq!(draft(&view, ui), "**Отбор 🧩**\nh");
    let multiline_field = ui.debug_bounds("conversation-composer-field").unwrap();
    let multiline_send = ui.debug_bounds("conversation-send").unwrap();
    assert_eq!(multiline_field.size.height, px(64.));
    assert_eq!(multiline_send.bottom(), multiline_field.bottom());
    assert_eq!(multiline_send.size, compact_send.size);

    ui.simulate_keystrokes("secondary-a");
    click(ui, "composer-format-link");
    ui.simulate_keystrokes("x");
    assert_eq!(draft(&view, ui), "[**Отбор 🧩**\nh](x)");

    paste(ui, "  3. Тест🙂");
    ui.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&view, ui), "  3. Тест🙂\n  4. ");
    ui.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&view, ui), "  3. Тест🙂\n");
    let editor = ui.read(|app| view.read(app).tested_composer().unwrap().read(app).editor());
    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_and_mark_text_in_range(None, "仮", Some(0..1), window, cx);
        });
    });
    ui.run_until_parked();
    click(ui, "composer-format-bold");
    ui.simulate_keystrokes("cmd-i");
    assert_eq!(draft(&view, ui), "  3. Тест🙂\n仮");
    assert!(ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.marked_text_range(window, cx).is_some()
        })
    }));
    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_text_in_range(None, "確定", window, cx);
        });
    });
    ui.run_until_parked();
    click(ui, "composer-toolbar-toggle");
    assert_eq!(
        ui.debug_bounds("conversation-send").unwrap().size,
        size(px(40.), px(36.))
    );
    assert_eq!(draft(&view, ui), "  3. Тест🙂\n確定");
    assert!(requests.save.try_recv().is_err());
}

/// Находит правую команду клавиатурой и не смещает читаемую строку истории.
#[gpui::test]
fn narrow_toolbar_scrolls_focused_actions_and_keeps_reading_anchor(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    ui.simulate_resize(size(px(340.), px(530.)));
    let stream_id = ui.read(|app| view.read(app).address().route.scope.stream_id);
    let messages = (1..=60)
        .map(|index| HistoryMessage {
            starred: None,
            read: None,
            id: Uuid::from_u128(index),
            stream_id,
            topic_id: TOPIC,
            body: MessageBody::Markdown("Синтетическая строка".into()),
            reactions: Vec::new(),
            metadata: HistoryMetadata {
                native_source: None,
                author_id: Some(Uuid::from_u128(900)),
                created_at: HistoryTime::parse("2026-11-17T07:10:30Z").unwrap(),
                updated_at: None,
            },
        })
        .collect();
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        messages,
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.viewport.list().scroll_to(ListOffset {
                item_ix: 8,
                offset_in_item: px(11.),
            });
            cx.notify();
        });
    });
    ui.run_until_parked();
    let y = |ui: &VisualTestContext| {
        ui.read(|app| view.read(app).viewport.y(Uuid::from_u128(9)).unwrap())
    };
    let initial_y = y(ui);
    paste(ui, "один\nдва");
    ui.simulate_keystrokes("secondary-a");
    click(ui, "composer-toolbar-toggle");
    assert_eq!(y(ui), initial_y);
    let viewport = ui.debug_bounds("composer-toolbar").unwrap();
    let offscreen = ui.debug_bounds("composer-format-spoiler").unwrap();
    assert!(offscreen.right() > viewport.right());
    assert_eq!(
        viewport.right(),
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .right()
    );
    let send = ui.debug_bounds("conversation-send").unwrap();
    assert!(send.right() <= px(340.));

    // После поля Tab проходит только видимые кнопки и доходит до последней команды.
    let dictation_tab = usize::from(ui.debug_bounds("composer-dictation-toggle").is_some());
    for _ in 0..(13 + dictation_tab) {
        ui.update(|window, _| window.focus_next());
        ui.run_until_parked();
    }
    let visible = ui.debug_bounds("composer-format-spoiler").unwrap();
    assert!(
        visible.left() >= viewport.left() && visible.right() <= viewport.right(),
        "viewport={viewport:?} visible={visible:?}"
    );
    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "||один\nдва||");
    assert!(requests.save.try_recv().is_err());
    assert_eq!(y(ui), initial_y);

    // После команды фокус вернулся в поле. Дальше Tab доходит до переключателя.
    for _ in 0..(2 + dictation_tab) {
        ui.update(|window, _| window.focus_next());
        ui.run_until_parked();
    }
    click(ui, "composer-toolbar-toggle");
    let field = ui.debug_bounds("conversation-composer-field").unwrap();
    let toggle = ui.debug_bounds("composer-toolbar-toggle").unwrap();
    assert_eq!(field.size.height, px(64.));
    assert_eq!(field.bottom() - toggle.bottom(), px(4.));
    assert_eq!(
        ui.debug_bounds("conversation-send").unwrap().size,
        size(px(40.), px(36.))
    );
    assert_eq!(draft(&view, ui), "||один\nдва||");
    assert_eq!(y(ui), initial_y);
}

/// При сужении уже сфокусированная команда остаётся видимой без повторного Tab.
#[gpui::test]
fn toolbar_keeps_focused_action_visible_after_resize(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Сообщение");
    click(ui, "composer-toolbar-toggle");
    let dictation_tab = usize::from(ui.debug_bounds("composer-dictation-toggle").is_some());
    for _ in 0..(13 + dictation_tab) {
        ui.update(|window, _| window.focus_next());
        ui.run_until_parked();
    }
    let focused = ui.update(|window, app| window.focused(app).unwrap());
    let visible = |ui: &mut VisualTestContext| {
        let viewport = ui.debug_bounds("composer-toolbar").unwrap();
        let action = ui.debug_bounds("composer-format-spoiler").unwrap();
        action.left() >= viewport.left() && action.right() <= viewport.right()
    };
    assert!(visible(ui));
    ui.simulate_resize(size(px(340.), px(530.)));
    ui.run_until_parked();
    assert_eq!(
        ui.debug_bounds("composer-toolbar").unwrap().right(),
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .right(),
    );
    assert!(ui.update(|window, app| window.focused(app).as_ref() == Some(&focused)));
    assert!(visible(ui));
}
