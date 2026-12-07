//! Показывает общие настройки и отдельную страницу диктовки в сайдбаре.
//! Строки сохраняют выбор в профиле. Горячие клавиши открываются поверх окна.

use std::collections::HashMap;

use futures::StreamExt;
use gpui::{
    AnyElement, Context, Div, FocusHandle, ScrollHandle, SharedString, Stateful, WeakEntity,
    Window, div, prelude::*, px,
};

use crate::gpui_client::{
    contracts::AccountSession,
    preferences::{ChatClick, IdleTimeout, Language, PreferenceValues, Preferences},
    right_panel::RightPanel,
    ui::{Icon, Palette, TextRole, activate, label, switch_indicator},
};
use crate::gpui_client::{
    dictation::{self, ModelCacheStatus},
    ui::{Button, ButtonAppearance},
};
#[cfg(target_os = "macos")]
use crate::gpui_client::{
    notification_audio,
    preferences::{NotificationSound, workspace_direct},
};

#[path = "hotkeys.rs"]
mod hotkeys;
pub(in crate::gpui_client::client) use hotkeys::Hotkeys;

/// Разделы, которые пользователь может оставить открытыми одновременно.
#[derive(Clone, Copy)]
enum Section {
    ChatClick, // Маршрут строки канала.
    #[cfg(target_os = "macos")]
    Sound, // Звук уведомлений.
    Language,  // Язык приложения.
    Timeout,   // Автоматический выход.
}

/// Определяет, какой набор настроек открыт в сайдбаре.
#[derive(Clone, Copy)]
pub(super) enum SettingsPage {
    General,   // Общие настройки приложения.
    Dictation, // Микрофон, горячие клавиши и управление моделью речи.
}

/// Страница настроек для активного входа.
pub(super) struct General {
    page: SettingsPage,                        // Набор настроек текущей страницы.
    host: WeakEntity<RightPanel>,              // Стек, который показывает окно горячих клавиш.
    session: AccountSession,                   // Владелец страницы и её модалки.
    expanded: [bool; 4],                       // Видимость каждого списка вариантов.
    focus: HashMap<SharedString, FocusHandle>, // Устойчивый фокус кнопок этого показа.
    scroll: ScrollHandle,                      // Положение страницы, пока открыта модалка.
    storage_error: bool,                       // Последнее изменение не удалось сохранить.
}

/// Текст и правая сторона строки рабочей панели.
struct Row {
    id: &'static str,               // Идентификатор действия и его фокуса.
    label: &'static str,            // Основная подпись.
    subtitle: Option<&'static str>, // Вторая строка или None.
    icon: Icon,                     // Иконка в квадрате 32 px.
    tail: AnyElement,               // Стрелка, выбранное значение или переключатель.
}

/// Вариант раскрытого списка, связанный с сохранением значения.
struct OptionRow<Choose = fn(&mut PreferenceValues)> {
    id: SharedString,               // Устойчивый ID строки, в том числе из кода языка.
    label: &'static str,            // Имя значения.
    subtitle: Option<&'static str>, // Подсказка при наличии.
    active: bool,                   // Показывает галочку выбора.
    choose: Choose,                 // Записывает значение в снимок профиля.
    #[cfg(target_os = "macos")]
    preview: Option<NotificationSound>, // Звук для предпрослушивания у варианта выбора.
}

