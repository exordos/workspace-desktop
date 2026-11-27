//! Проверяет компактную запись, раскрытие текста и сохранение черновика в GPUI.

use super::*;

/// Раскрывает текущую запись, сохраняет черновик и начинает следующую с компактной строки.
#[gpui::test]
fn live_dictation_expands_without_restarting_and_next_session_is_compact(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let model_path = profile.path().join("models/whisper/ggml-small-q5_1.bin");
    std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&model_path)
        .unwrap()
        .set_len(190_085_487)
        .unwrap();
    cx.update(|app| crate::gpui_client::dictation::install(profile.path(), app));

    let (view, ui, requests) = start(cx);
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
