//! Собирает окно GPUI, запускает обработку его событий и подключает системные адаптеры.
//! Контракты отделяют фоновую работу от состояния окна.

mod activity;
mod avatars;
pub mod calendar;
mod client;
pub mod composer;
pub mod contracts;
pub mod conversation;
#[cfg(target_os = "macos")]
mod deeplink;
mod dictation;
mod emoji_data;
mod i18n;
pub mod mail;
mod message_preview;
#[cfg(target_os = "macos")]
mod notification_audio;
pub mod platform_window;
mod preferences;
mod right_panel;
pub mod runtime;
pub mod shell;
pub mod sidebar;
mod sign_in;
mod stickers;
mod test_profile;
pub mod ui;

pub use i18n::Language;

use std::{cell::Cell, collections::HashMap, io, path::PathBuf, rc::Rc};

use gpui::{App, AppContext, Application, KeyBinding, Window, actions};
use workspace_core::context::AccountId;

use crate::platform::state_directory;
use client::Client;
use composer::Editor;
use contracts::ShellAction;
use platform_window::WindowPlatform;
use runtime::{RuntimeClient, RuntimeEvents, StartupError};
use sidebar::Sidebar;
use sign_in::SignIn;
use ui::{TopBarSection, WorkspaceAssets};

actions!(
    workspace_focus,
    [NextControl, PreviousControl, NextArea, PreviousArea]
);

/// Подписи аккаунтов и выбор первого входа, переданные при запуске.
#[derive(Default)]
pub struct Options {
    pub active: Option<AccountId>, // Предпочитаемый сохранённый вход; None сохраняет обычный выбор.
    pub labels: HashMap<AccountId, String>, // Временные подписи для окна и системных баннеров.
    pub zulip_connect_pilot: bool, // Явное включение подключения Zulip в выделенном тестовом профиле.
}

/// Проверяет доставку ONNX Runtime без запуска окна и загрузки модели.
pub fn check_dictation_runtime() -> io::Result<()> {
    dictation::check_runtime()
}

/// Открывает обычное окно с существующим профилем Workspace.
pub fn run(mut options: Options) -> io::Result<()> {
    options.zulip_connect_pilot = false;
    let profile = state_directory().map_err(|_| io::Error::other(StartupError::Profile))?;
    let runtime_start = if client::updates::UpdateCheck::policy_enabled() {
        RuntimeClient::start_waiting_in(profile.clone())
    } else {
        RuntimeClient::start_in(profile.clone())
    };
    let (runtime, events) = runtime_start.map_err(|_| io::Error::other(StartupError::Worker))?;
    run_in(options, profile, runtime, events)
}

/// Входит тестовым аккаунтом с токенами в памяти и открывает выделенный профиль.
pub fn run_test_profile(zulip_connect_pilot: bool) -> io::Result<()> {
    let login = test_profile::TestLogin::from_environment()?;
    let temporary = (!zulip_connect_pilot)
        .then(|| {
            tempfile::Builder::new()
                .prefix("workspace-agent-")
                .tempdir()
        })
        .transpose()?;
    let profile = match &temporary {
        Some(temporary) => temporary.path().to_path_buf(),
        // Незавершённая попытка подключения нужна и после повторного запуска пилота.
        None => state_directory()?.join("zulip-connect-pilot"),
    };
    let (runtime, events) = RuntimeClient::start_test_profile(profile.clone(), login)?;
    // Ошибки стенда видны в терминале. Окно открывается после успешного входа.
    futures::executor::block_on(runtime.ready()).map_err(io::Error::other)?;
    run_in(
        Options {
            zulip_connect_pilot,
            ..Options::default()
        },
        profile,
        runtime,
        events,
    )
}

