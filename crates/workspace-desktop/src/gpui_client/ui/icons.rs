//! Рисует встроенные иконки GPUI и подбирает ширину обводки для контурных SVG.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, Pixels, SharedString, Svg, prelude::*, px, svg};

/// Слот иконки в компактной кнопке.
pub(super) const BUTTON_ICON_SIZE: Pixels = px(16.);
/// Слот иконок в строке поиска каталога.
pub const SEARCH_ICON_SIZE: Pixels = px(18.);

/// Путь к многоцветному логотипу, доступному через ресурсы GPUI.
pub(super) const ORGANIZATION_LOGO: &str = "organization-fallback.svg";
const WEIGHTED_ICON_PREFIX: &str = "icon-weights/";
const REGULAR_STROKE: &str = " stroke-width=\"1.5\"";
const BACKGROUNDS: [(&str, &[u8]); 3] = [
    (
        "chat-backgrounds/mountains.svg",
        include_bytes!("../../../assets/chat-backgrounds/mountains.svg"),
    ),
    (
        "chat-backgrounds/sea.svg",
        include_bytes!("../../../assets/chat-backgrounds/sea.svg"),
    ),
    (
        "chat-backgrounds/forest.svg",
        include_bytes!("../../../assets/chat-backgrounds/forest.svg"),
    ),
];

/// Ширина обводки контурной иконки в сетке 24 × 24. При отрисовке она масштабируется вместе со слотом.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IconWeight {
    Light, // Обводка 1,25 единицы.
    #[default]
    Regular, // Общая обводка 1,5 единицы.
    Bold,  // Обводка 2 единицы.
}

impl IconWeight {
    /// Возвращает ширину обводки в единицах viewBox.
    pub const fn width(self) -> f32 {
        match self {
            Self::Light => 1.25,
            Self::Regular => 1.5,
            Self::Bold => 2.,
        }
    }

    /// Даёт стабильный сегмент пути для кеша растеризованных SVG в GPUI.
    const fn asset_key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Regular => "regular",
            Self::Bold => "bold",
        }
    }
}

/// Контурные SVG с общей корневой обводкой в итоговой системе координат.
const WEIGHTED_ICONS: [Icon; 7] = [
    Icon::MailFile,
    Icon::MailListChecks,
    Icon::MailSend,
    Icon::MessageTime,
    Icon::StatusEmojiActivities,
    Icon::StatusEmojiObjects,
    Icon::StatusEmojiSymbols,
];

// Одно имя ресурса используется и при отрисовке, и при поиске в AssetSource.
macro_rules! workspace_icons {
    ($($variant:ident => ($filename:literal, $description:literal)),+ $(,)?) => {
        /// Иконка из набора Workspace с поддержкой цвета GPUI.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Icon {
            $(#[doc = $description] $variant,)+
        }

        impl Icon {
            /// Находит путь внутри встроенного набора Workspace.
            pub const fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("icons/", $filename),)+
                }
            }

            /// Рисует иконку стандартной толщины в квадратном слоте указанного размера.
            pub fn element(self, size: Pixels, color: Hsla) -> Svg {
                self.element_with_weight(size, color, IconWeight::Regular)
            }
        }

        impl WorkspaceAssets {
            /// Возвращает байты исходного встроенного SVG по каноническому пути.
            fn svg(path: &str) -> Option<&'static [u8]> {
                match path {
                    $(p if p == Icon::$variant.path() => Some(include_bytes!(concat!("../../../assets/icons/", $filename))),)+
                    ORGANIZATION_LOGO => Some(include_bytes!("../../../assets/organization-fallback.svg")),
                    _ => BACKGROUNDS.iter().find(|(name, _)| *name == path).map(|(_, bytes)| *bytes),
                }
            }
        }

        impl AssetSource for WorkspaceAssets {
            /// Возвращает встроенную иконку, фон или изображение эмодзи.
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                if let Some(glyph) = path.strip_prefix("emoji/") {
                    return Ok(super::super::emoji_data::find(glyph)
                        .map(|emoji| Cow::Borrowed(emoji.png())));
                }
                if let Some(variant) = path.strip_prefix(WEIGHTED_ICON_PREFIX) {
                    return Ok(svg_with_weight(variant).map(Cow::Owned));
                }
                Ok(Self::svg(path).map(Cow::Borrowed))
            }

            /// Перечисляет встроенные SVG под запрошенным путём.
            fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
                let prefix = path.trim_end_matches('/');
                let paths = [ORGANIZATION_LOGO, $(Icon::$variant.path()),+];
                Ok(paths.into_iter().chain(BACKGROUNDS.iter().map(|(name, _)| *name)).filter(|file| {
                    prefix.is_empty() || *file == prefix || file.strip_prefix(prefix).is_some_and(|suffix| suffix.starts_with('/'))
                }).map(Into::into).collect())
            }
        }
    };
}

