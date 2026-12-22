//! Открывает рабочий список с задержкой страниц и изменяемыми блоками внутри сообщений.

#[path = "lab_visual.rs"]
mod visual;

use std::{collections::HashSet, time::Duration};

use gpui::{
    App, AppContext, Application, Bounds, Context, IntoElement, Pixels, Render, ScrollWheelEvent,
    TitlebarOptions, Window, WindowBounds, WindowOptions, canvas, div, prelude::*, px, size,
};
use uuid::Uuid;
use workspace_core::storage::{HistoryDirection, HistoryEdge, HistoryScope, HistoryWindow};

use crate::gpui_client::ui::{Button, Palette, TextRole, ThemeMode, WorkspaceAssets, label};

use super::{
    history_fixtures::fixture_rows,
    viewport::{PageNeed, Position, Viewport},
};

const HISTORY_SIZE: u128 = 20_000;
const PAGE_SIZE: u128 = 50;
const FIRST: u128 = 201;
const LAST: u128 = 800;
const PAGE_DELAY: Duration = Duration::from_millis(240);
const MAX_AHEAD: Pixels = px(1200.);
const PREVIEW_HEIGHT: Pixels = px(112.);
const SCOPE: HistoryScope = HistoryScope {
    stream_id: Uuid::from_u128(2001),
    topic_id: Some(Uuid::from_u128(2002)),
};

/// Стартовые снимки для повторения догрузки в двух направлениях и заполнения экрана.
#[derive(Clone, Copy)]
enum Scene {
    Older,     // 600 строк, старт в нескольких жестах от старого края.
    Newer,     // Те же строки, старт недалеко от нового края.
    ShortTail, // Намеренно короткое первое окно у подтверждённого хвоста.
}

/// Выбирает сообщение для раскрытия или сворачивания блока внутри бабла.
#[derive(Clone, Copy)]
enum BubbleTarget {
    Above,  // Предыдущее сообщение относительно опоры чтения.
    Anchor, // Сообщение, которое удерживает список при чтении.
    Below,  // Следующее сообщение относительно опоры чтения.
    Last,   // Последнее загруженное сообщение для проверки хвоста.
}

/// Запрос, пока источник имитирует сетевую задержку.
#[derive(Clone, Copy)]
struct Flight {
    id: Uuid,       // Определяет, относится ли ещё ответ к запрошенному окну.
    need: PageNeed, // Направление и запас в момент запроса.
}

/// Стенд связывает рабочий список с локальными страницами истории.
struct HistoryLab {
    viewport: Viewport,                  // Тот же список, который рисует рабочий чат.
    history: HistoryWindow,              // Загруженный участок фикстуры.
    direction: Option<HistoryDirection>, // Последнее направление жеста. До жеста заполняем окно.
    flight: Option<Flight>,              // Единственная страница, которую ждёт открытое окно.
    last_page: Option<Flight>,           // Параметры последней вставки для строки состояния.
    expanded: HashSet<Uuid>,             // Сообщения с раскрытым блоком превью.
}

impl HistoryLab {
    /// Создаёт вид с длинной историей у старого края.
    fn new() -> Self {
        let (history, position) = initial_history(Scene::Older);
        let mut viewport = Viewport::with_page_ahead(MAX_AHEAD);
        viewport.replace(&history, &[], None, position, Uuid::new_v4(), None);
        Self {
            viewport,
            history,
            direction: None,
            flight: None,
            last_page: None,
            expanded: HashSet::new(),
        }
    }

    /// Переоткрывает фиксированную сцену и делает ответ старого запроса неприменимым.
    fn reset(&mut self, scene: Scene, cx: &mut Context<Self>) {
        let (history, position) = initial_history(scene);
        self.history = history;
        self.direction = None;
        self.flight = None;
        self.last_page = None;
        self.expanded.clear();
        self.viewport.clear();
        self.viewport
            .replace(&self.history, &[], None, position, Uuid::new_v4(), None);
        cx.notify();
    }

    /// Находит сообщение относительно опоры по текущему порядку истории.
    fn bubble_id(&self, target: BubbleTarget) -> Option<Uuid> {
        if matches!(target, BubbleTarget::Last) {
            return self.history.messages.last().map(|row| row.id);
        }
        let anchor = self.viewport.saved_anchor()?.id;
        let index = self
            .history
            .messages
            .iter()
            .position(|row| row.id == anchor)?;
        let index = match target {
            BubbleTarget::Above => index.checked_sub(1)?,
            BubbleTarget::Anchor => index,
            BubbleTarget::Below => index + 1,
            BubbleTarget::Last => return None,
        };
        self.history.messages.get(index).map(|row| row.id)
    }

    /// Меняет только блок отрисовки. UUID и снимок сообщений остаются прежними.
    fn toggle_bubble(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.viewport.invalidate_row_height(id);
        cx.notify();
    }

