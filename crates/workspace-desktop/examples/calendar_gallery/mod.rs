//! Открывает календарь на фиксированных данных для ручной проверки композиции и состояний.

use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
mod fixture;
use fixture::fixture;
use workspace_desktop::gpui_client::{
    Language,
    calendar::{
        CalendarCreateIntent, CalendarEditIntent, CalendarEvent, CalendarIntent, CalendarMode,
        CalendarSource, CalendarView, LoadState,
    },
    mail::MailPreview,
    ui::WorkspaceAssets,
};

/// Запускает отдельное окно календаря без авторизации и сетевых запросов.
pub fn run() {
    let language = if std::env::args().any(|arg| arg == "--en") {
        Language::available()
            .find(|language| language.code() == "en")
            .unwrap_or(Language::Ru)
    } else {
        Language::Ru
    };
    let mode = if std::env::args().any(|arg| arg == "--day") {
        CalendarMode::Day
    } else if std::env::args().any(|arg| arg == "--month") {
        CalendarMode::Month
    } else {
        CalendarMode::Week
    };
    let reference = std::env::args().any(|arg| arg == "--reference");
    let dark = reference || std::env::args().any(|arg| arg == "--dark");
    let state = fixture(mode, language);
    Application::new()
        .with_assets(WorkspaceAssets)
        .run(move |app: &mut App| {
            if dark {
                MailPreview::configure(app, language, Some(true));
            }
            app.on_window_closed(|app| {
                if app.windows().is_empty() {
                    app.quit();
                }
            })
            .detach();
            let size = if reference {
                size(px(1920.), px(1080.))
            } else {
                size(px(1280.), px(700.))
            };
            let bounds = Bounds::centered(None, size, app);
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Workspace Calendar".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, app| {
                    let view = app.new(|cx| {
                        let mut view = CalendarView::new(state, cx);
                        view.set_create_available(!view.state().calendars.is_empty(), cx);
                        view
                    });
                    app.subscribe(&view, |view, intent: &CalendarIntent, app| {
                        view.update(app, |view, cx| {
                            let mut state = view.state().clone();
                            match intent {
                                CalendarIntent::SetDate(date) => state.current_date = *date,
                                CalendarIntent::SetMode(mode) => state.mode = *mode,
                                CalendarIntent::SetCalendarVisibility { id, visible } => {
                                    if let Some(calendar) = state
                                        .calendars
                                        .iter_mut()
                                        .find(|calendar| calendar.id == *id)
                                    {
                                        calendar.visible = *visible;
                                    }
                                }
                                CalendarIntent::OpenEvent(id)
                                | CalendarIntent::RetryDetails(id) => {
                                    state.selected_event = Some(*id);
                                    state.details =
                                        state.events.iter().find(|event| event.id == *id).cloned();
                                    state.details_load = if state.details.is_some() {
                                        LoadState::Ready
                                    } else {
                                        LoadState::Error("Событие отсутствует в фикстурах".into())
                                    };
                                }
                                CalendarIntent::Create(CalendarCreateIntent::Submit {
                                    title,
                                    starts_at,
                                    ends_at,
                                }) => {
                                    if let Some(calendar) = state.calendars.first_mut() {
                                        calendar.visible = true;
                                        state.events.push(CalendarEvent {
                                            id: uuid::Uuid::new_v4(),
                                            calendar_id: calendar.id,
                                            title: title.clone(),
                                            starts_at: *starts_at,
                                            ends_at: *ends_at,
                                            description: None,
                                            location: None,
                                        });
                                        state.current_date = starts_at.date();
                                    }
                                    view.finish_create(cx);
                                }
                                CalendarIntent::Edit(CalendarEditIntent::Calendar(name)) => {
                                    let id = uuid::Uuid::new_v4();
                                    state.calendars.push(CalendarSource {
                                        id,
                                        name: name.clone(),
                                        color: 0x5478ab,
                                        visible: true,
                                        writable: true,
                                    });
                                    view.finish_editor(true, cx);
                                }
                                CalendarIntent::Edit(CalendarEditIntent::Event {
                                    id,
                                    calendar_id,
                                    title,
                                    start,
                                    end,
                                }) => {
                                    if let Some(event) =
                                        state.events.iter_mut().find(|event| event.id == *id)
                                    {
                                        if let Some(calendar_id) = calendar_id {
                                            event.calendar_id = *calendar_id;
                                        }
                                        if let Some(title) = title {
                                            event.title = title.clone();
                                        }
                                        if let Some(start) = start {
                                            event.starts_at = *start;
                                        }
                                        if let Some(end) = end {
                                            event.ends_at = *end;
                                        }
                                        if state.selected_event == Some(*id) {
                                            state.details = Some(event.clone());
                                        }
                                    }
                                    view.finish_editor(true, cx);
                                }
                                CalendarIntent::Create(CalendarCreateIntent::Retry) => {}
                                CalendarIntent::CloseDetails => {
                                    state.selected_event = None;
                                    state.details = None;
                                }
                                CalendarIntent::RetrySchedule { .. } => {
                                    state.load = LoadState::Ready
                                }
                            }
                            view.set_state(state, cx);
                        });
                    })
                    .detach();
                    view
                },
            )
            .expect("не удалось открыть галерею календаря");
            app.activate(true);
        });
}
