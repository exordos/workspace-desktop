//! Проверяет стабильные выпуски GitHub для установленной сборки и показывает предложение скачать пакет.

use std::{io::Read, time::Duration};

use gpui::{Context, Div, Entity, FocusHandle, Task, div, prelude::*};
use semver::Version;
use serde::Deserialize;

use crate::gpui_client::{
    i18n::Language,
    ui::{Button, ButtonAppearance, Palette, TextRole, label},
};

const LATEST_URL: &str = "https://api.github.com/repos/exordos/workspace-desktop/releases/latest";
const DOWNLOAD_ROOT: &str = "https://github.com/exordos/workspace-desktop/releases/download";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Снимок проверки, общий для уведомления и страницы «О приложении».
pub(super) enum Status {
    Unsupported,       // Локальная сборка или платформа без релизного пакета.
    Idle,              // Запрос ещё не начался.
    Checking,          // Выполняется запрос к GitHub.
    Current,           // Для этой версии и платформы нет более свежего пакета.
    Available(Update), // У более свежего стабильного выпуска есть нужный пакет.
    Failed,            // Запрос или разбор метаданных завершился ошибкой.
}

/// Пакет нового выпуска, который можно открыть в браузере.
pub(super) struct Update {
    tag: String,            // Тег выпуска с префиксом v для отображения.
    pub(super) url: String, // Прямая ссылка на пакет текущей платформы.
}

impl Status {
    /// Переводит состояние проверки на языке текущего окна.
    pub(super) fn description(&self, language: Language) -> String {
        match self {
            Self::Unsupported => language.tr("desktop.about.updatesUnavailable").to_owned(),
            Self::Idle => language.tr("update.idle").to_owned(),
            Self::Checking => language.tr("update.checking").to_owned(),
            Self::Current => language.tr("update.current").to_owned(),
            Self::Available(update) => update.description(language),
            Self::Failed => language.tr("update.failed").to_owned(),
        }
    }
}

impl Update {
    /// Показывает, какую версию предлагает скачать клиент.
    fn description(&self, language: Language) -> String {
        language.tr_with("update.available", &[("version", &self.tag)])
    }
}

/// Владеет проверкой обновлений в течение жизни окна независимо от выбранного аккаунта.
pub(super) struct UpdateCheck {
    pub(super) status: Status,   // Снимок для уведомления и страницы версии.
    dismissed: Option<String>,   // Тег, который пользователь отложил до следующего запуска.
    download_focus: FocusHandle, // Клавиатурный фокус кнопки скачивания в уведомлении.
    later_focus: FocusHandle,    // Клавиатурный фокус кнопки «Позже».
    _schedule: Option<Task<()>>, // Задача проверки останавливается вместе с окном.
}