    /// Запоминает направление вертикального жеста. Саму прокрутку обрабатывает список GPUI.
    fn wheel(&mut self, scroll: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = scroll.delta.pixel_delta(px(20.)).y;
        if delta == px(0.) {
            return;
        }
        self.direction = Some(if delta > px(0.) {
            HistoryDirection::Older
        } else {
            HistoryDirection::Newer
        });
        cx.notify();
    }

    /// Запускает предлагаемую списком догрузку после измерения кадра.
    fn request_page(&mut self, cx: &mut Context<Self>) {
        if self.flight.is_some() {
            return;
        }
        let Some(need) = self.viewport.page_need(
            &self.history.older,
            &self.history.newer,
            self.direction,
            MAX_AHEAD,
        ) else {
            return;
        };
        let id = Uuid::new_v4();
        self.flight = Some(Flight { id, need });
        eprintln!(
            "history_lab op_id={id} event=page_requested direction={:?} distance_px={} rows={}",
            need.direction,
            f32::from(need.distance),
            self.history.messages.len(),
        );
        let delay = cx.background_executor().timer(PAGE_DELAY);
        cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |lab, cx| lab.receive_page(id, cx));
        })
        .detach();
        cx.notify();
    }

    /// Добавляет одну страницу к текущей истории и сохраняет опору к моменту ответа.
    fn receive_page(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(flight) = self.flight.filter(|flight| flight.id == id) else {
            return;
        };
        self.flight = None;
        let position = if self.history.newer == HistoryEdge::End && self.viewport.at_tail() {
            Position::Tail
        } else {
            Position::Reading
        };
        extend_history(&mut self.history, flight.need.direction);
        self.viewport
            .replace(&self.history, &[], None, position, id, None);
        self.last_page = Some(flight);
        eprintln!(
            "history_lab op_id={id} event=page_applied direction={:?} rows={}",
            flight.need.direction,
            self.history.messages.len(),
        );
        cx.notify();
    }

    /// Показывает число загруженных строк и расстояние, с которого запрошена последняя страница.
    fn status(&self) -> String {
        let progress = self.flight.or(self.last_page).map_or_else(
            || "Прокрутите историю к ближайшему краю".into(),
            |flight| {
                let phase = if self.flight.is_some() {
                    "Загрузка"
                } else {
                    "Вставлено"
                };
                let side = match flight.need.direction {
                    HistoryDirection::Older => "сверху",
                    HistoryDirection::Newer => "снизу",
                };
                let distance = f32::from(flight.need.distance);
                format!("{phase} {side} · запрос за {distance:.0} px до края")
            },
        );
        format!(
            "{} из {HISTORY_SIZE} · {progress}",
            self.history.messages.len()
        )
    }
}

