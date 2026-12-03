//! Проверяет компактную запись, раскрытие текста и сохранение черновика в GPUI.

use super::*;

use crate::gpui_client::preferences::{Preferences, shortcuts::DICTATION_HOLD_SHORTCUT};

/// Открывает тот же композер с включённым интерфейсом для проверки диктовки.
fn start_with_dictation(
    cx: &mut TestAppContext,
) -> (Entity<Conversation>, &mut VisualTestContext, Requests) {
    cx.update(|app| app.set_global(crate::gpui_client::dictation::EnableDictationUi));
    start(cx)
}

/// Скрытая диктовка не перехватывает сохранённую клавишу и жест модификаторов.
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "windows", feature = "gigaam-dictation")
)))]
#[gpui::test]
fn hidden_dictation_leaves_typing_in_the_composer(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        install_ready_dictation_model(profile.path(), app);
        Preferences::install(profile.path(), app);
        Preferences::update(app, |settings| {
            settings
                .hotkeys
                .insert(DICTATION_HOLD_SHORTCUT.id.into(), Some("a".into()));
        })
        .unwrap();
    });

    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.update(|window, _| window.activate_window());
    paste(ui, "Черновик");

    modifiers(
        ui,
        Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::none()
        },
    );
    modifiers(ui, Modifiers::none());
    press_key(ui, "a");
    ui.run_until_parked();

    assert!(ui.debug_bounds("composer-dictation-toggle").is_none());
    assert!(ui.debug_bounds("composer-dictation-waveform").is_none());
    assert!(ui.debug_bounds("conversation-send").is_some());
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    assert_eq!(
        ui.read(|app| composer.read(app).editor().read(app).text().to_owned()),
        "Черновикa"
    );
}

/// Показывает тестовый разговор и общий модальный слой в одном окне.
#[cfg(feature = "gigaam-dictation")]
struct DictationConfirmationWindow {
    conversation: Entity<Conversation>, // Разговор со штатной кнопкой диктовки.
    panel: Entity<RightPanel>,          // Хост настоящего диалога загрузки.
}

#[cfg(feature = "gigaam-dictation")]
impl Render for DictationConfirmationWindow {
    /// Рисует модальный слой поверх разговора, как при обычном запуске приложения.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.conversation.clone())
            .children(RightPanel::modal_frame(&self.panel, window, cx))
    }
}