impl General {
    /// Создаёт страницу и подписывает её на состояние модели, если открыта диктовка.
    pub(super) fn new(
        host: WeakEntity<RightPanel>,
        session: AccountSession,
        page: SettingsPage,
        cx: &mut Context<Self>,
    ) -> Self {
        if matches!(page, SettingsPage::Dictation) {
            let mut cache_status_changes = dictation::subscribe_model_cache_status();
            cx.spawn(async move |view, cx| {
                while cache_status_changes.next().await.is_some() {
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            page,
            host,
            session,
            expanded: [false; 4],
            focus: HashMap::new(),
            scroll: ScrollHandle::new(),
            storage_error: false,
        }
    }

    /// Возвращает фокус одного элемента при повторной отрисовке.
    fn focus(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) -> FocusHandle {
        self.focus
            .entry(id.into())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Рисует строку референса с отступом 8 px и общим активным фокусом.
    fn row(
        &mut self,
        row: Row,
        palette: Palette,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let handle = self.focus(row.id, cx);
        let id = row.id;
        let weak = cx.weak_entity();
        activate(
            div()
                .id(id)
                .debug_selector(move || id.into())
                .w_full()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .hover(|style| style.bg(palette.card_hover))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .min_h(px(32.))
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(32.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(row.icon.element(px(22.), palette.text_secondary)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .text_color(palette.text)
                                .child(row.label)
                                .children(row.subtitle.map(|subtitle| {
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(12.))
                                        .line_height(px(20.))
                                        .text_color(palette.text_muted)
                                        .child(subtitle)
                                })),
                        ),
                )
                .child(row.tail),
            Some(&handle),
            palette,
            move |window, app| {
                let _ = weak.update(app, |view, cx| action(view, window, cx));
            },
        )
    }

    /// Рисует раскрываемую строку со стрелкой и её текущим значением.
    fn section(
        &mut self,
        section: Section,
        id: &'static str,
        text: (&'static str, Option<&'static str>, Option<&'static str>),
        icon: Icon,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (label, subtitle, value) = text;
        let arrow = if self.expanded[section as usize] {
            Icon::ChevronUp
        } else {
            Icon::ChevronRight
        };
        let color = value.map_or(palette.text, |_| palette.text_secondary);
        let tail = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(color)
            .children(value.map(|value| div().min_w_0().child(value)))
            .child(arrow.element(px(16.), color))
            .into_any_element();
        self.row(
            Row {
                id,
                label,
                subtitle,
                icon,
                tail,
            },
            palette,
            cx,
            move |view, _, cx| {
                let item = &mut view.expanded[section as usize];
                *item = !*item;
                cx.notify();
            },
        )
    }

    /// Показывает открытый список вариантов с разделителями и галочкой.
    fn options<Choose: Fn(&mut PreferenceValues) + 'static>(
        &mut self,
        section: Section,
        rows: impl IntoIterator<Item = OptionRow<Choose>>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.expanded[section as usize] {
            return None;
        }
        let mut list = div()
            .mx(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface.opacity(0.6))
            .overflow_hidden();
        let weak = cx.weak_entity();
        for (index, row) in rows.into_iter().enumerate() {
            if index != 0 {
                list = list.child(div().mx(px(8.)).h(px(1.)).bg(palette.border));
            }
            let focus = self.focus(row.id.clone(), cx);
            let weak = weak.clone();
            let id = row.id;
            let choose = row.choose;
            #[cfg(target_os = "macos")]
            let preview = row.preview;
            list = list.child(activate(
                div()
                    .id(id.clone())
                    .debug_selector(move || id.to_string())
                    .flex()
                    .justify_between()
                    .items_start()
                    .gap(px(12.))
                    .p(px(8.))
                    .hover(|style| style.bg(palette.card_hover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.))
                            .line_height(px(16.))
                            .when(row.active, |label| {
                                label.font_weight(gpui::FontWeight::MEDIUM)
                            })
                            .child(row.label)
                            .children(row.subtitle.map(|subtitle| {
                                div()
                                    .mt(px(4.))
                                    .text_size(px(12.))
                                    .line_height(px(20.))
                                    .text_color(palette.text_secondary)
                                    .child(subtitle)
                            })),
                    )
                    .when(row.active, |element| {
                        element.child(Icon::Check.element(px(16.), palette.accent))
                    }),
                Some(&focus),
                palette,
                move |window, app| {
                    let _ = weak.update(app, |view, cx| {
                        #[cfg(not(target_os = "macos"))]
                        view.save(window, cx, &choose);
                        #[cfg(target_os = "macos")]
                        if view.save(window, cx, &choose)
                            && let Some(sound) = preview
                        {
                            notification_audio::preview(sound);
                        }
                    });
                },
            ));
        }
        Some(list)
    }

    /// Сохраняет выбор и обновляет заинтересованные области окна.
    fn save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        choose: impl FnOnce(&mut PreferenceValues),
    ) -> bool {
        if !Preferences::is_selected(cx, &self.session.owner) {
            return false;
        }
        self.storage_error = Preferences::update(cx, choose).is_err();
        cx.notify();
        window.refresh();
        !self.storage_error
    }

    /// Рисует переключатель 36 × 20 px для локального параметра.
    fn switch(
        &mut self,
        (id, label, icon): (&'static str, &'static str, Icon),
        checked: bool,
        palette: Palette,
        cx: &mut Context<Self>,
        toggle: fn(&mut PreferenceValues),
    ) -> Stateful<Div> {
        self.row(
            Row {
                id,
                label,
                icon,
                subtitle: None,
                tail: switch_indicator(palette, checked).into_any_element(),
            },
            palette,
            cx,
            move |view, window, cx| {
                view.save(window, cx, toggle);
            },
        )
    }

    /// Показывает общий переключатель маршрута и сохраняет выбор для следующего запуска.
    #[cfg(target_os = "macos")]
    fn workspace_direct_row(
        &mut self,
        lang: Language,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let checked = workspace_direct::enabled(cx);
        self.row(
            Row {
                id: "profile-workspace-direct",
                label: lang.tr("desktop.general.workspaceDirect"),
                subtitle: Some(lang.tr("desktop.general.workspaceDirectHint")),
                icon: Icon::Links,
                tail: switch_indicator(palette, checked).into_any_element(),
            },
            palette,
            cx,
            |view, window, cx| {
                view.storage_error = workspace_direct::toggle(cx).is_err();
                cx.notify();
                window.refresh();
            },
        )
    }

    /// Переключает действие кнопки микрофона между нажатием и удержанием.
    fn dictation_button_hold_row(
        &mut self,
        lang: Language,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let checked = Preferences::read(cx).dictation_button_hold_to_record;
        self.row(
            Row {
                id: "profile-dictation-button-hold",
                label: lang.tr("desktop.general.dictationButtonHold"),
                subtitle: Some(lang.tr("desktop.general.dictationButtonHoldHint")),
                icon: Icon::Microphone,
                tail: switch_indicator(palette, checked).into_any_element(),
            },
            palette,
            cx,
            |view, window, cx| {
                view.save(window, cx, |settings| {
                    settings.dictation_button_hold_to_record =
                        !settings.dictation_button_hold_to_record;
                });
            },
        )
    }

    /// Рисует общий выбор экономии памяти и применяет его сразу после сохранения.
    fn dictation_memory_saver_row(
        &mut self,
        lang: Language,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let enabled = Preferences::dictation_memory_saver(cx);
        let owner = self.session.owner.clone();
        self.row(
            Row {
                id: "profile-dictation-memory-saver",
                label: lang.tr("desktop.general.dictationMemorySaver"),
                subtitle: Some(lang.tr("desktop.general.dictationMemorySaverHint")),
                icon: Icon::Microphone,
                tail: switch_indicator(palette, enabled)
                    .debug_selector(move || {
                        if enabled {
                            "profile-dictation-memory-saver-on".into()
                        } else {
                            "profile-dictation-memory-saver-off".into()
                        }
                    })
                    .into_any_element(),
            },
            palette,
            cx,
            move |view, window, cx| {
                if !Preferences::is_selected(cx, &owner) {
                    return;
                }
                let next = !enabled;
                view.storage_error = match Preferences::set_dictation_memory_saver(cx, next) {
                    Ok(()) => {
                        dictation::set_memory_saver(next);
                        false
                    }
                    Err(_) => true,
                };
                cx.notify();
                window.refresh();
            },
        )
    }

    /// Показывает состояние кэша модели и кнопку немедленной выгрузки.
    fn dictation_cache_row(&self, lang: Language, palette: Palette) -> Stateful<Div> {
        let status = dictation::model_cache_status();
        let status_text = lang.tr(dictation_cache_status_key(status));
        let disabled = matches!(
            status,
            ModelCacheStatus::Unloaded | ModelCacheStatus::Busy | ModelCacheStatus::Unloading
        );
        let mut unload = Button::new(
            "profile-dictation-unload-model",
            lang.tr("desktop.general.dictationUnloadNow"),
        );
        unload.appearance = ButtonAppearance::Neutral;
        unload.disabled = disabled;
        let button = unload
            .render(palette, None, |window, _app| {
                dictation::unload_model_now();
                window.refresh();
            })
            .debug_selector(|| "profile-dictation-unload-model".into());
        div()
            .id("profile-dictation-cache")
            .debug_selector(|| "profile-dictation-cache".into())
            .mx(px(8.))
            .my(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label(
                        palette,
                        TextRole::Label,
                        lang.tr("desktop.general.dictationModelStatus"),
                    ))
                    .child(
                        label(palette, TextRole::Caption, status_text)
                            .debug_selector(|| "profile-dictation-model-status".into()),
                    )
                    .child(label(
                        palette,
                        TextRole::Caption,
                        lang.tr("desktop.general.dictationMemoryExplanation"),
                    )),
            )
            .child(button)
    }

