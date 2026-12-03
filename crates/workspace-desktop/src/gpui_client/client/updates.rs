//! Связывает проверенную политику выпуска с рабочим окном, экраном обновления и уведомлениями.

mod transport;

use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{App, Context, Div, Entity, FocusHandle, Task, Window, div, prelude::*, px};
use semver::Version;
use workspace_core::update_policy::{
    Priority, RequiredReason, SystemNotice, UpdateDecision, parse_stable_release_tag,
};

use crate::gpui_client::{
    i18n::Language,
    next_control,
    platform_window::WindowPlatform,
    preferences::Preferences,
    previous_control,
    ui::{Button, ButtonAppearance, Palette, TextRole, label},
};

use self::transport::{Latest, ReleasePolicy, Target, download_url, release_url};

const LEGACY_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const POLICY_INTERVAL: Duration = Duration::from_secs(30 * 60);
const DEADLINE_INTERVAL: Duration = Duration::from_secs(1);

/// Снимок проверки, общий для уведомления и страницы «О приложении».
#[derive(PartialEq, Eq)]
pub(super) enum Status {
    Unsupported,       // Локальная сборка или платформа без релизного пакета.
    Idle,              // Запрос ещё не начался.
    Checking,          // Выполняется запрос к GitHub.
    Current,           // Для этой версии и платформы нет более свежего пакета.
    Available(Update), // У более свежего выпуска есть пакет или инструкция для платформы.
    Failed,            // Запрос или разбор метаданных завершился ошибкой.
}

/// Определяет вид предложения и экран, который должен видеть пользователь.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Legacy,      // Выпуск без политики, показываем прежнее уведомление.
    Optional,    // Обычное обновление доступно на странице версии.
    Recommended, // Рекомендация появляется в рабочем окне.
    Upcoming {
        deadline: i64,
        reason: RequiredReason,
    }, // До срока можно работать.
    Required {
        reason: RequiredReason,
    }, // Рабочий режим закрыт до обновления.
    Incompatible, // Подходящего пакета для этой ОС нет, доступна страница релиза.
}

/// Пакет нового выпуска или страница релиза, которую можно открыть в браузере.
#[derive(PartialEq, Eq)]
pub(super) struct Update {
    tag: String,                 // Тег выпуска с префиксом v для отображения.
    pub(super) url: String,      // Прямая ссылка на пакет или страница выпуска.
    phase: Phase,                // Обычное предложение, напоминание или обязательное обновление.
    system_notice: SystemNotice, // Когда можно показать системный баннер.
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
    /// Сохраняет прежнее приглашение к загрузке для выпусков без файла политики.
    fn legacy(tag: String, url: String) -> Self {
        Self {
            tag,
            url,
            phase: Phase::Legacy,
            system_notice: SystemNotice::Off,
        }
    }

    /// Выбирает подпись предложения или ссылки на инструкцию.
    pub(super) fn action_label(&self, language: Language) -> &'static str {
        language.tr(if self.phase == Phase::Incompatible {
            "update.releasePage"
        } else {
            "update.download"
        })
    }

    /// Формирует текст о версии или сроке на языке окна.
    fn description(&self, language: Language) -> String {
        if let Phase::Upcoming { deadline, .. } = self.phase {
            let deadline = chrono::DateTime::from_timestamp(deadline, 0)
                .map(|date| date.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_default();
            return language.tr_with(
                "update.upcoming",
                &[("version", &self.tag), ("deadline", &deadline)],
            );
        }
        let key = match self.phase {
            Phase::Legacy | Phase::Optional | Phase::Upcoming { .. } => "update.available",
            Phase::Recommended => "update.recommended",
            Phase::Required { .. } => "update.requiredVersion",
            Phase::Incompatible => "update.incompatible",
        };
        language.tr_with(key, &[("version", &self.tag)])
    }

    /// Возвращает локализованную причину требования из политики выпуска.
    fn reason(&self, language: Language) -> Option<&'static str> {
        let reason = match self.phase {
            Phase::Upcoming { reason, .. } | Phase::Required { reason } => reason,
            _ => return None,
        };
        Some(language.tr(match reason {
            RequiredReason::Security => "update.reasonSecurity",
            RequiredReason::Compatibility => "update.reasonCompatibility",
            RequiredReason::Stability => "update.reasonStability",
            RequiredReason::Other => "update.reasonOther",
        }))
    }

    /// Отдельно запоминает баннеры рекомендации и обязательного правила.
    fn notice_kind(&self) -> &'static str {
        match self.phase {
            Phase::Upcoming { .. } | Phase::Required { .. } => "required",
            _ => "offer",
        }
    }
}

