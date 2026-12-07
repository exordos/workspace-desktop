//! Проверяет отозванную правку до того, как экран успел закрыть редактор.

use super::{EditAccess, Editor};
use crate::platform::chat_keys::ProfileChatKeys;
use gpui::{ClipboardItem, EntityInputHandler, TestAppContext};
use std::sync::Arc;
use uuid::Uuid;
use workspace_core::{
    context::{AccountId, OwnerContext, SessionGeneration},
    messenger::encryption::{EncryptionSession, GroupKey, MessageEncryption},
};

/// Удаление исходного ключа сразу закрывает вывод, буфер обмена и системный ввод.
#[gpui::test]
fn whole_encrypted_editor_stops_paint_and_system_input_before_notification(
    cx: &mut TestAppContext,
) {
    let engine = MessageEncryption::new(Arc::new(ProfileChatKeys::temporary()));
    let activation = engine
        .select_session(Some(EncryptionSession {
            owner: OwnerContext {
                account_id: AccountId("test".into()),
                server: "https://workspace.test".into(),
                organization_id: "org".into(),
                project_id: "project".into(),
                user_id: "owner".into(),
            },
            generation: SessionGeneration(1),
            device_id: Uuid::from_u128(42),
        }))
        .unwrap();
    let stream = "10000000-0000-4000-8000-000000000005".parse().unwrap();
    let key = "10000000-0000-4000-8000-000000000080".parse().unwrap();
    engine
        .save_key(&activation, stream, key, &GroupKey::from_bytes([7; 32]))
        .unwrap();
    // Синтетический конверт из локального теста истории.
    let encoded = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM1BE3iAOkrgJ3KRf/RmAQZdeFqucTcLZYqkvZLUm+5hT2YqTPupmbNHVCmw77C/ZSMcN1WTelv3nhrIi1blpcecnNKAV8=";
    let access = Arc::new(
        engine
            .accept(
                engine
                    .prepare(&activation, stream, key)
                    .unwrap()
                    .decrypt(encoded),
            )
            .unwrap(),
    );
    let text = access.with_body(str::to_owned).unwrap();
    let (editor, ui) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(cx);
        editor.show_protected_edit(&text, EditAccess::Whole(access), cx);
        editor
    });
    ui.update(|window, app| {
        window.draw(app).clear();
        editor.update(app, |field, cx| {
            assert!(
                field
                    .layout
                    .as_ref()
                    .is_some_and(|layout| !layout.lines.is_empty())
            );
            let mut adjusted = None;
            assert_eq!(
                field.text_for_range(0..text.encode_utf16().count(), &mut adjusted, window, cx),
                Some(text)
            );
            field.replace_and_mark_text_in_range(Some(0..0), "仮", Some(0..1), window, cx);
            assert!(field.marked_text_range(window, cx).is_some());
        });
    });
    ui.update(|window, app| {
        app.write_to_clipboard(ClipboardItem::new_string("Прежний текст буфера".into()));
        // Редактор остаётся открыт. Только Core уже отозвал исходный допуск.
        engine.remove_key(&activation, stream, key).unwrap();
        editor.update(app, |field, cx| {
            assert!(field.protected_edit.is_some());
            let mut adjusted = None;
            assert_eq!(field.text_for_range(0..1, &mut adjusted, window, cx), None);
            assert!(adjusted.is_none());
            assert!(field.selected_text_range(false, window, cx).is_none());
            assert!(field.marked_text_range(window, cx).is_none());
            let version = field.version();
            field.copy(false, cx);
            field.replace_text_in_range(None, "確定", window, cx);
            field.replace_and_mark_text_in_range(None, "新", Some(0..1), window, cx);
            assert_eq!(field.version(), version);
            assert!(field.layout.is_some(), "Старый кадр ещё хранит геометрию");
        });
        window.refresh();
        window.draw(app).clear();
        assert!(editor.read(app).layout.is_none());
        assert_eq!(
            app.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("Прежний текст буфера")
        );
    });
}