/// Первое нажатие предлагает выбранную модель, а отмена оставляет профиль без файла.
#[cfg(feature = "gigaam-dictation")]
#[gpui::test]
fn first_click_shows_selected_model_before_download_and_cancel_keeps_it_missing(
    cx: &mut TestAppContext,
) {
    use crate::gpui_client::dictation::{self, ModelStatus};

    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        #[cfg(target_os = "linux")]
        app.set_global(dictation::EnableDictationUi);
        Editor::bind_keys(app);
        crate::gpui_client::ui::TopBar::bind_keys(app);
        RightPanel::bind_keys(app);
        dictation::install(profile.path(), app);
    });
    let mut requests = None;
    let (shell, ui) = cx.add_window_view(|_, cx| {
        let fallback = cx.focus_handle();
        let panel = cx.new(|cx| RightPanel::new(fallback, cx));
        let conversation = cx.new(|cx| {
            let (view, channels) = conversation_with_panel("test-a", 5, Some(panel.clone()), cx);
            requests = Some(channels);
            view
        });
        let address = conversation.read(cx).address.clone();
        let account = AccountSession {
            owner: address.route.owner.clone(),
            generation: address.generation,
        };
        panel.update(cx, |panel, cx| {
            panel.set_context(Some(&account), Some(&address), cx);
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        DictationConfirmationWindow {
            conversation,
            panel,
        }
    });
    let requests = requests.unwrap();
    ui.simulate_resize(size(px(650.), px(530.)));
    ui.run_until_parked();
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    let selected = ui.read(dictation::model_store);
    let expected_details = match selected.display_name() {
        "Whisper Small Q5.1" => "Whisper Small Q5.1 · Примерный размер загрузки: 181 МиБ",
        "GigaAM v4" => "GigaAM v4 · Примерный размер загрузки: 239 МиБ",
        name => panic!("Неизвестная модель: {name}"),
    };
    click(ui, "composer-dictation-toggle");
    assert!(ui.read(|app| shell.read(app).panel.read(app).has_modal()));
    assert!(ui.debug_bounds(expected_details).is_some());
    assert!(ui.debug_bounds("dictation-model-download").is_some());
    assert!(!profile.path().join("models").exists());

    click(ui, "dictation-model-cancel");
    assert!(!ui.read(|app| shell.read(app).panel.read(app).has_modal()));
    assert_eq!(selected.status(), ModelStatus::Missing);
    assert!(!profile.path().join("models").exists());
}

/// Показывает проценты загрузки от нуля до завершения и блокирует повторное действие.
#[gpui::test]
fn model_download_button_shows_determinate_progress_and_ignores_activation(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| crate::gpui_client::dictation::install(profile.path(), app));

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, cx| {
        composer.prepare_dictation_downloading_for_test(0, Some(100), cx);
    });
    ui.run_until_parked();

    let button = ui.debug_bounds("composer-dictation-toggle").unwrap();
    let ring = ui
        .debug_bounds("composer-dictation-download-progress")
        .unwrap();
    assert_eq!(ring.size.width, px(35.));
    assert_eq!(ring.size.height, px(35.));
    assert_eq!(button.size.width, px(40.));
    assert_eq!(
        ring.origin.x + ring.size.width / 2.,
        button.origin.x + button.size.width / 2.
    );
    assert_eq!(
        ring.origin.y + ring.size.height / 2.,
        button.origin.y + button.size.height / 2.
    );
    for (received, expected_percent) in [(42, "42"), (100, "100")] {
        composer.update(ui, |composer, cx| {
            composer.prepare_dictation_downloading_for_test(received, Some(100), cx);
        });
        ui.run_until_parked();
        assert!(
            ui.debug_bounds("composer-dictation-download-progress")
                .is_some(),
            "индикатор должен оставаться видимым при ходе {expected_percent}%"
        );
    }
    assert!(ui.read(|app| composer.read(app).is_dictation_downloading_for_test()));
    click(ui, "composer-dictation-toggle");
    ui.run_until_parked();
    assert!(ui.read(|app| composer.read(app).is_dictation_downloading_for_test()));
    assert!(
        ui.debug_bounds("composer-dictation-download-progress")
            .is_some()
    );
}

/// Для неизвестного размера модель показывает неподвижный общий индикатор без процентов.
#[gpui::test]
fn model_download_without_total_uses_static_progress_when_animations_are_disabled(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| crate::gpui_client::dictation::install(profile.path(), app));

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    ui.update(|_, app| Preferences::set_animations_enabled(app, false).unwrap());
    composer.update(ui, |composer, cx| {
        composer.prepare_dictation_downloading_for_test(25, None, cx);
    });
    ui.run_until_parked();

    assert!(!ui.read(Preferences::animations_enabled));
    assert!(ui.read(|app| composer.read(app).is_dictation_downloading_for_test()));
    let button = ui.debug_bounds("composer-dictation-toggle").unwrap();
    let ring = ui
        .debug_bounds("composer-dictation-download-progress")
        .unwrap();
    assert_eq!(ring.size.width, px(35.));
    assert_eq!(ring.size.height, px(35.));
    assert_eq!(
        ring.origin.x + ring.size.width / 2.,
        button.origin.x + button.size.width / 2.
    );
    assert_eq!(
        ring.origin.y + ring.size.height / 2.,
        button.origin.y + button.size.height / 2.
    );
    click(ui, "composer-dictation-toggle");
    ui.run_until_parked();
    assert!(ui.read(|app| composer.read(app).is_dictation_downloading_for_test()));
    assert!(
        ui.debug_bounds("composer-dictation-download-progress")
            .is_some()
    );
}

