//! Проверяет запись чистых модификаторов и обычного сочетания через окно настроек.

use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};
use workspace_core::context::{AccountId, OwnerContext};

use crate::gpui_client::{
    preferences::{
        Preferences,
        shortcuts::{DICTATION_HOLD_SHORTCUT, DICTATION_SHORTCUT},
    },
    right_panel::RightPanel,
};

use super::*;

/// Подготавливает владельца настроек, пустую панель и окно списка горячих клавиш.
fn start<'a>(
    cx: &'a mut TestAppContext,
    profile: &std::path::Path,
    owner: OwnerContext,
) -> (Entity<Hotkeys>, &'a mut VisualTestContext) {
    cx.update(|app| {
        app.set_global(dictation::EnableDictationUi);
        Preferences::install(profile, app);
        Preferences::select(app, Some(&owner));
        Preferences::update(app, |settings| settings.language = Language::En).unwrap();
    });
    let (view, ui) = cx.add_window_view(|_, cx| {
        let fallback = cx.focus_handle();
        let host = cx.new(|cx| RightPanel::new(fallback, cx));
        Hotkeys::new(host.downgrade(), owner.clone(), false, cx)
    });
    ui.simulate_resize(size(px(900.), px(760.)));
    ui.run_until_parked();
    click(ui, "profile-hotkeys-search");
    ui.simulate_keystrokes("d i c t a t");
    ui.run_until_parked();
    (view, ui)
}

/// Нажимает видимую кнопку обычным событием GPUI.
fn click(ui: &mut VisualTestContext, selector: &'static str) {
    let center = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("На экране нет {selector}"))
        .center();
    ui.simulate_click(center, Modifiers::none());
    ui.run_until_parked();
}

/// Записывает настройку через последовательность обычных событий изменения модификаторов.
#[gpui::test]
fn hotkeys_save_modifier_gesture_and_regular_hold_without_changing_toggle(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let owner = OwnerContext {
        account_id: AccountId("dictation-hotkeys".into()),
        server: "https://workspace.test".into(),
        organization_id: "org".into(),
        project_id: "project".into(),
        user_id: "dictation-hotkeys-user".into(),
    };
    let (view, ui) = start(cx, profile.path(), owner);

    click(ui, "profile-hotkey-composer.dictationToggle");
    assert!(ui.debug_bounds("profile-hotkey-record").is_some());
    let command = Modifiers::command();
    let command_shift = Modifiers {
        shift: true,
        ..command
    };
    let command_shift_control = Modifiers {
        control: true,
        ..command_shift
    };

    // Третий модификатор отменяет попытку; после полного отпускания можно начать заново.
    ui.simulate_modifiers_change(command);
    ui.simulate_modifiers_change(command_shift);
    ui.simulate_modifiers_change(command_shift_control);
    ui.simulate_modifiers_change(Modifiers::none());
    ui.run_until_parked();
    assert!(ui.read(|app| {
        view.read(app)
            .recording
            .as_ref()
            .unwrap()
            .candidate
            .is_none()
    }));

    // Сочетание становится кандидатом после отпускания всей пары, а не первой клавиши.
    ui.simulate_modifiers_change(command);
    ui.simulate_modifiers_change(command_shift);
    ui.simulate_modifiers_change(command);
    ui.run_until_parked();
    assert!(ui.read(|app| {
        view.read(app)
            .recording
            .as_ref()
            .unwrap()
            .candidate
            .is_none()
    }));
    ui.simulate_modifiers_change(Modifiers::none());
    ui.run_until_parked();
    let toggle_binding = "modifiers:shift-platform";
    assert_eq!(
        ui.read(|app| { view.read(app).recording.as_ref().unwrap().candidate.clone() }),
        Some(toggle_binding.into())
    );
    click(ui, "profile-hotkey-save");
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_SHORTCUT.id)
            .cloned()),
        Some(Some(toggle_binding.into()))
    );

    // Чистый жест можно назначить удержанию без изменения отдельного переключателя.
    click(ui, "profile-hotkey-composer.dictationHold");
    let alt = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    let alt_shift = Modifiers { shift: true, ..alt };
    ui.simulate_modifiers_change(alt);
    ui.simulate_modifiers_change(alt_shift);
    ui.simulate_modifiers_change(alt);
    ui.simulate_modifiers_change(Modifiers::none());
    ui.run_until_parked();
    let hold_gesture = "modifiers:alt-shift";
    assert_eq!(
        ui.read(|app| { view.read(app).recording.as_ref().unwrap().candidate.clone() }),
        Some(hold_gesture.into())
    );
    click(ui, "profile-hotkey-save");
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_HOLD_SHORTCUT.id)
            .cloned()),
        Some(Some(hold_gesture.into()))
    );
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_SHORTCUT.id)
            .cloned()),
        Some(Some(toggle_binding.into()))
    );

    // Обычное сочетание удержания тоже сохраняется независимо от настройки переключателя.
    click(ui, "profile-hotkey-composer.dictationHold");
    ui.simulate_keystrokes("alt-j");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("alt-j").unwrap(),
    });
    ui.run_until_parked();
    assert_eq!(
        ui.read(|app| { view.read(app).recording.as_ref().unwrap().candidate.clone() }),
        Some("alt-j".into())
    );
    click(ui, "profile-hotkey-save");
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_HOLD_SHORTCUT.id)
            .cloned()),
        Some(Some("alt-j".into()))
    );
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_SHORTCUT.id)
            .cloned()),
        Some(Some(toggle_binding.into()))
    );

    click(ui, "profile-hotkey-composer.dictationToggle");
    click(ui, "profile-hotkey-disable");
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_SHORTCUT.id)
            .cloned()),
        Some(None)
    );
    assert_eq!(
        ui.read(|app| Preferences::read(app)
            .hotkeys
            .get(DICTATION_HOLD_SHORTCUT.id)
            .cloned()),
        Some(Some("alt-j".into()))
    );
}

/// Сохраняет сторону лишь у чистого жеста одной клавишей Command.
#[cfg(target_os = "macos")]
#[gpui::test]
fn hotkeys_record_one_command_side_and_keep_two_sides_generic(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let owner = OwnerContext {
        account_id: AccountId("sided-dictation-hotkeys".into()),
        server: "https://workspace.test".into(),
        organization_id: "org".into(),
        project_id: "project".into(),
        user_id: "sided-dictation-hotkeys-user".into(),
    };
    let (view, ui) = start(cx, profile.path(), owner);
    click(ui, "profile-hotkey-composer.dictationHold");

    let sides = |ui: &mut VisualTestContext, left, right| {
        ui.update(|window, app| {
            view.update(app, |view, _| {
                view.record_side(CommandKeyState { left, right }, window)
            });
        });
        ui.simulate_modifiers_change(Modifiers {
            platform: left || right,
            ..Modifiers::none()
        });
        ui.run_until_parked();
    };

    sides(ui, true, false);
    sides(ui, true, true);
    sides(ui, false, true);
    sides(ui, false, false);
    assert_eq!(
        ui.read(|app| view.read(app).recording.as_ref().unwrap().candidate.clone()),
        Some("modifiers:platform".into())
    );

    sides(ui, false, true);
    sides(ui, false, false);
    assert_eq!(
        ui.read(|app| view.read(app).recording.as_ref().unwrap().candidate.clone()),
        Some("modifier:right-command".into())
    );
    click(ui, "profile-hotkey-save");
    assert_eq!(
        ui.read(|app| DICTATION_HOLD_SHORTCUT
            .binding(Preferences::read(app))
            .map(str::to_owned)),
        Some("modifier:right-command".into())
    );
}