    /// Рисует переход в диалог сочетаний и возвращает фокус на строку после закрытия.
    fn hotkeys_row(
        &mut self,
        id: &'static str,
        lang: Language,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.row(
            Row {
                id,
                label: lang.tr("hotkeys.title"),
                subtitle: None,
                icon: Icon::Command,
                tail: Icon::ChevronRight
                    .element(px(16.), palette.text)
                    .into_any_element(),
            },
            palette,
            cx,
            move |view, window, cx| {
                let opener = view.focus(id, cx);
                Self::open_dialog(
                    view.host.clone(),
                    &view.session,
                    opener,
                    view.page,
                    window,
                    cx,
                );
            },
        )
    }

    /// Использует тот же диалог из кнопки страницы или из сочетания помощи.
    pub(super) fn open_dialog(
        host: WeakEntity<RightPanel>,
        session: &AccountSession,
        opener: FocusHandle,
        page: SettingsPage,
        window: &mut Window,
        app: &mut gpui::App,
    ) {
        let modal_host = host.clone();
        let _ = host.update(app, |panel, cx| {
            panel.open_modal(session, opener, window, cx, |_, cx| {
                cx.new(|cx| {
                    hotkeys::Hotkeys::new(
                        modal_host,
                        session.owner.clone(),
                        matches!(page, SettingsPage::Dictation),
                        cx,
                    )
                })
            });
        });
    }