/// Раскрывает текущую запись, сохраняет черновик и начинает следующую с компактной строки.
#[gpui::test]
fn live_dictation_expands_without_restarting_and_next_session_is_compact(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| install_ready_dictation_model(profile.path(), app));

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Оставить в черновике. ");
    let idle_field_height = ui
        .debug_bounds("conversation-composer-field")
        .unwrap()
        .size
        .height;
    let idle_composer_height = ui
        .debug_bounds("conversation-composer")
        .unwrap()
        .size
        .height;
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.run_until_parked();

    // Настройка панели инструментов остаётся отдельной от раскрытия диктовки.
    click(ui, "composer-toolbar-toggle");
    assert!(ui.debug_bounds("composer-toolbar").is_some());
    click(ui, "composer-dictation-toggle");
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "запуск fake-записи",
    );

    assert!(ui.debug_bounds("composer-dictation-waveform").is_some());
    assert!(ui.debug_bounds("composer-dictation-expand").is_some());
    assert!(ui.debug_bounds("composer-dictation-transcript").is_none());
    assert_eq!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height,
        idle_field_height,
        "компактная строка сохраняет высоту обычного однострочного поля"
    );
    assert!(draft(&view, ui).starts_with("Оставить в черновике. "));

    // Fake-модель выдаёт промежуточный текст до остановки записи.
    wait_for(
        ui,
        |ui| draft(&view, ui).contains("Тестовая запись"),
        "промежуточный текст",
    );
    let live_draft = draft(&view, ui);
    click(ui, "composer-dictation-expand");
    assert!(ui.debug_bounds("composer-dictation-transcript").is_some());
    assert!(ui.debug_bounds("composer-dictation-waveform").is_some());
    assert!(ui.debug_bounds("composer-dictation-toggle").is_some());
    assert!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height
            > idle_field_height
    );
    assert!(ui.debug_bounds("composer-toolbar").is_some());
    assert_eq!(draft(&view, ui), live_draft, "раскрытие не меняет черновик");
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    assert!(ui.update(|window, app| {
        composer
            .read(app)
            .editor()
            .read(app)
            .focus_handle(app)
            .is_focused(window)
    }));

    // Сворачивание тоже оставляет сессию и её черновик активными.
    click(ui, "composer-dictation-collapse");
    assert!(ui.debug_bounds("composer-dictation-expand").is_some());
    assert!(ui.debug_bounds("composer-dictation-waveform").is_some());
    assert_eq!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height,
        idle_field_height
    );
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    assert_eq!(
        draft(&view, ui),
        live_draft,
        "сворачивание не меняет черновик"
    );
    click(ui, "composer-dictation-expand");
    assert!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height
            > idle_field_height
    );

    // Изменение панели форматирования не закрывает текст записи.
    let toolbar_open_height = ui
        .debug_bounds("conversation-composer")
        .unwrap()
        .size
        .height;
    click(ui, "composer-toolbar-toggle");
    let toolbar_closed_height = ui
        .debug_bounds("conversation-composer")
        .unwrap()
        .size
        .height;
    assert!(toolbar_closed_height < toolbar_open_height);
    assert!(ui.debug_bounds("composer-dictation-transcript").is_some());
    click(ui, "composer-toolbar-toggle");
    assert_eq!(
        ui.debug_bounds("conversation-composer")
            .unwrap()
            .size
            .height,
        toolbar_open_height
    );

    click(ui, "composer-dictation-toggle");
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "остановка записи",
    );
    let final_draft = draft(&view, ui);
    assert!(final_draft.starts_with("Оставить в черновике. "));
    assert!(final_draft.contains("Тестовая запись"));
    assert!(ui.debug_bounds("conversation-send").is_some());
    assert!(
        ui.debug_bounds("conversation-composer")
            .unwrap()
            .size
            .height
            > idle_composer_height,
        "выбранная панель форматирования переживает завершение диктовки"
    );

    // Раскрытое состояние относится только к завершившейся сессии.
    click(ui, "composer-dictation-toggle");
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "запуск следующей fake-записи",
    );
    assert!(ui.debug_bounds("composer-dictation-expand").is_some());
    assert_eq!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height,
        idle_field_height
    );
    ui.update(|window, app| composer.read(app).editor_focus(app).focus(window));
    assert!(ui.update(|window, app| { composer.read(app).editor_focus(app).is_focused(window) }));
    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("conversation-composer-field")
            .unwrap()
            .size
            .height
            > idle_field_height
    );
    assert!(ui.update(|window, app| {
        composer
            .read(app)
            .editor()
            .read(app)
            .focus_handle(app)
            .is_focused(window)
    }));
    click(ui, "composer-dictation-toggle");
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "остановка следующей записи",
    );
}

