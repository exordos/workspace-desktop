//! Открывает отдельную галерею почты с локальными данными и общими ресурсами.

use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use workspace_desktop::gpui_client::{
    Language,
    composer::Editor,
    mail::MailPreview,
    ui::{TopBar, WorkspaceAssets},
};

/// Запускает демонстрационное окно без подключения к аккаунту.
pub fn run() {
    let reference = std::env::args().any(|arg| arg == "--reference");
    let language = if std::env::args().any(|arg| arg == "--en") {
        Language::available()
            .find(|language| language.code() == "en")
            .unwrap_or(Language::Ru)
    } else {
        Language::Ru
    };
    let dark = if std::env::args().any(|arg| arg == "--dark") {
        Some(true)
    } else if std::env::args().any(|arg| arg == "--light") {
        Some(false)
    } else {
        None
    };
    Application::new()
        .with_assets(WorkspaceAssets)
        .run(move |app: &mut App| {
            MailPreview::configure(app, language, dark);
            Editor::bind_keys(app);
            TopBar::bind_keys(app);
            MailPreview::bind_keys(app);
            app.on_window_closed(|app| {
                if app.windows().is_empty() {
                    app.quit();
                }
            })
            .detach();
            let dimensions = if reference {
                size(px(1920.), px(1080.))
            } else {
                size(px(1280.), px(860.))
            };
            let bounds = Bounds::centered(None, dimensions, app);
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(
                            if reference {
                                "Workspace Mail Reference"
                            } else {
                                "Workspace Mail"
                            }
                            .into(),
                        ),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, app| app.new(|cx| MailPreview::new(language, cx)),
            )
            .expect("Не удалось открыть галерею почты");
            app.activate(true);
        });
}