    /// Собирает общие настройки в порядке Electron.
    fn general_settings(
        &mut self,
        page: Stateful<Div>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let settings = Preferences::read_for(cx, &self.session.owner);
        let (lang, chat_click, separate_call_window, idle_timeout) = (
            settings.language,
            settings.chat_click,
            settings.separate_call_window,
            settings.idle_timeout,
        );
        // Берём значения до того, как построение строк запросит изменяемый контекст.
        #[cfg(target_os = "macos")]
        let (notification_sound, dock_bounce) = (settings.notification_sound, settings.dock_bounce);
        let shortcuts = self.hotkeys_row("profile-hotkeys", lang, palette, cx);
        let page = page
            .child(shortcuts)
            .child(self.section(
                Section::ChatClick,
                "profile-chat-click",
                (
                    lang.tr("settings.chatClickAction"),
                    Some(lang.tr("settings.chatClickActionHint")),
                    None,
                ),
                Icon::ChatBubble,
                palette,
                cx,
            ))
            .children(self.options(
                Section::ChatClick,
                [
                    OptionRow::<fn(&mut PreferenceValues)> {
                        id: "profile-chat-click-general".into(),
                        label: lang.tr("settings.chatClickActionGeneral"),
                        subtitle: None,
                        active: chat_click == ChatClick::General,
                        choose: |value| value.chat_click = ChatClick::General,
                        #[cfg(target_os = "macos")]
                        preview: None,
                    },
                    OptionRow {
                        id: "profile-chat-click-latest".into(),
                        label: lang.tr("settings.chatClickActionLatestTopic"),
                        subtitle: Some(lang.tr("settings.chatClickActionAvatarHint")),
                        active: chat_click == ChatClick::LatestTopic,
                        choose: |value| value.chat_click = ChatClick::LatestTopic,
                        #[cfg(target_os = "macos")]
                        preview: None,
                    },
                ],
                palette,
                cx,
            ));
        #[cfg(target_os = "macos")]
        let page = page
            .child(self.section(
                Section::Sound,
                "profile-sound",
                (
                    lang.tr("settings.notificationSound"),
                    None,
                    Some(sound_name(lang, notification_sound)),
                ),
                Icon::VolumeUp,
                palette,
                cx,
            ))
            .children(self.options(
                Section::Sound,
                sound_options(lang, notification_sound),
                palette,
                cx,
            ))
            .child(self.switch(
                (
                    "profile-dock-bounce",
                    lang.tr("settings.dockBounce"),
                    Icon::DesktopWindows,
                ),
                dock_bounce,
                palette,
                cx,
                |value| value.dock_bounce = !value.dock_bounce,
            ));
        let page = page.child(
            self.switch(
                (
                    "profile-call-window",
                    lang.tr("desktop.general.separateCallWindow"),
                    Icon::Phone,
                ),
                separate_call_window,
                palette,
                cx,
                |value| value.separate_call_window = !value.separate_call_window,
            )
            .gap(px(4.)),
        );
        #[cfg(target_os = "macos")]
        let page = page.child(self.workspace_direct_row(lang, palette, cx));
        page.child(self.section(
            Section::Language,
            "profile-language",
            (lang.tr("settings.language"), None, Some(lang.name())),
            Icon::Language,
            palette,
            cx,
        ))
        .children(self.options(
            Section::Language,
            Language::available().map(|language| OptionRow {
                id: format!("profile-language-{}", language.code()).into(),
                label: language.name(),
                subtitle: None,
                active: lang == language,
                choose: move |value: &mut PreferenceValues| value.language = language,
                #[cfg(target_os = "macos")]
                preview: None,
            }),
            palette,
            cx,
        ))
        .child(self.section(
            Section::Timeout,
            "profile-timeout",
            (
                lang.tr("settings.authIdleTimeout"),
                Some(lang.tr("settings.authIdleTimeoutHint")),
                Some(timeout_name(lang, idle_timeout)),
            ),
            Icon::DeleteHistory,
            palette,
            cx,
        ))
        .children(self.options(
            Section::Timeout,
            timeout_options(lang, idle_timeout),
            palette,
            cx,
        ))
    }
}