/// Владеет проверкой обновлений независимо от выбранного аккаунта.
pub(in crate::gpui_client) struct UpdateCheck {
    pub(super) status: Status,     // Снимок для уведомления и страницы версии.
    profile: Option<PathBuf>,      // Каталог локальной политики и отметок для этого профиля.
    target: Option<Target>,        // Платформа и версия ОС этой установки.
    policy: Option<ReleasePolicy>, // Последний успешно проверенный снимок.
    startup_pending: bool,         // Окно ждёт первичную проверку до запуска рабочих сессий.
    checking: bool, // Запрос выполняется, даже если на экране остаётся предыдущий результат.
    last_check_failed: bool, // Повторная проверка не удалась во время блокировки.
    dismissed: Option<(String, &'static str)>, // Баннер отложен до следующего запуска или режима.
    skipped: Option<String>, // Версия обычного предложения, пропущенная пользователем.
    notice_attempts: HashSet<(String, &'static str)>, // Попытки показа системного баннера за запуск.
    download_focus: FocusHandle,                      // Клавиатурный фокус кнопки скачивания.
    later_focus: FocusHandle,                         // Клавиатурный фокус кнопки «Позже».
    skip_focus: FocusHandle,                          // Клавиатурный фокус пропуска предложения.
    retry_focus: FocusHandle, // Клавиатурный фокус ручной проверки на экране блокировки.
    quit_focus: FocusHandle,  // Клавиатурный фокус кнопки выхода.
    gate_focus: FocusHandle,  // Граница обхода клавиатурой на экране блокировки.
    _schedule: Option<Task<()>>, // Плановые запросы живут столько же, сколько окно.
    _deadline: Option<Task<()>>, // Локальный таймер применяет даты независимо от запросов.
}

impl UpdateCheck {
    /// Запускает начальную и последующие проверки для сборки из релизного workflow.
    pub(super) fn new(profile: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let target = platform_target();
        let supported = profile.is_some() && parse_tag(release_tag()).is_some() && target.is_some();
        let use_policy = supported && Self::policy_enabled();
        let schedule = supported.then(|| {
            let background = cx.background_executor().clone();
            cx.spawn(async move |updates, cx| {
                let interval = if use_policy {
                    POLICY_INTERVAL
                } else {
                    LEGACY_INTERVAL
                };
                while updates.update(cx, |updates, cx| updates.check(cx)).is_ok() {
                    background.timer(interval).await;
                }
            })
        });
        let deadline = use_policy.then(|| {
            let background = cx.background_executor().clone();
            cx.spawn(async move |updates, cx| {
                loop {
                    background.timer(DEADLINE_INTERVAL).await;
                    if updates
                        .update(cx, |updates, cx| updates.refresh_policy(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        Self {
            status: if supported {
                Status::Idle
            } else {
                Status::Unsupported
            },
            profile,
            target,
            policy: None,
            startup_pending: use_policy,
            checking: false,
            last_check_failed: false,
            dismissed: None,
            skipped: None,
            notice_attempts: HashSet::new(),
            download_focus: cx.focus_handle().tab_stop(true),
            later_focus: cx.focus_handle().tab_stop(true),
            skip_focus: cx.focus_handle().tab_stop(true),
            retry_focus: cx.focus_handle().tab_stop(true),
            quit_focus: cx.focus_handle().tab_stop(true),
            gate_focus: cx.focus_handle(),
            _schedule: schedule,
            _deadline: deadline,
        }
    }

    /// Проверяет, должна ли эта сборка ждать решения политики до открытия профиля.
    pub(in crate::gpui_client) fn policy_enabled() -> bool {
        platform_target().is_some() && parse_stable_release_tag(release_tag()).is_ok()
    }

    /// Сообщает, что первый запрос ещё может закрыть рабочий режим.
    pub(super) fn startup_pending(&self) -> bool {
        self.startup_pending
    }

    /// Сообщает, закрыт ли рабочий режим действующим требованием.
    pub(super) fn is_blocked(&self) -> bool {
        matches!(&self.status, Status::Available(update) if matches!(update.phase, Phase::Required { .. }))
    }

    /// Запрашивает метаданные вне UI-потока. Повторный клик ждёт текущего результата.
    pub(super) fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking || matches!(self.status, Status::Unsupported) {
            return;
        }
        let (Some(version), Some(target)) = (parse_tag(release_tag()), self.target.clone()) else {
            return;
        };
        let profile = self.profile.clone();
        let use_policy = profile.is_some() && Self::policy_enabled();
        let initial = self.startup_pending;
        self.checking = true;
        self.last_check_failed = false;
        if self.policy.is_none() {
            self.status = Status::Checking;
        }
        cx.notify();
        let background = cx.background_executor().clone();
        cx.spawn(async move |updates, cx| {
            let load_profile = profile.clone();
            let (target, cache) = background
                .spawn(async move {
                    let mut target = target;
                    let cache = if initial {
                        target.os_version = installed_os_version();
                        load_profile.as_deref().and_then(transport::load_cache)
                    } else {
                        None
                    };
                    (target, cache)
                })
                .await;
            if updates
                .update(cx, |state, cx| {
                    state.target = Some(target.clone());
                    if let Some(cache) = cache {
                        state.accept_policy(cache, cx);
                    }
                })
                .is_err()
            {
                return;
            }
            let result = background
                .spawn(async move {
                    transport::fetch(&version, &target, use_policy, profile.as_deref())
                })
                .await;
            let _ = updates.update(cx, |state, cx| state.finish_check(result, cx));
        })
        .detach();
    }

    /// Принимает только более новый снимок и сохраняет последний результат при сбое сети.
    fn finish_check(&mut self, result: Result<Latest, &'static str>, cx: &mut Context<Self>) {
        self.checking = false;
        self.startup_pending = false;
        if let Err(reason) = result.as_ref() {
            log::debug!("event=workspace_update_check_failed reason={reason}");
        }
        match result {
            Ok(Latest::Policy(policy)) => self.accept_policy(policy, cx),
            Ok(Latest::Legacy(offer)) if self.policy.is_none() => {
                self.status = offer.map(Status::Available).unwrap_or(Status::Current);
            }
            Ok(Latest::Legacy(_)) | Err(_) => {
                self.last_check_failed = true;
                if self.policy.is_none() {
                    self.status = Status::Failed;
                }
            }
        }
        let result = if self.last_check_failed {
            "failed"
        } else {
            "complete"
        };
        log::debug!("event=workspace_update_check result={result}");
        cx.notify();
    }

    /// Пропускает старый снимок, даже если GitHub временно указывает на более ранний релиз.
    fn accept_policy(&mut self, policy: ReleasePolicy, cx: &mut Context<Self>) {
        let accept = self.policy.as_ref().is_none_or(|current| {
            policy
                .policy
                .release_version()
                .cmp_precedence(current.policy.release_version())
                .is_gt()
        });
        if accept {
            self.policy = Some(policy);
            self.refresh_policy(cx);
        }
    }

    /// Проверяет локальные сроки и обновляет окно только при изменении решения.
    fn refresh_policy(&mut self, cx: &mut Context<Self>) {
        let (Some(policy), Some(target)) = (&self.policy, &self.target) else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs() as i64);
        let status = policy_status(policy, target, now);
        if status != self.status {
            self.status = status;
            cx.notify();
        }
        self.show_system_notice(cx);
    }

    /// Показывает системный баннер через адаптер окна и запоминает успешный показ.
    fn show_system_notice(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let Status::Available(update) = &self.status else {
            return;
        };
        if update.system_notice == SystemNotice::Off {
            return;
        }
        let kind = update.notice_kind();
        let key = (update.tag.clone(), kind);
        if self.notice_attempts.contains(&key) || self.offer_skipped(update) {
            return;
        }
        let marker = self
            .profile
            .as_deref()
            .filter(|_| update.system_notice == SystemNotice::OncePerRelease)
            .map(|path| transport::marker(path, &update.tag, kind));
        if marker.as_ref().is_some_and(|path| path.exists()) {
            self.notice_attempts.insert(key);
            return;
        }
        let language = Preferences::read(cx).language;
        let body = update.description(language);
        let Some(delivery) =
            WindowPlatform::update_notification(cx, language.tr("update.title"), &body)
        else {
            return;
        };
        self.notice_attempts.insert(key);
        cx.spawn(async move |_, cx| {
            let result = delivery.await;
            if result.is_ok()
                && let Some(marker) = marker
            {
                cx.background_executor()
                    .spawn(async move {
                        let _ = transport::record_marker(&marker);
                    })
                    .await;
            }
        })
        .detach();
    }

    /// Проверяет, что пропущена именно рекомендация, без снятия обязательного правила.
    fn offer_skipped(&self, update: &Update) -> bool {
        update.notice_kind() == "offer"
            && (self.skipped.as_ref() == Some(&update.tag)
                || self
                    .profile
                    .as_ref()
                    .is_some_and(|path| transport::marker(path, &update.tag, "skip").exists()))
    }

    /// Скрывает обычное предложение до следующей версии и запоминает выбор для нового запуска.
    fn skip_offer(&mut self, tag: String, cx: &mut Context<Self>) {
        if let Some(profile) = &self.profile {
            let marker = transport::marker(profile, &tag, "skip");
            cx.background_executor()
                .spawn(async move {
                    let _ = transport::record_marker(&marker);
                })
                .detach();
        }
        self.skipped = Some(tag);
        cx.notify();
    }

    /// Рисует внутреннее напоминание для рекомендованного или назначенного к сроку выпуска.
    pub(super) fn notice(
        updates: &Entity<Self>,
        palette: Palette,
        language: Language,
        cx: &App,
    ) -> Option<Div> {
        let state = updates.read(cx);
        let Status::Available(update) = &state.status else {
            return None;
        };
        if !matches!(
            update.phase,
            Phase::Legacy | Phase::Recommended | Phase::Upcoming { .. }
        ) || state.offer_skipped(update)
            || state.dismissed.as_ref() == Some(&(update.tag.clone(), update.notice_kind()))
        {
            return None;
        }
        let tag = update.tag.clone();
        let notice = (tag.clone(), update.notice_kind());
        let view = updates.downgrade();
        let skip = view.clone();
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
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(label(palette, TextRole::Body, update.description(language)))
                        .children(
                            update
                                .reason(language)
                                .map(|reason| label(palette, TextRole::Body, reason)),
                        ),
                )
                .child(download_button(
                    update,
                    &state.download_focus,
                    palette,
                    language,
                ))
                .child(
                    later
                        .render(palette, Some(&state.later_focus), move |_, app| {
                            let _ = view.update(app, |view, cx| {
                                view.dismissed = Some(notice.clone());
                                cx.notify();
                            });
                        })
                        .debug_selector(|| "workspace-update-later".into()),
                )
                .when(
                    update.phase == Phase::Recommended && state.policy.is_some(),
                    |row| {
                        row.child(
                            Button::new("workspace-update-skip", language.tr("update.skip"))
                                .render(palette, Some(&state.skip_focus), move |_, app| {
                                    let _ = skip
                                        .update(app, |state, cx| state.skip_offer(tag.clone(), cx));
                                }),
                        )
                    },
                ),
        )
    }

    /// Заменяет рабочее окно на проверку или экран обязательного обновления.
    pub(super) fn blocking_view(
        updates: &Entity<Self>,
        palette: Palette,
        language: Language,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Div> {
        let state = updates.read(cx);
        let blocked = match &state.status {
            Status::Available(update) if state.is_blocked() => Some(update),
            _ if state.startup_pending => None,
            _ => return None,
        };
        if !state.gate_focus.contains_focused(window, cx) && !state.gate_focus.is_focused(window) {
            window.focus(&state.gate_focus);
        }
        let retry = updates.downgrade();
        let mut retry_button = Button::new("workspace-update-retry", language.tr("update.retry"));
        retry_button.disabled = state.checking;
        let quit = Button::new("workspace-update-quit", language.tr("update.quit"));
        let actions =
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(blocked.map(|update| {
                    download_button(update, &state.download_focus, palette, language)
                }))
                .children(blocked.map(|update| {
                    let url = release_url(&update.tag);
                    Button::new("workspace-update-manual", language.tr("update.releasePage"))
                        .render(palette, Some(&state.later_focus), move |_, app| {
                            app.open_url(&url)
                        })
                }))
                .children(blocked.map(|_| {
                    retry_button.render(palette, Some(&state.retry_focus), move |_, app| {
                        let _ = retry.update(app, |state, cx| state.check(cx));
                    })
                }))
                .child(quit.render(palette, Some(&state.quit_focus), |_, app| {
                    WindowPlatform::request_quit(app)
                }));
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(520.))
            .p_6()
            .child(label(
                palette,
                TextRole::Heading,
                language.tr(if blocked.is_some() {
                    "update.requiredTitle"
                } else {
                    "update.checking"
                }),
            ))
            .children(
                blocked.map(|update| label(palette, TextRole::Body, update.description(language))),
            )
            .children(
                blocked
                    .and_then(|update| update.reason(language))
                    .map(|reason| label(palette, TextRole::Body, reason)),
            )
            .children(
                state
                    .last_check_failed
                    .then(|| label(palette, TextRole::Body, language.tr("update.failed"))),
            )
            .child(actions);
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.background)
                .track_focus(&state.gate_focus)
                .on_action(next_control)
                .on_action(previous_control)
                .debug_selector(|| "workspace-update-gate".into())
                .child(content),
        )
    }
}

/// Рисует кнопку открытия проверенного файла установщика в браузере.
fn download_button(
    update: &Update,
    focus: &FocusHandle,
    palette: Palette,
    language: Language,
) -> gpui::Stateful<Div> {
    let url = update.url.clone();
    let mut button = Button::new("workspace-update-download", update.action_label(language));
    button.appearance = ButtonAppearance::Primary;
    button
        .render(palette, Some(focus), move |_, app| app.open_url(&url))
        .debug_selector(|| "workspace-update-download".into())
}

/// Переводит решение ядра в состояние экрана и ссылку для выбранной платформы.
fn policy_status(policy: &ReleasePolicy, target: &Target, now: i64) -> Status {
    let Some(installed) = release_tag().strip_prefix('v') else {
        return Status::Unsupported;
    };
    let Ok(result) =
        policy
            .policy
            .resolve_target(target.key, installed, now, target.os_version.as_deref())
    else {
        return Status::Failed;
    };
    let (phase, system_notice) = match (result.decision, result.required_update) {
        (UpdateDecision::Current, _) => return Status::Current,
        (UpdateDecision::Offer, _) => (
            match result.offer.priority {
                Priority::Optional => Phase::Optional,
                Priority::Recommended => Phase::Recommended,
            },
            result.offer.system_notice,
        ),
        (UpdateDecision::Upcoming, Some(rule)) => (
            Phase::Upcoming {
                deadline: rule.enforce_at,
                reason: rule.reason,
            },
            rule.system_notice,
        ),
        (UpdateDecision::Required, Some(rule)) => (
            Phase::Required {
                reason: rule.reason,
            },
            rule.system_notice,
        ),
        (UpdateDecision::MissingPackage | UpdateDecision::IncompatibleOs, _) => {
            (Phase::Incompatible, SystemNotice::Off)
        }
        (UpdateDecision::Upcoming | UpdateDecision::Required, None) => return Status::Failed,
    };
    let url = if phase == Phase::Incompatible {
        release_url(&policy.tag)
    } else {
        let Some(package) = result.package else {
            return Status::Failed;
        };
        download_url(&policy.tag, &package.asset_name)
    };
    Status::Available(Update {
        tag: policy.tag.clone(),
        phase,
        system_notice,
        url,
    })
}

/// Возвращает тег, переданный Cargo при сборке пакета по тегу GitHub.
pub(super) fn release_tag() -> &'static str {
    option_env!("WORKSPACE_DESKTOP_RELEASE_TAG").unwrap_or("")
}

/// Разбирает релизный тег по правилам SemVer, включая собственную предварительную версию.
fn parse_tag(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix('v')?).ok()
}

/// Выбирает запись платформы и имя ассета, выпускаемого текущим workflow.
fn platform_target() -> Option<Target> {
    let (key, package) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => ("windows-x86_64", "workspace-desktop-windows-x64.msi"),
        ("linux", "x86_64") => ("linux-x86_64", "workspace-desktop-linux-x64.tar.gz"),
        ("macos", "aarch64") => ("macos-aarch64", "workspace-desktop-macos-arm64.zip"),
        ("macos", "x86_64") => ("macos-x86_64", "workspace-desktop-macos-x86_64.zip"),
        _ => return None,
    };
    Some(Target {
        key,
        package,
        os_version: None,
    })
}