/// Переключает запись только чистым жестом по умолчанию, если горячие клавиши включены.
#[gpui::test]
fn dictation_toggle_gesture_waits_for_release_and_respects_disabled_hotkeys(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        install_ready_dictation_model(profile.path(), app);
        Preferences::install(profile.path(), app);
        Preferences::update(app, |settings| settings.hotkeys_enabled = false).unwrap();
    });

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.update(|window, _| window.activate_window());
    ui.run_until_parked();
    assert!(ui.update(|window, _| window.is_window_active()));
    click(ui, "workspace-composer-editor");

    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let alt_shift = Modifiers { shift: true, ..alt };
    modifiers(ui, alt);
    modifiers(ui, alt_shift);
    modifiers(ui, Modifiers::none());
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    ui.update(|_, app| {
        Preferences::update(app, |settings| settings.hotkeys_enabled = true).unwrap()
    });

    // Три модификатора не превращаются в более длинную комбинацию.
    let alt_shift_control = Modifiers {
        control: true,
        ..alt_shift
    };
    modifiers(ui, alt);
    modifiers(ui, alt_shift);
    modifiers(ui, alt_shift_control);
    modifiers(ui, Modifiers::none());
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    modifiers(ui, alt);
    modifiers(ui, alt_shift);
    press_key(ui, "alt-shift-left");
    modifiers(ui, alt);
    modifiers(ui, Modifiers::none());
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    // Отпускание первой клавиши пары не начинает запись раньше полного отпускания.
    modifiers(ui, alt);
    modifiers(ui, alt_shift);
    modifiers(ui, alt);
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    modifiers(ui, Modifiers::none());
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "запуск сочетанием по умолчанию",
    );

    modifiers(ui, alt);
    modifiers(ui, alt_shift);
    modifiers(ui, alt);
    modifiers(ui, Modifiers::none());
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "остановка сочетанием по умолчанию",
    );
}