impl UpdateCheck {
    /// Запускает начальную и последующие проверки для сборки из релизного workflow.
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let supported = parse_tag(release_tag()).is_some() && package_name().is_some();
        let schedule = supported.then(|| {
            let background = cx.background_executor().clone();
            cx.spawn(async move |updates, cx| {
                while updates.update(cx, |updates, cx| updates.check(cx)).is_ok() {
                    background.timer(CHECK_INTERVAL).await;
                }
            })
        });
        Self {
            status: if supported {
                Status::Idle
            } else {
                Status::Unsupported
            },
            dismissed: None,
            download_focus: cx.focus_handle().tab_stop(true),
            later_focus: cx.focus_handle().tab_stop(true),
            _schedule: schedule,
        }
    }

    /// Запрашивает метаданные вне UI-потока. Повторный клик ждёт текущего результата.
    pub(super) fn check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Unsupported | Status::Checking) {
            return;
        }
        let (Some(version), Some(package)) = (parse_tag(release_tag()), package_name()) else {
            return;
        };
        self.status = Status::Checking;
        cx.notify();
        let pending = cx
            .background_executor()
            .spawn(async move { fetch_latest(&version, package) });
        cx.spawn(async move |updates, cx| {
            let status = match pending.await {
                Ok(Some(update)) => Status::Available(update),
                Ok(None) => Status::Current,
                Err(result) => {
                    log::debug!("event=workspace_update_check result={result}");
                    Status::Failed
                }
            };
            if matches!(status, Status::Available(_)) {
                log::debug!("event=workspace_update_check result=available");
            } else if matches!(status, Status::Current) {
                log::debug!("event=workspace_update_check result=current");
            }
            let _ = updates.update(cx, |updates, cx| {
                updates.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    /// Рисует уведомление о новом выпуске с кнопкой скачивания и возможностью отложить его.
    pub(super) fn notice(
        updates: &Entity<Self>,
        palette: Palette,
        language: Language,
        cx: &gpui::App,
    ) -> Option<Div> {
        let state = updates.read(cx);
        let Status::Available(update) = &state.status else {
            return None;
        };
        if state.dismissed.as_ref() == Some(&update.tag) {
            return None;
        }
        let tag = update.tag.clone();
        let url = update.url.clone();
        let view = updates.downgrade();
        let mut download = Button::new("workspace-update-download", language.tr("update.download"));
        download.appearance = ButtonAppearance::Primary;
        let later = Button::new("workspace-update-later", language.tr("update.later"));

        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .bg(palette.card)
                .child(
                    label(palette, TextRole::Body, update.description(language))
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    download
                        .render(palette, Some(&state.download_focus), move |_, app| {
                            app.open_url(&url)
                        })
                        .debug_selector(|| "workspace-update-download".into()),
                )
                .child(
                    later
                        .render(palette, Some(&state.later_focus), move |_, app| {
                            let _ = view.update(app, |view, cx| {
                                view.dismissed = Some(tag.clone());
                                cx.notify();
                            });
                        })
                        .debug_selector(|| "workspace-update-later".into()),
                ),
        )
    }
}

/// Описывает только поля опубликованного выпуска, нужные для сравнения и выбора пакета.
#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,         // Тег версии для сравнения и ссылки.
    draft: bool,              // Черновик нельзя рекомендовать к установке.
    prerelease: bool,         // Предварительные выпуски не показываем как стабильные.
    assets: Vec<GitHubAsset>, // Опубликованные файлы для поддерживаемых систем.
}

/// Сведения о наличии файла в GitHub Releases.
#[derive(Deserialize)]
struct GitHubAsset {
    name: String,  // Имя файла, опубликованного релизным workflow.
    state: String, // Пакет доступен после завершения загрузки в GitHub.
}

/// Возвращает тег, переданный Cargo при сборке пакета по тегу GitHub.
pub(super) fn release_tag() -> &'static str {
    option_env!("WORKSPACE_DESKTOP_RELEASE_TAG").unwrap_or("")
}

/// Разбирает релизный тег по правилам SemVer, включая предварительные версии.
fn parse_tag(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix('v')?).ok()
}

/// Возвращает имя файла для сборки, выпускаемой текущим workflow.
fn package_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("workspace-desktop-windows-x64.msi"),
        ("linux", "x86_64") => Some("workspace-desktop-linux-x64.tar.gz"),
        ("macos", "aarch64") => Some("workspace-desktop-macos-arm64.zip"),
        ("macos", "x86_64") => Some("workspace-desktop-macos-x86_64.zip"),
        _ => None,
    }
}

/// Запрашивает публичный стабильный выпуск с ограничением времени и размера ответа.
fn fetch_latest(current: &Version, package: &str) -> Result<Option<Update>, &'static str> {
    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("Workspace-Desktop")
        .build()
        .map_err(|_| "client")?
        .get(LATEST_URL)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| "network")?;
    let release = serde_json::from_reader(response.take(512 * 1024)).map_err(|_| "metadata")?;
    Ok(select_update(release, current, package))
}