/// Подключает один и тот же клиент к уже выбранному профилю и фоновой работе.
fn run_in(
    options: Options,
    profile: PathBuf,
    runtime: RuntimeClient,
    events: RuntimeEvents,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    platform_window::macos::disable_state_restoration();
    let failed = Rc::new(Cell::new(false));
    let startup_failure = Rc::clone(&failed);
    let application = Application::new().with_assets(WorkspaceAssets);
    application.on_reopen(WindowPlatform::show_window);
    #[cfg(target_os = "macos")]
    let pending_urls = Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new()));
    #[cfg(target_os = "macos")]
    {
        let pending = Rc::clone(&pending_urls);
        application.on_open_urls(move |urls| pending.borrow_mut().extend(urls));
    }
    application.run(move |app| {
        bind_keys(app);
        mail::register_fonts(app);
        preferences::Preferences::install(&profile, app);
        if dictation::ui_enabled(app) {
            dictation::install(&profile, app);
        }
        #[cfg(target_os = "macos")]
        bind_native_theme(app);
        composer::install_toolbar_preferences(&profile, app);
        let window_options = WindowPlatform::window_options(&profile, app);
        let window = app.open_window(window_options, |window, app| {
            #[cfg(target_os = "linux")]
            {
                // Wayland и X11 находят значок и ярлык по имени приложения.
                window.set_app_id("com.exordos.workspace-desktop");
                window.set_window_title(platform_window::WINDOW_TITLE);
            }
            platform_window::install_app_icon(window, app);
            refresh_on_appearance(window);
            app.new(|cx| Client::new_with_profile(options, runtime.clone(), profile.clone(), cx))
        });
        let Ok(window) = window else {
            startup_failure.set(true);
            return quit_after_window_failure(app, runtime);
        };
        let Ok(client) = window.update(app, |_, _, cx| cx.entity()) else {
            startup_failure.set(true);
            return quit_after_window_failure(app, runtime);
        };

        let target = client.downgrade();
        #[cfg(target_os = "macos")]
        let tray_target = target.clone();
        #[cfg(target_os = "macos")]
        {
            let pending = Rc::clone(&pending_urls);
            let target = target.clone();
            app.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                    let urls = pending.borrow_mut().drain(..).collect::<Vec<_>>();
                    for url in urls {
                        let _ = target.update(cx, |client, cx| client.receive_system_url(url, cx));
                    }
                }
            })
            .detach();
        }
        #[cfg(target_os = "macos")]
        let update_target = target.clone();
        let _ = window.update(app, |_, window, cx| {
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    WindowPlatform::refresh_notification_permission(cx);
                }
            })
            .detach();
            cx.observe_window_activation(window, |client, window, cx| {
                client.check_idle(window, cx);
            })
            .detach();
        });
        Client::install_settings_input(&client, app);
        #[cfg(target_os = "macos")]
        if let Some(main) = objc2_foundation::MainThreadMarker::new() {
            let (changed, mut changes) = tokio::sync::mpsc::channel(1);
            let observer =
                crate::platform::message_time::TimeZoneObserver::subscribe(main, changed);
            let task = app.spawn(async move |cx| {
                let _observer = observer;
                while changes.recv().await.is_some() {
                    if window.update(cx, |_, window, _| window.refresh()).is_err() {
                        break;
                    }
                }
            });
            client.update(app, |_, cx| {
                cx.on_release(move |_, _| drop(task)).detach();
            });
        }
        app.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
                if window
                    .update(cx, |client, window, cx| client.check_idle(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        if WindowPlatform::install(
            app,
            window.into(),
            &profile,
            runtime.clone(),
            move |click, _, app| {
                let _ = target.update(app, |client, cx| {
                    client.handle_action(ShellAction::NotificationClicked(click), cx);
                });
            },
            #[cfg(target_os = "macos")]
            move |tag, app| {
                let _ = update_target.update(app, |client, cx| {
                    client.update_notification_clicked(tag, cx);
                });
            },
            #[cfg(target_os = "macos")]
            move |section, app| {
                let section = match section {
                    crate::platform::tray::Section::Messenger => TopBarSection::Chats,
                    crate::platform::tray::Section::Calendar => TopBarSection::Calendar,
                    crate::platform::tray::Section::Mail => TopBarSection::Mail,
                };
                let _ = tray_target.update(app, |client, cx| client.open_section(section, cx));
            },
        )
        .is_err()
        {
            startup_failure.set(true);
            return quit_after_window_failure(app, runtime);
        }

        // Передаём первый снимок той же подписке, которая затем обновляет живое окно.
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
        #[cfg(target_os = "windows")]
        {
            // GPUI применит начальный размер и покажет окно после подключения обработчика панели задач.
            if window
                .update(app, |client, window, cx| {
                    if let Some(hwnd) = platform_window::windows_hwnd(window) {
                        client.attach_taskbar_badge(hwnd, cx);
                    }
                    window.activate_window();
                })
                .is_err()
            {
                startup_failure.set(true);
                return quit_after_window_failure(app, runtime);
            }
        }
        app.activate(true);
    });
    if failed.get() {
        Err(io::Error::other("Не удалось открыть окно Workspace"))
    } else {
        Ok(())
    }
}

/// Перерисовывает всё дерево окна после смены системной темы.
fn refresh_on_appearance(window: &Window) {
    // GPUI 0.2.2 обновляет Window::appearance, но дочерние виды ждут перерисовки.
    window
        .observe_window_appearance(|window, _| window.refresh())
        .detach();
}

/// Синхронизирует нативное оформление на старте и при смене выбора или активного входа.
#[cfg(target_os = "macos")]
fn bind_native_theme(app: &mut App) {
    use preferences::Preferences;

    let mut previous = Preferences::read(app).appearance.theme;
    platform_window::macos::set_application_theme(previous);
    let mut pending = None;
    app.observe_global::<Preferences>(move |app| {
        let current = Preferences::read(app).appearance.theme;
        if current != previous {
            previous = current;
            // AppKit может синхронно вызвать обновление окна. К этому моменту
            // GPUI должен закончить запись настроек и отпустить контекст приложения.
            let apply = app.foreground_executor().spawn(async move {
                platform_window::macos::set_application_theme(current);
            });
            drop(pending.replace(apply));
        }
    })
    .detach();
}

/// Регистрирует системный ввод и общий порядок фокуса для всех частей окна.
fn bind_keys(app: &mut App) {
    conversation::Conversation::bind_attachment_keys(app);
    ui::TextInput::bind_keys(app);
    Sidebar::bind_keys(app);
    Editor::bind_keys(app);
    SignIn::bind_keys(app);
    right_panel::RightPanel::bind_keys(app);
    app.bind_keys([
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new("f6", NextArea, None),
        KeyBinding::new("shift-f6", PreviousArea, None),
        KeyBinding::new(
            "escape",
            preferences::shortcuts::CancelRecording,
            Some("WorkspaceHotkeyRecording"),
        ),
    ]);
    ui::TopBar::bind_keys(app);
}

/// Включает общий обход интерактивных элементов на корневом контейнере.
fn next_control(_: &NextControl, window: &mut Window, _: &mut App) {
    window.focus_next();
}

/// Возвращает фокус предыдущему элементу того же окна.
fn previous_control(_: &PreviousControl, window: &mut Window, _: &mut App) {
    window.focus_prev();
}

/// При ошибке окна отключает фоновую работу до выхода, не печатая детали ОС или профиля.
fn quit_after_window_failure(app: &mut App, runtime: RuntimeClient) {
    app.spawn(async move |cx| {
        runtime.shutdown().await;
        let _ = cx.update(|app| app.quit());
    })
    .detach();
}
