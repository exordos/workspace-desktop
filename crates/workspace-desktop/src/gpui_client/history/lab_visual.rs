//! Показывает состояния баблов Windows и macOS на синтетической истории без входа.

use std::{collections::HashMap, sync::Arc};

use gpui::{
    App, AppContext, Application, Bounds, Context, Render, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};
use uuid::Uuid;
use workspace_core::{
    context::{AccountId, OwnerContext, SessionGeneration},
    messenger::encryption::{EncryptionSession, GroupKey, MessageEncryption},
    storage::{
        HistoryEdge, HistoryScope, HistoryWindow, KeyResponseTarget, KeyServicePayload, MessageBody,
    },
};

use crate::{
    gpui_client::ui::{Palette, ThemeMode, WorkspaceAssets},
    platform::chat_keys::ProfileChatKeys,
};

use super::super::{
    encryption::EncryptedPresentation, key_exchange::KeyPermission, viewport::HistoryControls,
};
use super::{Position, Viewport, fixture_rows};

const SCOPE: HistoryScope = HistoryScope {
    stream_id: Uuid::from_u128(0x10000000_0000_4000_8000_000000000005),
    topic_id: Some(Uuid::from_u128(2002)),
};
const OWNER: Uuid = Uuid::from_u128(900);
const REQUEST: Uuid = Uuid::from_u128(6);
const KEY: Uuid = Uuid::from_u128(0x10000000_0000_4000_8000_000000000080);
// Та же синтетическая контрольная строка, которую открывают тесты истории.
const ENVELOPE: &str = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM1BE3iAOkrgJ3KRf/RmAQZdeFqucTcLZYqkvZLUm+5hT2YqTPupmbNHVCmw77C/ZSMcN1WTelv3nhrIi1blpcecnNKAV8=";

/// Окно приёмки реальных компонентов списка с постоянным набором строк.
struct VisualHistory {
    viewport: Viewport,         // Рабочий виртуальный список разговора.
    palette: Palette,           // Режим съёмки задаёт флаг примера.
    _engine: MessageEncryption, // Синтетическая активация живёт до закрытия окна.
}

impl VisualHistory {
    /// Собирает историю с обычным текстом, тремя состояниями E2EE и группой событий.
    fn new(palette: Palette, expanded: bool) -> Self {
        let engine = MessageEncryption::new(Arc::new(ProfileChatKeys::temporary()));
        let activation = engine
            .select_session(Some(EncryptionSession {
                owner: OwnerContext {
                    account_id: AccountId("visual-fixture".into()),
                    server: "https://fixture.invalid".into(),
                    organization_id: "fixture".into(),
                    project_id: "fixture".into(),
                    user_id: OWNER.to_string(),
                },
                generation: SessionGeneration(1),
                device_id: Uuid::from_u128(42),
            }))
            .expect("фикстура выбрала синтетическое устройство");
        engine
            .save_key(
                &activation,
                SCOPE.stream_id,
                KEY,
                &GroupKey::from_bytes([7; 32]),
            )
            .expect("фикстура сохраняет ключ только в памяти");
        let body = engine
            .accept(
                engine
                    .prepare(&activation, SCOPE.stream_id, KEY)
                    .expect("ключ раскрытого бабла доступен")
                    .decrypt(ENVELOPE),
            )
            .expect("синтетический конверт открывается");

        let mut messages = fixture_rows(SCOPE, 1, 11);
        messages[0].body = MessageBody::Markdown("Проверим, как выглядит общая история.".into());
        messages[1].body = MessageBody::Encrypted {
            key_id: KEY,
            ciphertext: ENVELOPE.into(),
        };
        messages[2].body = MessageBody::Encrypted {
            key_id: Uuid::from_u128(81),
            ciphertext: ENVELOPE.into(),
        };
        messages[3].body = MessageBody::Encrypted {
            key_id: KEY,
            ciphertext: "повреждённая тестовая запись".into(),
        };
        let target = KeyResponseTarget {
            key_uuid: KEY,
            request_message_uuid: REQUEST,
            sender_device_id: "fixture-other-device".into(),
            recipient_device_id: "fixture-laptop".into(),
        };
        for (row, payload) in messages[4..9].iter_mut().zip([
            KeyServicePayload::Announced { key_uuid: KEY },
            KeyServicePayload::Request {
                key_uuid: KEY,
                device_id: "fixture-laptop".into(),
                device_name: "Ноутбук".into(),
                public_key: String::new(),
            },
            KeyServicePayload::Grant {
                target: target.clone(),
                content: String::new(),
            },
            KeyServicePayload::Reject(target),
            KeyServicePayload::Announced { key_uuid: KEY },
        ]) {
            row.body = MessageBody::KeyService {
                payload,
                canonical_id: None,
            };
        }
        messages[9].body = MessageBody::Markdown("История снова доступна на ноутбуке.".into());
        messages[10].body = MessageBody::Markdown(
            "Перенос длинного сообщения и времени остаётся в границах бабла при узкой ширине."
                .into(),
        );
        let history = HistoryWindow {
            id: 1,
            scope: SCOPE,
            messages,
            older: HistoryEdge::End,
            newer: HistoryEdge::End,
            needs_refresh: false,
        };
        let mut viewport = Viewport::with_page_ahead(px(0.));
        let position = if expanded {
            Position::Around(REQUEST)
        } else {
            Position::Tail
        };
        viewport.replace(&history, &[], Some(OWNER), position, Uuid::new_v4(), None);
        viewport.apply_encryption([
            (
                Uuid::from_u128(2),
                EncryptedPresentation::Ready(Arc::new(body)),
            ),
            (Uuid::from_u128(4), EncryptedPresentation::Failed),
        ]);
        Self {
            viewport,
            palette,
            _engine: engine,
        }
    }
}

impl Render for VisualHistory {
    /// Использует тот же рендер списка, что и экран разговора.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .bg(self.palette.background)
            .child(self.viewport.render(
                self.palette,
                Some("Собеседник".into()),
                HistoryControls {
                    key_device: Some("fixture-other-device".into()),
                    key_permissions: HashMap::from([(
                        REQUEST,
                        KeyPermission {
                            grant: true,
                            reject: false,
                        },
                    )]),
                    ..Default::default()
                },
                HashMap::new(),
                None,
            ))
    }
}

/// Открывает синтетические баблы, если их явно запросили у примера истории.
pub(super) fn run_from_args() -> bool {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.iter().any(|arg| arg == "--visual") {
        return false;
    }
    let dark = args.iter().any(|arg| arg == "--dark");
    let narrow = args.iter().any(|arg| arg == "--narrow");
    let expanded = args.iter().any(|arg| arg == "--expanded");
    let theme = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let palette = Palette::for_mode(theme);
    let dimensions = size(px(if narrow { 440. } else { 820. }), px(720.));
    Application::new()
        .with_assets(WorkspaceAssets)
        .run(move |cx: &mut App| {
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, dimensions, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Workspace · Приёмка баблов".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| VisualHistory::new(palette, expanded)),
            )
            .expect("не удалось открыть стенд GPUI");
            cx.activate(true);
        });
    true
}