/// Источник иконок для `Application::with_assets` рабочего клиента и галереи.
#[derive(Default)]
pub struct WorkspaceAssets;

impl Icon {
    /// Проверяет, поддерживает ли исходный SVG замену ширины обводки.
    pub fn supports_custom_weight(self) -> bool {
        WEIGHTED_ICONS.contains(&self)
    }

    /// Возвращает путь выбранной толщины для GPUI. Для залитых иконок берёт исходный SVG.
    pub fn path_with_weight(self, weight: IconWeight) -> SharedString {
        if weight == IconWeight::Regular || !self.supports_custom_weight() {
            return self.path().into();
        }
        format!(
            "{WEIGHTED_ICON_PREFIX}{}/{}",
            weight.asset_key(),
            self.path()
        )
        .into()
    }

    /// Рисует иконку в заданном слоте с выбранной толщиной, если SVG поддерживает её замену.
    pub fn element_with_weight(self, size: Pixels, color: Hsla, weight: IconWeight) -> Svg {
        svg()
            .path(self.path_with_weight(weight))
            .size(size)
            .flex_none()
            .text_color(color)
    }
}

/// Подставляет ширину в корневой атрибут SVG. GPUI кеширует каждый вариант по своему пути.
fn svg_with_weight(variant: &str) -> Option<Vec<u8>> {
    let (key, path) = variant.split_once('/')?;
    let weight = [IconWeight::Light, IconWeight::Bold]
        .into_iter()
        .find(|weight| weight.asset_key() == key)?;
    if !WEIGHTED_ICONS.iter().any(|icon| icon.path() == path) {
        return None;
    }
    let svg = std::str::from_utf8(WorkspaceAssets::svg(path)?).ok()?;
    let attribute = format!(" stroke-width=\"{}\"", weight.width());
    Some(svg.replacen(REGULAR_STROKE, &attribute, 1).into_bytes())
}

#[cfg(test)]
mod tests;

