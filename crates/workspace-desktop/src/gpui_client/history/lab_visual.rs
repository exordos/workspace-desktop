//! Показывает состояния баблов Windows и macOS на синтетической истории без входа.

use std::{collections::HashMap, sync::Arc};

use gpui::{
    App, AppContext, Application, Bounds, Context, Render, RenderImage, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use image::{Frame as ImageFrame, Rgba, RgbaImage};
use uuid::Uuid;
use workspace_core::{
    context::{AccountId, OwnerContext, SessionGeneration},
    messenger::encryption::{EncryptionSession, GroupKey, MessageEncryption},
    storage::{
        HistoryEdge, HistoryScope, HistoryWindow, KeyResponseTarget, KeyServicePayload,
        MessageBody, OutboxEntry,
    },
};

use crate::{
    gpui_client::ui::{Button, Palette, ThemeMode, WorkspaceAssets},
    platform::chat_keys::ProfileChatKeys,
};

use super::super::reactions::ReactionControls;
use super::super::{
    attachments::{AttachmentKey, Cards},
    encryption::EncryptedPresentation,
    key_exchange::KeyPermission,
    viewport::HistoryControls,
};
use super::{Position, Viewport, fixture_rows};

#[path = "bubble_fixtures.rs"]
mod bubble_fixtures;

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
    bubbles: bool,              // Показывает подборку случаев раскладки вместо демонстрации E2EE.
    cards: Option<Cards>,       // Локальные пиксели production карточек для подборки баблов.
    fixture_reactions: Option<ReactionControls>, // Снимок серверных реакций для баблов без Core.
    history: Option<HistoryWindow>, // Исходный набор для перехода к выбранному случаю.
    outbox: Vec<OutboxEntry>,   // Состояния отправки из локальных фикстур.
    selected_case: usize,       // Текущий адрес в упорядоченном каталоге случаев.
}

impl VisualHistory {
    /// Собирает историю с обычным текстом, тремя состояниями E2EE и группой событий.
    fn new(
        palette: Palette,
        expanded: bool,
        bubbles: bool,
        case_name: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Self {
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

        let mut messages = if bubbles {
            bubble_fixtures::messages()
        } else {
            fixture_rows(SCOPE, 1, 11)
        };
        if bubbles {
            let history = HistoryWindow {
                id: 2,
                scope: SCOPE,
                messages,
                older: HistoryEdge::Unchecked,
                newer: HistoryEdge::End,
                needs_refresh: false,
            };
            let fixture_reactions = Some(ReactionControls::visual_fixture(&history.messages));
            let outbox = bubble_fixtures::outbox();
            let mut viewport = Viewport::with_page_ahead(px(0.));
            let selected_case = case_name
                .and_then(|name| {
                    bubble_fixtures::CASE_IDS
                        .iter()
                        .position(|(candidate, _)| *candidate == name)
                })
                .unwrap_or(0);
            let initial_id = bubble_fixtures::CASE_IDS.get(selected_case).map_or_else(
                || history.messages.first().map(|row| row.id),
                |(_, id)| Some(Uuid::from_u128(*id)),
            );
            let position = initial_id.map_or(Position::Tail, Position::Around);
            let op_id = Uuid::new_v4();
            viewport.replace(&history, &outbox, Some(OWNER), position, op_id, None);
            if let Some(id) = initial_id {
                viewport.center_message(id, op_id);
            }
            let cards = Some(Cards::visual_fixture(visual_media_seeds(), cx));
            return Self {
                viewport,
                palette,
                _engine: engine,
                bubbles,
                cards,
                fixture_reactions,
                history: Some(history),
                outbox,
                selected_case,
            };
        }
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
            bubbles,
            cards: None,
            fixture_reactions: None,
            history: None,
            outbox: Vec::new(),
            selected_case: 0,
        }
    }

    /// Перемещает список к выбранному случаю без изменения его тела.
    fn jump(&mut self, selected_case: usize, cx: &mut Context<Self>) {
        let Some((_, raw_id)) = bubble_fixtures::CASE_IDS.get(selected_case) else {
            return;
        };
        if let Some(history) = &self.history {
            let id = Uuid::from_u128(*raw_id);
            let op_id = Uuid::new_v4();
            self.viewport.replace(
                history,
                &self.outbox,
                Some(OWNER),
                Position::Around(id),
                op_id,
                None,
            );
            self.viewport.center_message(id, op_id);
            self.selected_case = selected_case;
            cx.notify();
        }
    }
}