impl Render for General {
    /// Показывает выбранную страницу и ошибку сохранения, если она возникла.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let lang = Preferences::read_for(cx, &self.session.owner).language;
        let id = match self.page {
            SettingsPage::General => "profile-settings-page",
            SettingsPage::Dictation => "profile-dictation-page",
        };
        let page = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pt(px(12.))
            .pb(px(20.))
            .text_color(palette.text);
        let page = match self.page {
            SettingsPage::General => self.general_settings(page, palette, cx),
            SettingsPage::Dictation => page
                .child(self.dictation_button_hold_row(lang, palette, cx))
                .child(self.hotkeys_row("profile-dictation-hotkeys", lang, palette, cx))
                .child(self.dictation_memory_saver_row(lang, palette, cx))
                .child(self.dictation_cache_row(lang, palette)),
        };
        page.when(self.storage_error, |body| {
            body.child(
                div()
                    .p(px(8.))
                    .text_color(palette.danger)
                    .child(lang.tr("desktop.general.saveFailed")),
            )
        })
    }
}

/// Возвращает подпись звука в строке и списке выбора.
#[cfg(target_os = "macos")]
fn sound_name(lang: Language, sound: NotificationSound) -> &'static str {
    match sound {
        NotificationSound::Default => lang.tr("settings.soundDefault"),
        NotificationSound::Subtle => lang.tr("settings.soundSubtle"),
        NotificationSound::Digital => lang.tr("settings.soundDigital"),
        NotificationSound::Glass => lang.tr("settings.soundGlass"),
        NotificationSound::Pulse => lang.tr("settings.soundPulse"),
        NotificationSound::None => lang.tr("settings.soundNone"),
    }
}

/// Возвращает ключ статуса локального кэша модели для подписи настроек.
fn dictation_cache_status_key(status: ModelCacheStatus) -> &'static str {
    match status {
        ModelCacheStatus::Unloaded => "desktop.general.dictationModelUnloaded",
        ModelCacheStatus::Warming => "desktop.general.dictationModelWarming",
        ModelCacheStatus::Loaded => "desktop.general.dictationModelLoaded",
        ModelCacheStatus::Busy => "desktop.general.dictationModelBusy",
        ModelCacheStatus::Unloading => "desktop.general.dictationModelUnloading",
    }
}