/// Удержание кнопки и переназначенной клавиши завершается их отпусканием.
#[gpui::test]
fn hold_mode_releases_outside_and_custom_key_hold_is_independent(cx: &mut TestAppContext) {
    let clock = cx.executor().clone();
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        install_ready_dictation_model(profile.path(), app);
        Preferences::install(profile.path(), app);
        Preferences::update(app, |settings| {
            settings
                .hotkeys
                .insert(DICTATION_HOLD_SHORTCUT.id.into(), Some("alt-j".into()));
            settings.dictation_button_hold_to_record = true;
        })
        .unwrap();
    });

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.update(|window, _| window.activate_window());
    ui.run_until_parked();
    assert!(ui.update(|window, _| window.is_window_active()));

    let microphone = ui
        .debug_bounds("composer-dictation-toggle")
        .unwrap()
        .center();
    ui.simulate_mouse_down(microphone, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "нажатие кнопки в режиме удержания",
    );
    ui.simulate_mouse_up(
        gpui::point(px(5.), px(5.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание кнопки вне её области",
    );

    click(ui, "workspace-composer-editor");
    press_key(ui, "alt-shift-j");
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    modifiers(ui, Modifiers::alt());
    press_key(ui, "alt-j");
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    ui.simulate_keystrokes("alt-j");
    clock.advance_clock(Duration::from_millis(299));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    clock.advance_clock(Duration::from_millis(1));
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "удержание назначенной клавиши",
    );
    ui.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("alt-j").unwrap(),
        is_held: true,
    });
    ui.run_until_parked();
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    ui.simulate_modifiers_change(Modifiers::none());
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание модификатора до основной клавиши",
    );
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("alt-j").unwrap(),
    });
    ui.run_until_parked();

    ui.simulate_modifiers_change(Modifiers::alt());
    ui.simulate_keystrokes("alt-j");
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "повторное удержание назначенной клавиши",
    );
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("alt-j").unwrap(),
    });
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание основной клавиши до модификатора",
    );
    modifiers(ui, Modifiers::none());

    ui.update(|_, app| {
        Preferences::update(app, |settings| {
            settings.hotkeys.insert(
                DICTATION_HOLD_SHORTCUT.id.into(),
                Some("modifiers:alt".into()),
            );
        })
        .unwrap();
    });
    let alt = Modifiers::alt();
    modifiers(ui, alt);
    modifiers(ui, Modifiers::none());
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));

    modifiers(ui, alt);
    clock.advance_clock(Duration::from_millis(299));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    clock.advance_clock(Duration::from_millis(1));
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "удержание одиночного модификатора",
    );
    modifiers(ui, Modifiers { shift: true, ..alt });
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    modifiers(ui, Modifiers::shift());
    modifiers(ui, Modifiers::none());
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание назначенного модификатора без повторного старта от пары",
    );
}

/// Отличает обычный пробел от удержания и сохраняет порядок печати при быстром наборе.
#[gpui::test]
fn dictation_hold_printable_key_preserves_taps_and_cancels_on_next_character(
    cx: &mut TestAppContext,
) {
    let clock = cx.executor().clone();
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        install_ready_dictation_model(profile.path(), app);
        Preferences::install(profile.path(), app);
        Preferences::update(app, |settings| {
            settings
                .hotkeys
                .insert(DICTATION_HOLD_SHORTCUT.id.into(), Some("space".into()));
        })
        .unwrap();
    });

    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.update(|window, _| window.activate_window());
    click(ui, "workspace-composer-editor");
    paste(ui, "А");

    let space = Keystroke {
        key_char: Some(" ".into()),
        ..Keystroke::parse("space").unwrap()
    };
    ui.simulate_event(KeyDownEvent {
        keystroke: space.clone(),
        is_held: false,
    });
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "А");
    ui.simulate_event(KeyUpEvent {
        keystroke: space.clone(),
    });
    ui.simulate_keystrokes("b");
    assert_eq!(draft(&view, ui), "А b");

    ui.simulate_event(KeyDownEvent {
        keystroke: space.clone(),
        is_held: false,
    });
    ui.simulate_keystrokes("c");
    assert_eq!(draft(&view, ui), "А b c");
    ui.simulate_event(KeyDownEvent {
        keystroke: space.clone(),
        is_held: true,
    });
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    ui.simulate_event(KeyUpEvent {
        keystroke: space.clone(),
    });
    assert_eq!(draft(&view, ui), "А b c");

    ui.simulate_event(KeyDownEvent {
        keystroke: space.clone(),
        is_held: false,
    });
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "удержание пробела запускает запись",
    );
    ui.simulate_event(KeyUpEvent { keystroke: space });
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание пробела завершает запись",
    );
    assert!(draft(&view, ui).starts_with("А b c"));

    ui.update(|_, app| {
        Preferences::update(app, |settings| {
            settings
                .hotkeys
                .insert(DICTATION_HOLD_SHORTCUT.id.into(), Some("j".into()));
        })
        .unwrap();
    });
    click(ui, "workspace-composer-editor");
    ui.simulate_keystrokes("secondary-a");
    let localized = Keystroke {
        key_char: Some("о".into()),
        ..Keystroke::parse("j").unwrap()
    };
    ui.simulate_event(KeyDownEvent {
        keystroke: localized.clone(),
        is_held: false,
    });
    ui.simulate_event(KeyUpEvent {
        keystroke: localized,
    });
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "о", "вводится символ текущей раскладки");
}