workspace_icons! {
    Command => ("command.svg", "Горячие клавиши."),
    ChatBubble => ("chat_bubble.svg", "Действие при клике по чату."),
    VolumeUp => ("volume_up.svg", "Звук уведомлений."),
    DesktopWindows => ("desktop_windows.svg", "Системный режим или Dock."),
    Language => ("language.svg", "Язык интерфейса."),
    DeleteHistory => ("delete_history.svg", "Автоматический выход после неактивности."),
    Account => ("account_circle.svg", "Аккаунт или пользователь без фотографии."),
    Add => ("add.svg", "Создание элемента."),
    At => ("at.svg", "Уведомления об упоминаниях."),
    Attach => ("attach.svg", "Выбор файла."),
    AttachmentRetry => ("attachment-retry.svg", "Повторная загрузка вложения."),
    AttachmentUploadError => ("attachment-upload-error.svg", "Ошибка загрузки вложения."),
    Bell => ("bell.svg", "Уведомления."),
    BellOff => ("bell_off.svg", "Уведомления выключены."),
    Check => ("check.svg", "Сервер принял сообщение."),
    BusinessCenter => ("business_center.svg", "Команда или должность."),
    Calendar => ("calendar.svg", "Календарь или дата в профиле."),
    CalendarNext => ("calendar-next.svg", "Переход между месяцами календаря."),
    Celebration => ("celebration.svg", "День рождения."),
    Chat => ("chat_bubble.svg", "Мессенджер или личный разговор."),
    ChatLock => ("chat_lock.svg", "Защищённый канал в шапке разговора."),
    Channels => ("channels.svg", "Системная папка каналов."),
    ChevronDown => ("chevron-down.svg", "Раскрытый раздел."),
    ChevronLeft => ("chevron-left.svg", "Назад к предыдущему экрану."),
    ChevronRight => ("chevron-right.svg", "Свёрнутый раздел."),
    ChevronUp => ("chevron-up.svg", "Свернуть открытый раздел."),
    Close => ("close.svg", "Закрытие или очистка поля."),
    Copy => ("copy.svg", "Копирование текста."),
    DashboardCustomize => ("dashboard_customize.svg", "Сервер текущего аккаунта."),
    Delete => ("delete.svg", "Очистка или удаление."),
    Download => ("download.svg", "Загрузка обновления."),
    Draw => ("draw.svg", "Внешний вид приложения."),
    DoneAll => ("done_all.svg", "Подтверждённая отправка."),
    Error => ("error.svg", "Ошибка действия."),
    Warning => ("warning.svg", "Предупреждение в служебном событии."),
    EncryptedSpoiler => ("encrypted_spoiler.svg", "Защищённый фрагмент сообщения."),
    Envelope => ("mail.svg", "Почта, входящие и адрес электронной почты."),
    Folder => ("folder.svg", "Папка разговоров."),
    FolderOpen => ("folder_open.svg", "Выбранная папка."),
    Folders => ("folders.svg", "Все чаты."),
    FolderList => ("more.svg", "Быстрый выбор папки."),
    More => ("more_vert.svg", "Дополнительные действия."),
    Pending => ("schedule.svg", "Отправка ожидает подтверждения."),
    CallExpand => ("call-expand.svg", "Развернуть звонок."),
    CallRestore => ("call-restore.svg", "Вернуться к звонку."),
    CallScreen => ("call-screen.svg", "Демонстрация экрана."),
    CallCamera => ("call-camera.svg", "Камера звонка."),
    CallCameraOff => ("call-camera-off.svg", "Выключенная камера звонка."),
    CallMicrophone => ("call-microphone.svg", "Микрофон звонка."),
    CallMicrophoneOff => ("call-microphone-off.svg", "Выключенный микрофон звонка."),
    CallHangup => ("call-hangup.svg", "Завершение звонка."),
    Microphone => ("microphone.svg", "Начать локальную диктовку."),
    MessageTime => ("message-time.svg", "Время, указанное в сообщении."),
    Pin => ("pin.svg", "Закреплённый разговор."),
    Profile => ("profile.svg", "Личные разговоры."),
    GlobeLocation => ("globe_location_pin.svg", "Часовой пояс."),
    Group => ("group.svg", "Тип аккаунта."),
    Handshake => ("handshake.svg", "Руководитель."),
    Home => ("home.svg", "Переход к избранному."),
    HomeFilled => ("home_filled.svg", "Цветная карточка избранного."),
    ActivityInbox => ("activity-inbox.svg", "Входящие в панели активности."),
    ActivityMarked => ("marker.svg", "Цветная карточка отмеченных сообщений."),
    ActivityMarkedCompact => ("marker_outline.svg", "Компактный переход к отмеченным сообщениям."),
    ActivityMentions => ("at.svg", "Переход к упоминаниям."),
    ActivityDrafts => ("drafts.svg", "Цветная карточка черновиков."),
    ActivityDraftsCompact => ("drafts_compact.svg", "Компактный переход к черновикам."),
    Image => ("image.svg", "Выбрать фото из галереи."),
    GalleryPhoto => ("image.svg", "Фотографии из истории разговора."),
    GalleryVideo => ("videos.svg", "Видео из истории разговора."),
    GalleryFile => ("gallery-file.svg", "Файлы из истории разговора."),
    GalleryLink => ("gallery-link.svg", "Веб-ссылки из истории разговора."),
    Info => ("info.svg", "Дополнительные сведения."),
    Links => ("links.svg", "Ссылка на профиль."),
    Logout => ("logout.svg", "Выход из аккаунта."),
    MailInventory => ("mail-inventory.svg", "Архив почты."),
    MailReport => ("mail-report.svg", "Спам почты."),
    MailSend => ("mail-send.svg", "Отправленные письма."),
    MailSearch => ("mail-search.svg", "Значок почты."),
    MailInbox => ("mail-inbox.svg", "Значок почты."),
    MailStar => ("mail-star.svg", "Значок почты."),
    MailDraft => ("mail-draft.svg", "Значок почты."),
    MailDelete => ("mail-delete.svg", "Значок почты."),
    MailFile => ("mail-file.svg", "Файл письма."),
    MailListChecks => ("mail-list-checks.svg", "Выбор писем."),
    MailTune => ("mail-tune.svg", "Фильтры почты."),
    MailSmile => ("mail-smile.svg", "Реакция на письмо."),
    MailComposeFormatSize => ("mail-compose-format-size.svg", "Инструмент письма."),
    MailComposeArrowDown => ("mail-compose-arrow-down.svg", "Инструмент письма."),
    MailComposeColor => ("mail-compose-color.svg", "Инструмент письма."),
    MailComposeAlignCenter => ("mail-compose-align-center.svg", "Инструмент письма."),
    MailComposeBold => ("mail-compose-bold.svg", "Инструмент письма."),
    MailComposeItalic => ("mail-compose-italic.svg", "Инструмент письма."),
    MailComposeNumbered => ("mail-compose-numbered.svg", "Инструмент письма."),
    MailComposeBulleted => ("mail-compose-bulleted.svg", "Инструмент письма."),
    MailComposeSplitArrow => ("mail-compose-split-arrow.svg", "Инструмент письма."),
    MailComposeLink => ("mail-compose-link.svg", "Инструмент письма."),
    MailComposeEmoji => ("mail-compose-emoji.svg", "Инструмент письма."),
    MailComposeMention => ("mail-compose-mention.svg", "Инструмент письма."),
    MailComposeSchedule => ("mail-compose-schedule.svg", "Инструмент письма."),
    MailComposeMinimize => ("mail-compose-minimize.svg", "Инструмент письма."),
    MailComposePanZoom => ("mail-compose-pan-zoom.svg", "Инструмент письма."),
    MailComposeDrive => ("mail-compose-drive.svg", "Инструмент письма."),
    MailComposeCalendarAdd => ("mail-compose-calendar-add.svg", "Инструмент письма."),
    MailComposeImages => ("mail-compose-images.svg", "Инструмент письма."),
    MailComposeInkPen => ("mail-compose-ink-pen.svg", "Инструмент письма."),
    MailComposeUnderline => ("mail-compose-underline.svg", "Инструмент письма."),
    MailComposeStrike => ("mail-compose-strike.svg", "Инструмент письма."),
    MailComposeIndentDecrease => ("mail-compose-indent-decrease.svg", "Инструмент письма."),
    MailComposeIndentIncrease => ("mail-compose-indent-increase.svg", "Инструмент письма."),
    MailComposeQuote => ("mail-compose-quote.svg", "Инструмент письма."),
    MailComposeCode => ("mail-compose-code.svg", "Инструмент письма."),
    MailComposeFunction => ("mail-compose-function.svg", "Инструмент письма."),
    MailComposePoll => ("mail-compose-poll.svg", "Инструмент письма."),
    MailComposeChecklist => ("mail-compose-checklist.svg", "Инструмент письма."),
    NewWindow => ("new_window.svg", "Открытие сведений."),
    PersonAdd => ("person_add.svg", "Добавление участника."),
    Phone => ("phone.svg", "Телефон или звонок."),
    Forward => ("forward.svg", "Переслать сообщение."),
    Plus => ("plus.svg", "Открыть список реакций."),
    Reply => ("reply.svg", "Ответить на сообщение."),
    Search => ("search.svg", "Поиск."),
    Star => ("star.svg", "Письмо добавлено в избранное."),
    StarOutline => ("star_outline.svg", "Добавить письмо в избранное."),
    SidePanel => ("side_panel.svg", "Открытие и закрытие правой панели."),
    Send => ("send.svg", "Отправка сообщения."),
    Stop => ("stop.svg", "Остановить локальную диктовку."),
    Settings => ("settings.svg", "Настройки."),
    InstantMix => ("instant_mix.svg", "Настройки защищённого чата."),
    Smile => ("smile.svg", "Эмодзи."),
    StatusSmile => ("sentiment_satisfied.svg", "Статус пользователя."),
    StatusEmojiSmileys => ("status-emoji-smileys.svg", "Смайлики и люди в выборе статуса."),
    StatusEmojiAnimals => ("status-emoji-animals.svg", "Животные и природа в выборе статуса."),
    StatusEmojiFood => ("status-emoji-food.svg", "Еда и напитки в выборе статуса."),
    StatusEmojiTravel => ("status-emoji-travel.svg", "Путешествия и места в выборе статуса."),
    StatusEmojiActivities => ("status-emoji-activities.svg", "Занятия в выборе статуса."),
    StatusEmojiObjects => ("status-emoji-objects.svg", "Предметы в выборе статуса."),
    StatusEmojiSymbols => ("status-emoji-symbols.svg", "Символы в выборе статуса."),
    StatusEmojiFlags => ("status-emoji-flags.svg", "Флаги в выборе статуса."),
    StatusEmojiRecent => ("status-emoji-recent.svg", "Недавние эмодзи в выборе статуса."),
    Stylus => ("border_color.svg", "Изменение профиля."),
    Topic => ("lists.svg", "Тема канала."),
    TopicFollow => ("topic_follow.svg", "Следить за темой."),
    NightTheme => ("bedtime.svg", "Тёмный режим оформления."),
    DayTheme => ("wb_sunny.svg", "Светлый режим оформления."),
    FolderLayout => ("folder_copy.svg", "Расположение папок."),
    StreamOrder => ("list_arrow.svg", "Порядок каналов и тем."),
    Background => ("image.svg", "Фон чата."),
    BackgroundAdd => ("plus.svg", "Добавление пользовательского фона."),
    ComposerToolbar => ("composer-bottom-panel-open.svg", "Скрытие инструментов форматирования."),
    ComposerToolbarExpand => ("composer-bottom-panel-close.svg", "Показ инструментов форматирования."),
    ComposerTime => ("composer-schedule.svg", "Вставка времени в сообщение."),
    ComposerLink => ("composer-add-link.svg", "Вставка ссылки."),
    ComposerBold => ("composer-format-bold.svg", "Жирный текст."),
    ComposerItalic => ("composer-format-italic.svg", "Курсив."),
    ComposerStrike => ("composer-strikethrough.svg", "Зачёркнутый текст."),
    ComposerNumberedList => ("composer-list-numbered.svg", "Нумерованный список."),
    ComposerBulletedList => ("lists.svg", "Маркированный список."),
    ComposerQuote => ("composer-chat-dashed.svg", "Цитата Markdown."),
    ComposerCodeBlock => ("composer-frame-source.svg", "Блок кода."),
    ComposerInlineCode => ("composer-inline-code.svg", "Код в строке."),
    ComposerSpoiler => ("composer-spoiler.svg", "Спойлер."),
}