impl Render for VisualHistory {
    /// Использует тот же рендер списка, что и экран разговора.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_width = f32::from(window.bounds().size.width);
        let target = cx.entity().downgrade();
        let case_count = bubble_fixtures::CASE_IDS.len();
        let previous_case = self.selected_case.saturating_sub(1);
        let next_case = (self.selected_case + 1).min(case_count.saturating_sub(1));
        let current_case = bubble_fixtures::CASE_IDS
            .get(self.selected_case)
            .map_or("нет случаев", |(name, _)| *name);
        div()
            .size_full()
            .flex()
            .when(self.bubbles, |view| view.flex_col())
            .bg(self.palette.background)
            .when(self.bubbles, |view| {
                view.child(
                    div()
                        .flex_none()
                        .p_2()
                        .bg(self.palette.surface)
                        .child(crate::gpui_client::ui::label(
                            self.palette,
                            crate::gpui_client::ui::TextRole::Caption,
                            format!(
                                "Матрица баблов · ширина окна {:.0} px · {current_case} ({}/{case_count})",
                                viewport_width,
                                self.selected_case + 1,
                            ),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .child(Button::new("case-prev", "‹ Предыдущий").render(
                                    self.palette,
                                    None,
                                    {
                                        let target = target.clone();
                                        move |_, app| {
                                            let _ = target.update(app, |view, cx| view.jump(previous_case, cx));
                                        }
                                    },
                                ))
                                .child(Button::new("case-next", "Следующий ›").render(
                                    self.palette,
                                    None,
                                    move |_, app| {
                                        let _ = target.update(app, |view, cx| view.jump(next_case, cx));
                                    },
                                ))
                                .children(["text-", "quote-", "forward-", "reactions-", "image-", "video-", "outbox-"]
                                    .into_iter()
                                    .filter_map(|prefix| {
                                        let index = bubble_fixtures::CASE_IDS.iter().position(|(name, _)| name.starts_with(prefix))?;
                                        let target = cx.entity().downgrade();
                                Some(Button::new(("case-family", index), prefix.trim_end_matches('-')).render(
                                            self.palette,
                                            None,
                                            move |_, app| {
                                                let _ = target.update(app, |view, cx| view.jump(index, cx));
                                            },
                                        ))
                                    })),
                        ),
                )
            })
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
                    reactions: self.fixture_reactions.clone(),
                    ..Default::default()
                },
                HashMap::new(),
                self.cards.clone(),
            ))
    }
}

/// Открывает синтетические баблы, если их явно запросили у примера истории.
pub(super) fn run_from_args() -> bool {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let bubbles = args.iter().any(|arg| arg == "--bubbles");
    if !bubbles && !args.iter().any(|arg| arg == "--visual") {
        return false;
    }
    let dark = args.iter().any(|arg| arg == "--dark");
    let width = args
        .windows(2)
        .find(|pair| pair[0] == "--width")
        .and_then(|pair| pair[1].parse::<f32>().ok())
        .filter(|width| width.is_finite() && (240.0..=8192.0).contains(width))
        .or_else(|| args.iter().any(|arg| arg == "--narrow").then_some(440.))
        .unwrap_or(820.);
    let expanded = args.iter().any(|arg| arg == "--expanded");
    let case_name = args
        .windows(2)
        .find(|pair| pair[0] == "--case")
        .map(|pair| pair[1].clone());
    let theme = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let palette = Palette::for_mode(theme);
    let dimensions = size(px(width), px(720.));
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
                        title: Some(if bubbles {
                            "Workspace · Матрица баблов".into()
                        } else {
                            "Workspace · Приёмка баблов".into()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        VisualHistory::new(palette, expanded, bubbles, case_name.as_deref(), cx)
                    })
                },
            )
            .expect("не удалось открыть стенд GPUI");
            cx.activate(true);
        });
    true
}

/// Даёт карточкам предсказуемые пиксели для всех локальных фото и видео.
fn visual_media_seeds() -> Vec<(
    AttachmentKey,
    workspace_core::storage::media::MediaKind,
    f32,
    std::sync::Arc<RenderImage>,
)> {
    bubble_fixtures::messages()
        .into_iter()
        .flat_map(|message| {
            let Some(markdown) = message.body.markdown() else {
                return Vec::new();
            };
            workspace_core::messenger::references::media_references(markdown)
                .into_iter()
                .enumerate()
                .filter(|(_, reference)| {
                    matches!(
                        reference.kind,
                        workspace_core::storage::media::MediaKind::Image
                            | workspace_core::storage::media::MediaKind::Video
                    )
                })
                .map(|(position, reference)| {
                    let ratio = reference
                        .metadata
                        .width
                        .zip(reference.metadata.height)
                        .filter(|(width, height)| *width > 0 && *height > 0)
                        .map_or(1.5, |(width, height)| width as f32 / height as f32);
                    // Держим ширину узора постоянной, а высоту подбираем по метаданным,
                    // чтобы портретные fixture не выглядели как широкое фото с пустыми полями.
                    let pixel_width = 240_u32;
                    let pixel_height = (pixel_width as f32 / ratio)
                        .round()
                        .clamp(48.0, 960.0) as u32;
                    let mut pixels = RgbaImage::new(pixel_width, pixel_height);
                    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
                        // Координаты рисунка заданы долями кадра, поэтому сюжет не меняется
                        // при переходе от широкого фото к высокому портрету.
                        let frame_height = pixel_height as f32;
                        let wave = ((x as f32 / pixel_width as f32 * std::f32::consts::TAU)
                            .sin()
                            * frame_height
                            * 0.075) as i32;
                        let horizon = (frame_height * 0.59) as i32 + wave;
                        let sun_dx = x as i32 - (pixel_width as f32 * 0.76) as i32;
                        let sun_dy = y as i32 - (frame_height * 0.21) as i32;
                        let sun_radius = (pixel_width as f32 * 0.075) as i32;
                        let color = if sun_dx * sun_dx + sun_dy * sun_dy < sun_radius * sun_radius {
                            [255, 207, 111, 255]
                        } else if y as i32 > horizon + (frame_height * 0.1) as i32 {
                            [52, 117, 91, 255]
                        } else if y as i32 > horizon {
                            [84, 150, 104, 255]
                        } else {
                            let shade = ((y as f32 / frame_height * 40.0) as u8).min(40);
                            [96 + shade, 166 + shade, 221, 255]
                        };
                        *pixel = Rgba([color[2], color[1], color[0], color[3]]);
                    }
                    let image =
                        std::sync::Arc::new(RenderImage::new(vec![ImageFrame::new(pixels)]));
                    (
                        AttachmentKey {
                            message: message.id,
                            file: reference.file_id,
                            position,
                        },
                        reference.kind,
                        ratio,
                        image,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