impl Render for HistoryLab {
    /// Рисует управление и список, затем даёт хосту проверить запрос по готовой геометрии.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_mode(ThemeMode::Light);
        let target = cx.entity().downgrade();
        let expanded = self.expanded.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .child(
                div()
                    .flex_none()
                    .bg(palette.surface)
                    .p_3()
                    .child(div().flex().gap_2().children([
                        scene_button("history-older", "К старому краю", Scene::Older, palette, cx),
                        scene_button("history-newer", "К новому краю", Scene::Newer, palette, cx),
                        scene_button(
                            "history-short",
                            "Короткий хвост",
                            Scene::ShortTail,
                            palette,
                            cx,
                        ),
                    ]))
                    .child(div().flex().flex_wrap().gap_2().mt_2().children([
                        Self::bubble_button(
                            "bubble-above",
                            "Выше опоры",
                            BubbleTarget::Above,
                            palette,
                            cx,
                        ),
                        Self::bubble_button(
                            "bubble-anchor",
                            "Опора",
                            BubbleTarget::Anchor,
                            palette,
                            cx,
                        ),
                        Self::bubble_button(
                            "bubble-below",
                            "Ниже опоры",
                            BubbleTarget::Below,
                            palette,
                            cx,
                        ),
                        Self::bubble_button(
                            "bubble-last",
                            "Последний бабл",
                            BubbleTarget::Last,
                            palette,
                            cx,
                        ),
                    ]))
                    .child(
                        label(palette, TextRole::Body, self.status())
                            .mt_2()
                            .truncate(),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .on_scroll_wheel(cx.listener(Self::wheel))
                    .child(self.viewport.render_standalone(
                        palette,
                        "Собеседник".into(),
                        move |id| {
                            expanded.contains(&id).then(|| {
                                div()
                                    .h(PREVIEW_HEIGHT)
                                    .flex_none()
                                    .p_2()
                                    .rounded(px(8.))
                                    .bg(palette.surface)
                                    .border_1()
                                    .border_color(palette.border)
                                    .child(label(palette, TextRole::Caption, "Превью"))
                                    .into_any_element()
                            })
                        },
                    ))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |_, (), _, app| {
                                let target = target.clone();
                                app.defer(move |app| {
                                    let _ = target.update(app, HistoryLab::request_page);
                                });
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
    }
}

impl HistoryLab {
    /// Направляет нажатие на имеющийся бабл по его месту в списке.
    fn bubble_button(
        id: &'static str,
        text: &'static str,
        bubble: BubbleTarget,
        palette: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let target = cx.entity().downgrade();
        Button::new(id, text)
            .render(palette, None, move |_, app| {
                let _ = target.update(app, |lab, cx| {
                    if let Some(id) = lab.bubble_id(bubble) {
                        lab.toggle_bubble(id, cx);
                    }
                });
            })
            .debug_selector(move || id.to_owned())
    }
}

/// Перезапускает выбранную сцену из шапки стенда.
fn scene_button(
    id: &'static str,
    text: &'static str,
    scene: Scene,
    palette: Palette,
    cx: &Context<HistoryLab>,
) -> impl IntoElement {
    let target = cx.entity().downgrade();
    Button::new(id, text)
        .render(palette, None, move |_, app| {
            let _ = target.update(app, |lab, cx| lab.reset(scene, cx));
        })
        .debug_selector(move || id.to_owned())
}

/// Создаёт начальное окно с маркерами на доступных краях.
fn initial_history(scene: Scene) -> (HistoryWindow, Position) {
    let (start, end, position) = match scene {
        Scene::Older => (FIRST, LAST, Position::Around(Uuid::from_u128(FIRST + 22))),
        Scene::Newer => (FIRST, LAST, Position::Around(Uuid::from_u128(LAST - 26))),
        Scene::ShortTail => (HISTORY_SIZE - 2, HISTORY_SIZE, Position::Tail),
    };
    (
        HistoryWindow {
            id: 1,
            scope: SCOPE,
            messages: fixture_rows(SCOPE, start, end),
            older: HistoryEdge::More(start.to_string()),
            newer: fixture_edge(end, HISTORY_SIZE),
            needs_refresh: false,
        },
        position,
    )
}

/// Выдаёт маркер текущей границы или подтверждённый конец синтетической истории.
fn fixture_edge(message: u128, last: u128) -> HistoryEdge {
    if message == last {
        HistoryEdge::End
    } else {
        HistoryEdge::More(message.to_string())
    }
}

/// Добавляет соседнюю страницу фикстуры без пересоздания уже загруженных сообщений.
fn extend_history(history: &mut HistoryWindow, direction: HistoryDirection) {
    match direction {
        HistoryDirection::Older => {
            let first = history.messages[0].id.as_u128();
            let start = first.saturating_sub(PAGE_SIZE).max(1);
            history
                .messages
                .splice(0..0, fixture_rows(SCOPE, start, first - 1));
            history.older = fixture_edge(start, 1);
        }
        HistoryDirection::Newer => {
            let last = history.messages.last().unwrap().id.as_u128();
            let end = (last + PAGE_SIZE).min(HISTORY_SIZE);
            history.messages.extend(fixture_rows(SCOPE, last + 1, end));
            history.newer = fixture_edge(end, HISTORY_SIZE);
        }
    }
}

/// Открывает выбранную сцену и завершает приложение при закрытии окна.
pub fn run() {
    if std::env::var_os("WORKSPACE_CALL_CARD_PREVIEW").is_some() {
        call_preview();
        return;
    }
    if visual::run_from_args() {
        return;
    }
    Application::new()
        .with_assets(WorkspaceAssets)
        .run(|cx: &mut App| {
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(760.), px(560.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Workspace · Стенд истории".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| HistoryLab::new()),
            )
            .expect("Не удалось открыть стенд истории GPUI");
            cx.activate(true);
        });
}

#[cfg(all(test, feature = "gpui-test"))]
#[path = "lab_tests.rs"]
mod tests;

/// Показывает рабочие карточки звонков на синтетических данных для визуальной проверки.
fn call_preview() {
    use crate::gpui_client::ui::MessageBubble;
    use super::viewport::{call_card, call_card_with_tail};
    use gpui::Render;

    struct Preview;
    impl Render for Preview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::for_mode(ThemeMode::Dark);
            let cards = [(false, false), (true, true)];
            div().size_full().bg(palette.background).p_8().flex().flex_col().gap_6()
                .children(cards.into_iter().map(|(own, ended)| {
                    let bubble = MessageBubble {
                        author: None, body: "".into(), time: Some("16:47".into()), own, delivery: None,
                    };
                    let action = ended.then(|| div().child("Звонок завершён").into_any_element());
                    let card = call_card(palette, &bubble, "Звонок".into(),
                        Some("Команда".into()), action, false);
                    div().w_full().flex().when(own, |row| row.justify_end())
                        .child(div().w(px(353.)).child(call_card_with_tail(card, own, false)))
                }))
        }
    }
    Application::new().with_assets(WorkspaceAssets).run(|cx: &mut App| {
        cx.on_window_closed(|cx| { if cx.windows().is_empty() { cx.quit(); } }).detach();
        let bounds = Bounds::centered(None, size(px(760.), px(340.)), cx);
        cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Workspace · Карточки звонков".into()), ..Default::default() }),
            ..Default::default()
        }, |_, cx| cx.new(|_| Preview)).expect("Не удалось открыть карточки");
        cx.activate(true);
    });
}