/// Собирает список звуков в порядке Electron.
#[cfg(target_os = "macos")]
fn sound_options(lang: Language, active: NotificationSound) -> impl Iterator<Item = OptionRow> {
    use NotificationSound::*;
    let definitions: [(_, _, fn(&mut PreferenceValues)); 6] = [
        ("profile-sound-default", Default, |value| {
            value.notification_sound = Default
        }),
        ("profile-sound-subtle", Subtle, |value| {
            value.notification_sound = Subtle
        }),
        ("profile-sound-digital", Digital, |value| {
            value.notification_sound = Digital
        }),
        ("profile-sound-glass", Glass, |value| {
            value.notification_sound = Glass
        }),
        ("profile-sound-pulse", Pulse, |value| {
            value.notification_sound = Pulse
        }),
        ("profile-sound-off", None, |value| {
            value.notification_sound = None
        }),
    ];
    definitions
        .into_iter()
        .map(move |(id, sound, choose)| OptionRow {
            id: id.into(),
            label: sound_name(lang, sound),
            subtitle: std::option::Option::None,
            active: active == sound,
            choose,
            preview: Some(sound),
        })
}

/// Возвращает подпись длительности на выбранном языке.
fn timeout_name(lang: Language, timeout: IdleTimeout) -> &'static str {
    match timeout {
        IdleTimeout::SixHours => lang.tr("settings.authIdleTimeout6h"),
        IdleTimeout::TwelveHours => lang.tr("settings.authIdleTimeout12h"),
        IdleTimeout::Day => lang.tr("settings.authIdleTimeout24h"),
        IdleTimeout::ThreeDays => lang.tr("settings.authIdleTimeout3d"),
        IdleTimeout::Week => lang.tr("settings.authIdleTimeout7d"),
        IdleTimeout::Never => lang.tr("settings.authIdleTimeoutNever"),
    }
}

/// Собирает список тайм-аутов в порядке длительности.
fn timeout_options(lang: Language, active: IdleTimeout) -> impl Iterator<Item = OptionRow> {
    use IdleTimeout::*;
    let definitions: [(_, _, fn(&mut PreferenceValues)); 6] = [
        ("profile-timeout-6h", SixHours, |value| {
            value.idle_timeout = SixHours
        }),
        ("profile-timeout-12h", TwelveHours, |value| {
            value.idle_timeout = TwelveHours
        }),
        ("profile-timeout-24h", Day, |value| value.idle_timeout = Day),
        ("profile-timeout-3d", ThreeDays, |value| {
            value.idle_timeout = ThreeDays
        }),
        ("profile-timeout-7d", Week, |value| {
            value.idle_timeout = Week
        }),
        ("profile-timeout-never", Never, |value| {
            value.idle_timeout = Never
        }),
    ];
    definitions
        .into_iter()
        .map(move |(id, timeout, choose)| OptionRow {
            id: id.into(),
            label: timeout_name(lang, timeout),
            subtitle: None,
            active: active == timeout,
            choose,
            #[cfg(target_os = "macos")]
            preview: None,
        })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{ModelCacheStatus, dictation_cache_status_key};

    /// Для каждого этапа прогрева или выгрузки выбирается отдельная подпись каталога.
    #[test]
    fn dictation_cache_statuses_have_distinct_localization_keys() {
        assert_eq!(
            dictation_cache_status_key(ModelCacheStatus::Unloaded),
            "desktop.general.dictationModelUnloaded"
        );
        assert_eq!(
            dictation_cache_status_key(ModelCacheStatus::Warming),
            "desktop.general.dictationModelWarming"
        );
        assert_eq!(
            dictation_cache_status_key(ModelCacheStatus::Loaded),
            "desktop.general.dictationModelLoaded"
        );
        assert_eq!(
            dictation_cache_status_key(ModelCacheStatus::Busy),
            "desktop.general.dictationModelBusy"
        );
        assert_eq!(
            dictation_cache_status_key(ModelCacheStatus::Unloading),
            "desktop.general.dictationModelUnloading"
        );
    }
}
