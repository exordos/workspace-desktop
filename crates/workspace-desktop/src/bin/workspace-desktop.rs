//! Разбирает параметры аккаунтов и запускает штатный клиент Workspace Desktop на GPUI.

// На Windows выпуск открывает сразу окно приложения, а dev-сборка пишет журналы в консоль.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

/// Запускает окно с выбранными аккаунтом и подписями или возвращает понятную ошибку.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    use workspace_desktop::gpui_client;

    const USAGE: &str = "Usage: workspace-desktop [--active ACCOUNT_ID] [--label ACCOUNT_ID NAME]… | --test-profile [--zulip-connect-pilot] | --check-dictation-runtime";
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if matches!(arguments.as_slice(), [help] if help == "--help" || help == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if log::set_logger(&DesktopLog).is_ok() {
        let level = if std::env::var_os("WORKSPACE_DESKTOP_DEBUG").is_some_and(|value| value == "1")
        {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        };
        log::set_max_level(level);
    }
    let result = if let Some(zulip_connect_pilot) = test_profile_options(&arguments) {
        gpui_client::run_test_profile(zulip_connect_pilot)
    } else if matches!(arguments.as_slice(), [flag] if flag == "--check-dictation-runtime") {
        gpui_client::check_dictation_runtime()
    } else if let Some(options) = parse_options(&arguments) {
        gpui_client::run(options)
    } else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Разрешает пилот только вместе с явным запуском выделенного тестового профиля.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn test_profile_options(args: &[String]) -> Option<bool> {
    match args {
        [profile] if profile == "--test-profile" => Some(false),
        [profile, pilot] if profile == "--test-profile" && pilot == "--zulip-connect-pilot" => {
            Some(true)
        }
        _ => None,
    }
}

/// Сохраняет параметры выбора и подписей действующего окна Workspace.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn parse_options(mut args: &[String]) -> Option<workspace_desktop::gpui_client::Options> {
    use workspace_core::context::AccountId;

    let mut options = workspace_desktop::gpui_client::Options::default();
    while !args.is_empty() {
        match args {
            [flag, id, rest @ ..] if flag == "--active" => {
                options.active = Some(AccountId(id.clone()));
                args = rest;
            }
            [flag, id, label, rest @ ..] if flag == "--label" => {
                options.labels.insert(AccountId(id.clone()), label.clone());
                args = rest;
            }
            _ => return None,
        }
    }
    Some(options)
}

/// Печатает технические записи GPUI-клиента и захвата микрофона.
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
struct DesktopLog;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
impl log::Log for DesktopLog {
    /// Исключает сетевые библиотеки и сообщения core, которые могут включать ответ сервера.
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        let target = metadata.target();
        target.starts_with("workspace_desktop::gpui_client")
            || target == "workspace_desktop::platform::microphone"
            || target == "workspace_desktop::platform::dock_badge::windows"
    }

    /// Выводит безопасную диагностическую запись рабочего окна.
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("level={} {}", record.level(), record.args());
        }
    }

    /// Журнал пишет сразу и не хранит буфер.
    fn flush(&self) {}
}

/// Сообщает об отсутствии оконного бэкенда на этой ОС.
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("Клиент Workspace Desktop на GPUI запускается на macOS, Windows и Linux");
    std::process::ExitCode::FAILURE
}
#[cfg(all(
    test,
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod tests {
    use super::{parse_options, test_profile_options};

    /// Проверяет, что флаг пилота не принимается при обычном запуске.
    #[test]
    fn zulip_pilot_requires_test_profile() {
        let normal_test = ["--test-profile".to_owned()];
        let pilot = [
            "--test-profile".to_owned(),
            "--zulip-connect-pilot".to_owned(),
        ];
        let standalone = ["--zulip-connect-pilot".to_owned()];

        assert_eq!(test_profile_options(&normal_test), Some(false));
        assert_eq!(test_profile_options(&pilot), Some(true));
        assert_eq!(test_profile_options(&standalone), None);
        assert!(parse_options(&standalone).is_none());
    }
}