/// Читает версию macOS для сверки с минимальной версией из Info.plist пакета.
#[cfg(target_os = "macos")]
fn installed_os_version() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Для остальных пакетов CI пока не объявляет подтверждённую нижнюю границу ОС.
#[cfg(not(target_os = "macos"))]
fn installed_os_version() -> Option<String> {
    None
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;

    /// Использует те же уведомление и экран, которые видит рабочее окно.
    struct UpdateView(Entity<UpdateCheck>); // Проверка версии с подставленным решением без сети.

    impl Render for UpdateView {
        /// Предлагает рабочую область только при отсутствии блокировки.
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::for_window(window, cx);
            if let Some(gate) =
                UpdateCheck::blocking_view(&self.0, palette, Language::Ru, window, cx)
            {
                return gate;
            }
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(UpdateCheck::notice(&self.0, palette, Language::Ru, cx))
                .child(
                    div()
                        .h(px(10.))
                        .debug_selector(|| "update-test-content".into()),
                )
        }
    }

    /// Подставляет результат проверки, сохраняя настоящие кнопки и фокус GPUI.
    fn test_view(cx: &mut gpui::App, phase: Phase) -> Entity<UpdateCheck> {
        cx.new(|cx| {
            let mut state = UpdateCheck::new(None, cx);
            state.status = Status::Available(Update {
                tag: "v0.1.10".into(),
                url: download_url("v0.1.10", "workspace-desktop-macos-arm64.zip"),
                phase,
                system_notice: SystemNotice::Off,
            });
            state
        })
    }

    /// Нажатие «Позже» прячет рекомендацию, сохраняя статус для страницы версии.
    #[gpui::test]
    fn recommendation_can_be_dismissed_without_losing_download(cx: &mut gpui::TestAppContext) {
        let updates = cx.update(|app| test_view(app, Phase::Recommended));
        let (_, ui) = cx.add_window_view(|_, cx| {
            cx.observe(&updates, |_, _, cx| cx.notify()).detach();
            UpdateView(updates.clone())
        });
        ui.simulate_resize(gpui::size(px(700.), px(600.)));
        ui.run_until_parked();
        assert!(ui.debug_bounds("workspace-update-download").is_some());
        let content_top = ui.debug_bounds("update-test-content").unwrap().top();
        let later = ui.debug_bounds("workspace-update-later").unwrap();
        ui.simulate_click(later.center(), gpui::Modifiers::none());
        ui.update(|window, _| window.refresh());
        ui.run_until_parked();
        assert!(ui.debug_bounds("update-test-content").unwrap().top() < content_top);
        assert_eq!(
            ui.read(|app| updates.read(app).dismissed.clone()),
            Some(("v0.1.10".into(), "offer"))
        );
        assert!(ui.read(|app| matches!(updates.read(app).status, Status::Available(_))));
    }

    /// Обязательное обновление закрывает рабочую область даже без системного баннера.
    #[gpui::test]
    fn required_update_replaces_workspace_with_download_actions(cx: &mut gpui::TestAppContext) {
        let updates = cx.update(|app| {
            test_view(
                app,
                Phase::Required {
                    reason: RequiredReason::Security,
                },
            )
        });
        let (_, ui) = cx.add_window_view(|_, _| UpdateView(updates.clone()));
        ui.simulate_resize(gpui::size(px(700.), px(600.)));
        ui.run_until_parked();
        assert!(ui.debug_bounds("workspace-update-gate").is_some());
        assert!(ui.debug_bounds("workspace-update-download").is_some());
        assert!(ui.debug_bounds("update-test-content").is_none());
    }
}