/// Запускает запись левым Command и завершает её, пока правый Command ещё удерживается.
#[cfg(target_os = "macos")]
#[gpui::test]
fn dictation_default_left_command_keeps_standard_shortcuts_and_ignores_right(
    cx: &mut TestAppContext,
) {
    use crate::platform::command_keys::CommandKeyState;

    let clock = cx.executor().clone();
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| {
        install_ready_dictation_model(profile.path(), app);
        Preferences::install(profile.path(), app);
    });
    let (view, ui, requests) = start_with_dictation(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.update(|window, _| window.activate_window());
    paste(ui, "текст");

    let change_command = |ui: &mut VisualTestContext, left, right| {
        ui.update(|window, app| {
            composer.update(app, |composer, cx| {
                composer.dictation_command_keys_changed(
                    CommandKeyState { left, right },
                    window,
                    cx,
                );
            });
        });
        modifiers(
            ui,
            Modifiers {
                platform: left || right,
                ..Modifiers::none()
            },
        );
    };

    change_command(ui, false, true);
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    change_command(ui, false, false);

    change_command(ui, true, false);
    press_key(ui, "cmd-a");
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    change_command(ui, false, false);
    ui.simulate_keystrokes("x");
    assert_eq!(draft(&view, ui), "x", "Cmd+A сохранило выделение текста");

    change_command(ui, true, false);
    ui.deactivate_window();
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(300));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    // Локальный монитор не увидел, как пользователь отпустил Command в другом приложении.
    ui.update(|window, _| window.activate_window());
    modifiers(ui, Modifiers::none());

    change_command(ui, true, false);
    clock.advance_clock(Duration::from_millis(299));
    ui.run_until_parked();
    assert!(!ui.read(|app| composer.read(app).is_dictation_active_for_test()));
    clock.advance_clock(Duration::from_millis(1));
    ui.run_until_parked();
    wait_for(
        ui,
        |ui| ui.read(|app| composer.read(app).is_dictation_recording_for_test()),
        "запуск левым Command",
    );
    change_command(ui, true, true);
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    change_command(ui, false, true);
    wait_for(
        ui,
        |ui| !ui.read(|app| composer.read(app).is_dictation_active_for_test()),
        "отпускание левого Command при зажатом правом",
    );
    change_command(ui, false, false);
}

/// Ожидает изменения состояния окна, называя шаг при ошибке.
fn wait_for(
    ui: &mut VisualTestContext,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    step: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(ui) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        ui.run_until_parked();
    }
    assert!(ready(ui), "Не дождались шага: {step}");
}

/// Передаёт синтетическое изменение клавиш и обрабатывает результат в тестовом окне.
fn modifiers(ui: &mut VisualTestContext, state: Modifiers) {
    ui.simulate_modifiers_change(state);
    ui.run_until_parked();
}

/// Передаёт нажим и отпускание клавиши тем же способом, что и обычная кнопка GPUI.
fn press_key(ui: &mut VisualTestContext, key: &str) {
    ui.simulate_keystrokes(key);
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse(key).unwrap(),
    });
    ui.run_until_parked();
}