/// Предлагает только новый стабильный выпуск с подходящим пакетом в официальном репозитории.
fn select_update(release: GitHubRelease, current: &Version, package: &str) -> Option<Update> {
    let version = parse_tag(&release.tag_name)?;
    if release.draft
        || release.prerelease
        || !version.pre.is_empty()
        || !version.cmp_precedence(current).is_gt()
        || !release
            .assets
            .iter()
            .any(|asset| asset.name == package && asset.state == "uploaded")
    {
        return None;
    }
    Some(Update {
        url: format!("{DOWNLOAD_ROOT}/{}/{package}", release.tag_name),
        tag: release.tag_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSI: &str = "workspace-desktop-windows-x64.msi";

    /// Создаёт ответ GitHub с одним готовым файлом.
    fn release(tag: &str, package: &str) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![GitHubAsset {
                name: package.into(),
                state: "uploaded".into(),
            }],
        }
    }

    #[test]
    /// Сравнивает версии численно и позволяет перейти с RC на стабильный выпуск.
    fn selects_only_newer_stable_versions_with_the_matching_package() {
        let current = parse_tag("v0.1.9").unwrap();
        let update = select_update(release("v0.1.10", MSI), &current, MSI).unwrap();
        assert_eq!(update.url, format!("{DOWNLOAD_ROOT}/v0.1.10/{MSI}"));
        for tag in ["v0.1.9", "v0.1.8", "v0.1.10-rc.2", "latest"] {
            assert!(select_update(release(tag, MSI), &current, MSI).is_none());
        }
        assert!(
            select_update(
                release("v0.1.10", "workspace-desktop-windows-x64.zip"),
                &current,
                MSI
            )
            .is_none()
        );
        let mut draft = release("v0.1.10", MSI);
        draft.draft = true;
        assert!(select_update(draft, &current, MSI).is_none());
        let rc = parse_tag("v0.1.10-rc.2").unwrap();
        assert!(select_update(release("v0.1.10", MSI), &rc, MSI).is_some());
    }

    /// Показывает тестовое уведомление из общего снимка, без обращения к сети.
    #[cfg(feature = "gpui-test")]
    struct NoticeView(Entity<UpdateCheck>); // Проверка версии для тестового окна.

    #[cfg(feature = "gpui-test")]
    impl Render for NoticeView {
        /// Использует тот же элемент, который добавляется в рабочем окне.
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(UpdateCheck::notice(
                    &self.0,
                    Palette::for_window(window, cx),
                    Language::Ru,
                    cx,
                ))
                .child(
                    div()
                        .h(gpui::px(10.))
                        .debug_selector(|| "update-test-content".into()),
                )
        }
    }

    /// По нажатию «Позже» прячет уведомление, сохраняя ссылку для страницы версии.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn update_notice_can_be_dismissed_without_losing_the_download(cx: &mut gpui::TestAppContext) {
        let current = parse_tag("v0.1.9").unwrap();
        let update = select_update(release("v0.1.10", MSI), &current, MSI).unwrap();
        let updates = cx.new(|cx| UpdateCheck {
            status: Status::Available(update),
            dismissed: None,
            download_focus: cx.focus_handle().tab_stop(true),
            later_focus: cx.focus_handle().tab_stop(true),
            _schedule: None,
        });
        let (_, ui) = cx.add_window_view(|_, cx| {
            cx.observe(&updates, |_, _, cx| cx.notify()).detach();
            NoticeView(updates.clone())
        });
        ui.simulate_resize(gpui::size(gpui::px(700.), gpui::px(600.)));
        ui.run_until_parked();

        assert!(ui.debug_bounds("workspace-update-download").is_some());
        let content_top = ui.debug_bounds("update-test-content").unwrap().top();
        let later = ui.debug_bounds("workspace-update-later").unwrap();
        ui.simulate_click(later.center(), gpui::Modifiers::none());
        ui.update(|window, _| window.refresh());
        ui.run_until_parked();
        assert_eq!(
            ui.read(|app| updates.read(app).dismissed.clone())
                .as_deref(),
            Some("v0.1.10")
        );
        assert!(ui.debug_bounds("update-test-content").unwrap().top() < content_top);
        assert!(ui.read(|app| matches!(updates.read(app).status, Status::Available(_))));
    }
}
