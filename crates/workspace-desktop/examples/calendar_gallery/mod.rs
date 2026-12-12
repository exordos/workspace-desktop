//! Открывает календарь на фиксированных данных для ручной проверки композиции и состояний.

use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
mod fixture;
use fixture::fixture;
use workspace_desktop::gpui_client::{
    Language,
    calendar::{CalendarIntent, CalendarMode, CalendarView, LoadState},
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
                    let view = app.new(|cx| CalendarView::new(state, cx));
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
