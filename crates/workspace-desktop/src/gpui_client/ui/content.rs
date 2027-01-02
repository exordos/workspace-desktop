//! Компоненты чатов: аватары, счётчики, строки каталога и пузыри сообщений.

use gpui::{
    AnyElement, App, Corners, Div, ElementId, FocusHandle, FontWeight, Hsla, ImageSource,
    ObjectFit, PathBuilder, Pixels, SharedString, Stateful, Window, canvas, div, img, point,
    prelude::*, px, relative, rgba,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    gpui_client::preferences::Language,
    platform::message_time::{CalendarDate, LocalTime},
};

use super::{
    Icon, MessageMetadataSize, Palette, TextRole,
    controls::activate,
    label,
    theme::{
        CONTROL_BORDER, MESSAGE_BUBBLE_RADIUS, PANEL_RADIUS, SURFACE_RADIUS, ellipsized_label,
        label_width,
    },
};

/// Показывает календарную дату из ISO-строки Workspace на языке профиля.
pub(in crate::gpui_client) fn profile_joined_date(
    value: &str,
    language: Language,
) -> Option<String> {
    LocalTime::system()
        .profile_date(value)
        .map(|date| calendar_date_label(date, language))
}

/// Подставляет местные календарные поля в шаблон языка аккаунта.
pub(in crate::gpui_client) fn calendar_date_label(
    date: CalendarDate,
    language: Language,
) -> String {
    let month_key = [
        "desktop.profile.joinedMonths.jan",
        "desktop.profile.joinedMonths.feb",
        "desktop.profile.joinedMonths.mar",
        "desktop.profile.joinedMonths.apr",
        "desktop.profile.joinedMonths.may",
        "desktop.profile.joinedMonths.jun",
        "desktop.profile.joinedMonths.jul",
        "desktop.profile.joinedMonths.aug",
        "desktop.profile.joinedMonths.sep",
        "desktop.profile.joinedMonths.oct",
        "desktop.profile.joinedMonths.nov",
        "desktop.profile.joinedMonths.dec",
    ][usize::from(date.month - 1)];
    language.tr_with(
        "desktop.profile.joinedDate",
        &[
            ("year", &date.year.to_string()),
            ("month", language.tr(month_key)),
            ("day", &date.day.to_string()),
        ],
    )
}

#[cfg(test)]
mod date_tests {
    use super::*;

    /// Использует подпись месяца и порядок частей даты из выбранного каталога.
    #[test]
    fn profile_joined_date_uses_locale_template() {
        let date = "2025-05-01";
        assert_eq!(
            profile_joined_date(date, Language::Ru).as_deref(),
            Some("1 мая 2025 г.")
        );
        assert_eq!(
            profile_joined_date(date, Language::En).as_deref(),
            Some("May 1, 2025")
        );
        assert_eq!(profile_joined_date("2025-13-01", Language::En), None);
    }
}

/// Размер аватара в пределах рабочего среза.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AvatarSize {
    Small, // 32 логических пикселя.
    #[default]
    Medium, // 40 логических пикселей.
}

/// Состояние присутствия, заданное экраном.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AvatarPresence {
    #[default]
    Hidden, // Индикатор не нужен.
    Online,  // Пользователь в сети.
    Away,    // Пользователь отошёл.
    Offline, // Пользователь вне сети.
}

/// Аватар из готового изображения, инициалов или заглушки.
pub struct Avatar {
    pub initials: SharedString, // Инициалы, рассчитанные экраном. Пустые показывают заглушку.
    pub image: Option<ImageSource>, // Квадратное изображение, подготовленное для круга аватара.
    pub size: AvatarSize,       // Размер слота в окне.
    pub presence: AvatarPresence, // Видимость и цвет индикатора.
}

impl Avatar {
    /// Создаёт аватар среднего размера по инициалам.
    pub fn from_initials(initials: impl Into<SharedString>) -> Self {
        Self {
            initials: initials.into(),
            image: None,
            size: AvatarSize::Medium,
            presence: AvatarPresence::Hidden,
        }
    }

    /// Рисует фиксированный круг. При загрузке изображения остаются инициалы.
    pub fn render(self, palette: Palette) -> Div {
        self.render_with_background(palette, None)
    }

    /// Рисует тот же аватар с цветом разговора под инициалами.
    pub(in crate::gpui_client) fn render_with_background(
        self,
        palette: Palette,
        background: Option<Hsla>,
    ) -> Div {
        let diameter = match self.size {
            AvatarSize::Small => 32.,
            AvatarSize::Medium => 40.,
        };
        self.render_at_with_background(palette, px(diameter), background)
    }

    /// Рисует аватар указанного размера и цвета для карточки профиля или канала.
    pub(in crate::gpui_client) fn render_at(
        self,
        palette: Palette,
        size: gpui::Pixels,
        background: gpui::Hsla,
    ) -> Div {
        self.render_at_with_background(palette, size, Some(background))
    }

    /// Сохраняет стандартную палитру или подбирает контраст для заданного цвета.
    pub(super) fn render_at_with_background(
        self,
        palette: Palette,
        size: gpui::Pixels,
        background: Option<Hsla>,
    ) -> Div {
        let (foreground, placeholder) = background.map_or_else(
            || (palette.text, palette.text_secondary),
            |color| {
                let foreground = avatar_foreground(color);
                (foreground, foreground)
            },
        );
        let presence = match self.presence {
            AvatarPresence::Hidden => None,
            AvatarPresence::Online => Some(palette.presence_online),
            AvatarPresence::Away => Some(palette.presence_away),
            AvatarPresence::Offline => Some(palette.text_muted),
        };
        let initials: String = self.initials.graphemes(true).take(2).collect();
        let avatar = div()
            .relative()
            .size(size)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_full()
            .overflow_hidden()
            .bg(background.unwrap_or(palette.background))
            .when(initials.trim().is_empty(), |avatar| {
                avatar.child(Icon::Account.element(px(20.), placeholder))
            })
            .when(!initials.trim().is_empty(), |avatar| {
                avatar.child(
                    label(
                        palette,
                        if size >= px(48.) {
                            TextRole::ProfileHeading
                        } else {
                            TextRole::Initials
                        },
                        initials,
                    )
                    .text_color(foreground),
                )
            })
            .children(self.image.map(|image| {
                // В GPUI границу картинки скругляет сама картинка.
                img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
            }))
            // Обводка поверх фотографии совпадает с контуром аватара без фото.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .border(CONTROL_BORDER)
                    .border_color(palette.border),
            );
        div()
            .relative()
            .size(size)
            .flex_none()
            .debug_selector(|| "avatar".into())
            .child(avatar)
            .children(presence.map(|color| {
                // Центр метки лежит на окружности под углом 45°, как в Electron.
                let inset = size * 0.1465 - px(6.);
                div()
                    .absolute()
                    .right(inset)
                    .bottom(inset)
                    .size(px(12.))
                    .rounded_full()
                    .border(px(2.))
                    .border_color(palette.background)
                    .bg(color)
            }))
    }
}

/// Выбирает чёрный или белый цвет инициалов по контрасту с цветным фоном.
fn avatar_foreground(background: Hsla) -> Hsla {
    let luminance = super::theme::relative_luminance(background);
    let contrast_with_black = (luminance + 0.05) / 0.05;
    let contrast_with_white = 1.05 / (luminance + 0.05);
    if contrast_with_black >= contrast_with_white {
        Hsla::black()
    } else {
        Hsla::white()
    }
}

/// Оформление счётчика непрочитанного.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadgeTone {
    Accent, // Обычный счётчик непрочитанного.
    Muted,  // Приглушённый разговор.
}

/// Рисует число непрочитанных или возвращает None для нуля.
pub fn unread_badge(palette: Palette, count: u64, tone: BadgeTone) -> Option<Div> {
    if count == 0 {
        return None;
    }
    let text = if count > 1_000 {
        format!("{}k+", count / 1_000)
    } else {
        count.to_string()
    };
    Some(badge(palette, text.into(), tone).debug_selector(|| "unread-badge".into()))
}

/// Рисует бейдж упоминания.
pub fn mention_badge(palette: Palette) -> Div {
    badge(palette, "@".into(), BadgeTone::Accent).debug_selector(|| "mention-badge".into())
}

/// Размещает текст внутри бейджа фиксированной высоты.
fn badge(palette: Palette, text: SharedString, tone: BadgeTone) -> Div {
    let (background, foreground) = match tone {
        BadgeTone::Accent => (palette.unread, palette.badge_text),
        BadgeTone::Muted => (palette.unread_muted, palette.muted_badge_text),
    };
    div()
        .h(px(20.))
        .min_w(px(20.))
        .px(px(6.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(background)
        .child(label(palette, TextRole::Badge, text).text_color(foreground))
}

/// Готовые сведения для превью последнего сообщения.
#[derive(Clone)]
pub struct ChatRowPreview {
    pub sender: Option<SharedString>, // Автор превью, если он нужен рядом с текстом.
    pub text: SharedString,           // Уже подготовленный короткий текст сообщения.
}

/// Строка чата с отдельной колонкой для времени и счётчиков.
pub struct ChatRow {
    pub id: ElementId,                    // Стабильный ключ строки, заданный экраном.
    pub avatar: Avatar,                   // Аватар или заглушка для этой строки.
    pub title: SharedString,              // Имя собеседника или название канала.
    pub preview: Option<ChatRowPreview>,  // Готовое превью или пустая вторая строка.
    pub time: Option<SharedString>,       // Время в формате, выбранном экраном.
    pub unread: Option<(u64, BadgeTone)>, // Число и стиль счётчика.
    pub mention: bool,                    // Показывать ли бейдж упоминания.
    pub selected: bool,                   // Открыт ли разговор в данный момент.
    pub disabled: bool,                   // Разрешил ли экран открывать этот разговор.
}

impl ChatRow {
    /// Рисует строку с сокращаемым текстом и сохраняет место для метаданных справа.
    pub fn render(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_with_action(palette, focus, None, on_activate)
    }

    /// Рисует строку канала с дополнительным индикатором раскрытия справа.
    pub fn render_with_action(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        action: Option<Div>,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_with_caption(palette, focus, action, None, on_activate)
    }

    /// Использует готовый элемент подписи в той же раскладке строки и её метаданных.
    pub(in crate::gpui_client) fn render_with_caption(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        action: Option<Div>,
        caption: Option<AnyElement>,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let row = div()
            .id(self.id)
            .w_full()
            .min_w_0()
            .min_h(px(60.))
            .px(px(9.))
            .py(px(9.))
            .flex()
            .gap(px(12.))
            .rounded(PANEL_RADIUS)
            .border(CONTROL_BORDER)
            .border_color(gpui::transparent_black())
            .bg(if self.selected {
                palette.card_selected
            } else {
                palette.card
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_start()
                    .child(self.avatar.render(palette)),
            )
            .child(Self::text_with_caption(
                palette,
                self.title,
                self.preview,
                caption,
            ))
            .children(Self::metadata(
                palette,
                self.time,
                self.unread,
                self.mention,
                action,
            ));
        if self.disabled {
            row
        } else {
            activate(
                row.hover(|style| style.bg(palette.card_hover))
                    .active(|style| style.bg(palette.card_selected)),
                focus,
                palette,
                on_activate,
            )
        }
    }

    /// Собирает сокращаемое название и превью для чата или вложенной темы.
    pub fn text(palette: Palette, title: SharedString, preview: Option<ChatRowPreview>) -> Div {
        Self::text_with_caption(palette, title, preview, None)
    }

    /// Объединяет название с готовой подписью или стандартной строкой.
    fn text_with_caption(
        palette: Palette,
        title: SharedString,
        preview: Option<ChatRowPreview>,
        caption: Option<AnyElement>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(
                ellipsized_label(palette, TextRole::Label, one_line(&title))
                    .debug_selector(|| "chat-row-title".into()),
            )
            .children(caption.or_else(|| {
                preview.map(|preview| {
                    let text = match preview.sender {
                        Some(sender) => format!("{sender}: {}", preview.text),
                        None => preview.text.to_string(),
                    };
                    ellipsized_label(palette, TextRole::Caption, one_line(&text))
                        .debug_selector(|| "chat-row-preview".into())
                        .into_any_element()
                })
            }))
    }

    /// Размещает индикаторы над временем; ширина колонки защищена от длинных имён.
    pub fn metadata(
        palette: Palette,
        time: Option<SharedString>,
        unread: Option<(u64, BadgeTone)>,
        mention: bool,
        action: Option<Div>,
    ) -> Option<Div> {
        let badge = unread.and_then(|(count, tone)| unread_badge(palette, count, tone));
        if time.is_none() && badge.is_none() && !mention && action.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .min_w(px(40.))
                .items_end()
                .justify_between()
                .debug_selector(|| "chat-row-metadata".into())
                .child(
                    div()
                        .flex()
                        .min_h(px(20.))
                        .items_center()
                        .gap(px(4.))
                        .children(mention.then(|| mention_badge(palette)))
                        .children(badge)
                        .children(action),
                )
                .children(time.map(|time| {
                    label(palette, TextRole::Caption, time)
                        .whitespace_nowrap()
                        .debug_selector(|| "chat-row-time".into())
                })),
        )
    }
}

/// Заменяет переводы строк пробелами, чтобы превью не увеличивало карточку.
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// Размер значка статуса в пузыре.
const MESSAGE_STATUS_SIZE: Pixels = px(16.);
/// Зазор между временем и значком статуса.
const MESSAGE_METADATA_GAP: Pixels = px(4.);

/// Значок статуса исходящего сообщения, заданный экраном разговора.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryMark {
    Pending,   // Запись отправляется или ещё не дошла до сети.
    Sent,      // Сервер принял сообщение.
    Delivered, // Сообщение дошло до получателя.
    Read,      // Получатель прочитал сообщение.
    Failed,    // Ошибка доставки.
    Unknown,   // Результат отправки пока не удалось подтвердить.
}

/// Пузырь одного сообщения. Экран передаёт роли, время и статус отправки.
pub struct MessageBubble {
    pub author: Option<SharedString>,   // Имя автора в начале группы.
    pub body: SharedString,             // Текст, подготовленный экраном.
    pub time: Option<SharedString>,     // Готовая подпись времени.
    pub own: bool,                      // Исходящее сообщение выровнено вправо.
    pub delivery: Option<DeliveryMark>, // Статус исходящего сообщения.
}

/// Определяет раскладку тела бабла или подписи под медиа.
#[allow(dead_code)]
pub(in crate::gpui_client) enum BubbleContent {
    Inline(AnyElement),     // Текст может перейти на безопасную строку времени.
    InlineTail(AnyElement), // Последняя строка оставляет место для метаданных.
    ReactionFooter {
        content: Option<AnyElement>, // Тело может отсутствовать у одиночного медиа.
        reactions: Vec<AnyElement>,  // Чипы занимают левую часть нижнего ряда.
    },
    Blocks {
        content: AnyElement, // Самостоятельные карточки занимают всю ширину тела.
    },
}

impl BubbleContent {
    /// Расставляет содержимое и время в выбранной раскладке.
    fn render(self, metadata: Option<Div>) -> Div {
        match self {
            Self::Inline(content) => message_body(content, metadata, false),
            Self::InlineTail(content) => message_body(content, metadata, true),
            Self::ReactionFooter { content, reactions } => {
                message_blocks(content, reactions, metadata, true)
            }
            Self::Blocks { content } => message_blocks(Some(content), Vec::new(), metadata, false),
        }
    }
}

impl MessageBubble {
    /// Горизонтальные поля подписи и карточек файлов под медиа.
    pub(in crate::gpui_client) const MEDIA_CAPTION_PADDING_X: Pixels = px(12.);

    /// Рисует отдельный пузырь и переносит длинное сообщение по доступной ширине.
    pub fn render(self, palette: Palette) -> Div {
        self.render_with_content(palette, None, true, None, None, false)
    }

    /// Укладывает подготовленное тело и прикрепляет наложение к общему пузырю.
    pub(in crate::gpui_client) fn render_with_content(
        self,
        palette: Palette,
        content: Option<BubbleContent>,
        ends_group: bool,
        accessory: Option<AnyElement>,
        overlay: Option<AnyElement>,
        full_width: bool,
    ) -> Div {
        let metadata = self.metadata(palette, false);
        let body = match content {
            Some(content) => content.render(metadata),
            None => message_body(self.plain_body(palette), metadata, false),
        };
        self.render_frame(palette, body, ends_group, accessory, overlay, full_width)
    }

    /// Расставляет скругления только на углах, где медиа совпадает с краем пузыря.
    pub(in crate::gpui_client) fn media_corners(
        &self,
        ends_group: bool,
        has_footer: bool,
    ) -> Corners<Pixels> {
        let mut corners = message_bubble_radii(self.own, ends_group);
        if self.author.is_some() {
            corners.top_left = px(0.);
            corners.top_right = px(0.);
        }
        if has_footer {
            corners.bottom_left = px(0.);
            corners.bottom_right = px(0.);
        }
        corners
    }

    /// Прижимает медиа к краям бабла и ограничивает подпись шириной поверхности.
    pub(in crate::gpui_client) fn render_with_media(
        self,
        palette: Palette,
        media: Div,
        caption: Option<BubbleContent>,
        preferred_width: Option<Pixels>,
        ends_group: bool,
        accessory: Option<AnyElement>,
        overlay: Option<AnyElement>,
    ) -> Div {
        // При реакциях время уходит под медиа, чтобы не вставать над чипами.
        let time_on_media = caption.is_none();
        let metadata = self.metadata(palette, time_on_media);
        let (media_metadata, caption_metadata) = if time_on_media {
            (metadata, None)
        } else {
            (None, metadata)
        };
        let surface = self.surface(palette, ends_group);
        // История передаёт ширину фото с учётом соседних карточек файлов.
        let bubble = match preferred_width {
            Some(width) => surface.w(width),
            None => surface.w_full(),
        }
        .children(
            self.author_label(palette)
                .map(|author| author.px(px(12.)).pt(px(8.)).pb_1()),
        )
        .child(media.relative().children(media_metadata.map(media_time)))
        .children(caption.map(|caption| {
            let has_tail = matches!(caption, BubbleContent::InlineTail(_));
            let caption = match caption {
                // Интерактивный текст не задаёт ширину сам, поэтому отдаём ему свободное место.
                BubbleContent::Inline(content) => BubbleContent::Inline(
                    div().flex_1().min_w_0().child(content).into_any_element(),
                ),
                BubbleContent::InlineTail(content) => BubbleContent::InlineTail(
                    div().flex_1().min_w_0().child(content).into_any_element(),
                ),
                blocks => blocks,
            };
            let rendered = caption.render(caption_metadata);
            if has_tail {
                div()
                    .px(Self::MEDIA_CAPTION_PADDING_X)
                    .py(px(8.))
                    .child(rendered)
            } else {
                rendered.px(Self::MEDIA_CAPTION_PADDING_X).py(px(8.))
            }
        }))
        .children(accessory.map(|accessory| {
            div()
                .px(px(12.))
                .pb(px(8.))
                .when(time_on_media, |footer| footer.pt(px(8.)))
                .child(accessory)
        }))
        .children(overlay)
        .debug_selector(|| "history-media-bubble".into());
        self.align(bubble)
    }

    /// Показывает самостоятельное медиа с плашкой времени и действиями поверх.
    pub(in crate::gpui_client) fn render_standalone_media(
        &self,
        id: ElementId,
        palette: Palette,
        media: AnyElement,
        width: Pixels,
        metadata_in_footer: bool,
        accessory: Option<AnyElement>,
        overlay: Option<AnyElement>,
    ) -> Div {
        let failure_caption = match self.delivery {
            Some(DeliveryMark::Failed | DeliveryMark::Unknown) => self.time.clone(),
            _ => None,
        };
        let time = (!metadata_in_footer)
            .then(|| self.metadata(palette, true))
            .flatten()
            .map(|time| {
                media_time(time)
                    .max_w(relative(0.9))
                    .id("media-time")
                    .when_some(failure_caption, |time, caption| {
                        time.tooltip(move |_, cx| {
                            super::popup::tooltip(palette, caption.clone(), cx)
                        })
                    })
            });
        self.align(
            div()
                .id(id)
                .relative()
                .w(width)
                .max_w(relative(0.88))
                .min_w_0()
                .child(div().relative().child(media).children(time))
                .children(accessory)
                .children(overlay)
                .debug_selector(|| "history-sticker-message".into()),
        )
    }

    /// Размещает реакции и метаданные одним нижним рядом специальных карточек.
    pub(in crate::gpui_client) fn reaction_footer(
        &self,
        palette: Palette,
        reactions: Vec<AnyElement>,
    ) -> Div {
        message_blocks(None, reactions, self.metadata(palette, false), true)
            .px(px(12.))
            .pb(px(8.))
    }

    /// Готовит одинаковый текстовый элемент для обычного и раскрытого пузыря.
    fn plain_body(&self, palette: Palette) -> Div {
        label(palette, TextRole::Body, self.body.clone())
            .min_w_0()
            .max_w_full()
    }

    /// Собирает фон, автора и выбранную раскладку тела в общий пузырь.
    fn render_frame(
        self,
        palette: Palette,
        body: Div,
        ends_group: bool,
        accessory: Option<AnyElement>,
        overlay: Option<AnyElement>,
        full_width: bool,
    ) -> Div {
        let bubble = self
            .surface(palette, ends_group)
            .when(full_width, |bubble| bubble.w_full())
            .px(px(12.))
            .py(px(8.))
            .children(self.author_label(palette).map(|author| author.mb_1()))
            .child(body)
            .children(accessory)
            .children(overlay);
        self.align(bubble)
    }

    /// Показывает время и статус с цветом фона текста или кадра.
    pub(in crate::gpui_client) fn metadata(&self, palette: Palette, on_media: bool) -> Option<Div> {
        let color = if on_media {
            rgba(0xffffffff).into()
        } else {
            palette.message_time
        };
        let status = self.delivery.filter(|_| self.own).map(|state| match state {
            DeliveryMark::Pending | DeliveryMark::Unknown => {
                Icon::Pending.element(MESSAGE_STATUS_SIZE, color)
            }
            DeliveryMark::Sent => Icon::Check.element(MESSAGE_STATUS_SIZE, color),
            DeliveryMark::Delivered => Icon::DoneAll.element(MESSAGE_STATUS_SIZE, color),
            DeliveryMark::Read => Icon::DoneAll.element(
                MESSAGE_STATUS_SIZE,
                if on_media { color } else { palette.accent },
            ),
            DeliveryMark::Failed => Icon::Error.element(
                MESSAGE_STATUS_SIZE,
                if on_media { color } else { palette.danger },
            ),
        });
        (self.time.is_some() || status.is_some()).then(|| {
            div()
                .ml_auto()
                .flex()
                .flex_none()
                .items_center()
                .gap(MESSAGE_METADATA_GAP)
                .children(self.time.clone().map(|time| {
                    label(palette, TextRole::Caption, time)
                        .text_color(color)
                        .whitespace_nowrap()
                        .when(on_media, |label| label.min_w_0().truncate())
                }))
                .children(status)
                .debug_selector(|| "message-meta".into())
        })
    }

    /// Измеряет время и статус в единицах раскладки GPUI.
    pub(in crate::gpui_client) fn metadata_size(
        &self,
        palette: Palette,
        window: &Window,
    ) -> Option<MessageMetadataSize> {
        let time_width = self
            .time
            .as_ref()
            .map(|time| label_width(palette, TextRole::Caption, time, window));
        let status = self.own && self.delivery.is_some();
        let time_height = self
            .time
            .as_ref()
            .map(|_| TextRole::Caption.style(palette).1);
        (time_width.is_some() || status).then(|| MessageMetadataSize {
            width: time_width.unwrap_or(px(0.))
                + if status { MESSAGE_STATUS_SIZE } else { px(0.) }
                + if time_width.is_some() && status {
                    MESSAGE_METADATA_GAP
                } else {
                    px(0.)
                },
            height: time_height.unwrap_or(px(0.)).max(if status {
                MESSAGE_STATUS_SIZE
            } else {
                px(0.)
            }),
        })
    }

    /// Ограничивает ширину сообщения и подставляет цвет отправителя.
    fn surface(&self, palette: Palette, ends_group: bool) -> Div {
        let fill = if self.own {
            palette.message_own
        } else {
            palette.message
        };
        let surface = message_bubble_surface(self.own, ends_group)
            .relative()
            .max_w(relative(0.88))
            .min_w_0()
            .shadow_sm()
            .debug_selector(|| "message-bubble-surface".into())
            .bg(fill);
        with_message_tail(surface, self.own, fill, ends_group)
    }

    /// Показывает автора внутри пузыря в начале обычной группы.
    pub(super) fn author_label(&self, palette: Palette) -> Option<Div> {
        self.author.as_ref().map(|author| {
            message_author(palette, author).debug_selector(|| "message-bubble-author".into())
        })
    }

    /// Выносит имя автора над защищённым сообщением или самостоятельным медиа.
    pub(in crate::gpui_client) fn take_author_header(&mut self, palette: Palette) -> Option<Div> {
        let author = self.author.take()?;
        Some(
            message_author(palette, &author)
                .max_w(relative(0.88))
                .text_color(palette.text_secondary)
                .debug_selector(|| "message-bubble-external-author".into()),
        )
    }

    /// Оставляет входящие слева и исходящие справа в ширине той же строки.
    pub(super) fn align(&self, bubble: impl IntoElement) -> Div {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .when(self.own, |row| row.justify_end())
            .child(bubble)
    }
}

/// Добавляет хвост к краю поверхности последнего сообщения, сохраняя её размер.
pub(in crate::gpui_client) fn with_message_tail(
    surface: Div,
    own: bool,
    fill: Hsla,
    ends_group: bool,
) -> Div {
    let tail = ends_group.then(|| {
        div()
            .absolute()
            .bottom_0()
            .when(own, |tail| tail.right(px(-8.)))
            .when(!own, |tail| tail.left(px(-8.)))
            .w(px(16.))
            .h(px(12.))
            .debug_selector(|| "message-bubble-tail".into())
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        // Восемь пикселей перекрывают скругление поверхности.
                        let x = |offset: Pixels| {
                            if own {
                                bounds.right() - offset
                            } else {
                                bounds.left() + offset
                            }
                        };
                        let y = |offset: Pixels| bounds.top() + offset;
                        let mut shape = PathBuilder::fill();
                        shape.move_to(point(x(px(16.)), y(px(0.))));
                        shape.line_to(point(x(px(16.)), y(px(12.))));
                        shape.line_to(point(x(px(0.)), y(px(12.))));
                        shape.cubic_bezier_to(
                            point(x(px(8.)), y(px(0.))),
                            point(x(px(5.)), y(px(12.))),
                            point(x(px(8.)), y(px(7.))),
                        );
                        shape.line_to(point(x(px(16.)), y(px(0.))));
                        shape.close();
                        if let Ok(path) = shape.build() {
                            window.paint_path(path, fill);
                        }
                    },
                )
                .size_full(),
            )
    });
    surface.relative().children(tail)
}

/// Кладёт время и статус в правый нижний угол медиа на читаемую подложку.
fn media_time(metadata: Div) -> Div {
    metadata
        .absolute()
        .right_2()
        .bottom_2()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(rgba(0x000000a6))
        .debug_selector(|| "history-media-time".into())
}

/// Рисует имя автора одной компактной строкой.
fn message_author(palette: Palette, author: &str) -> Div {
    label(palette, TextRole::Caption, one_line(author))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.accent)
        .truncate()
}

/// Размещает подпись и время в одной строке, когда для них достаточно места.
fn message_body(content: impl IntoElement, metadata: Option<Div>, has_tail: bool) -> Div {
    if has_tail {
        return div()
            .relative()
            .min_w_0()
            .child(content)
            .children(metadata.map(|time| time.absolute().right_0().bottom_0()))
            .debug_selector(|| "message-body".into());
    }
    div()
        .flex()
        .flex_wrap()
        .items_end()
        .gap_x(px(8.))
        .gap_y(px(2.))
        .child(content)
        .children(metadata)
}

/// Ставит нижний ряд после тела. У текста с реакциями переносит только чипы.
fn message_blocks(
    content: Option<AnyElement>,
    reactions: Vec<AnyElement>,
    metadata: Option<Div>,
    wrap_chips_only: bool,
) -> Div {
    // Время закрепляется в правом нижнем углу общего ряда реакций.
    let wrap_chips_only = wrap_chips_only || !reactions.is_empty();
    let footer = (!reactions.is_empty() || metadata.is_some()).then(|| {
        let row = div()
            .flex()
            .min_w_0()
            .items_end()
            .mt_1()
            .debug_selector(|| "message-block-footer".into());
        let metadata = metadata.map(|time| {
            time.when(!wrap_chips_only, |time| time.pl_1())
                .debug_selector(|| "message-block-footer-time".into())
        });
        if wrap_chips_only {
            // Сначала отдаём время и статус правому углу, а чипам оставляем остальную ширину.
            row.gap_2()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .flex_wrap()
                        .min_w_0()
                        .gap_1()
                        .children(reactions),
                )
                .children(metadata)
        } else {
            row.flex_wrap()
                .gap_1()
                .children(reactions)
                .children(metadata)
        }
    });
    // У flex-колонки GPUI сначала измеряет текст в нулевой ширине. Блочная
    // раскладка берёт естественную ширину текста до переноса по границе бабла.
    div().min_w_0().children(content).children(footer)
}

/// Уменьшает радиус со стороны автора, чтобы соседние пузыри выглядели как группа.
fn message_bubble_surface(own: bool, ends_group: bool) -> Div {
    let corners = message_bubble_radii(own, ends_group);
    div()
        .rounded_tl(corners.top_left)
        .rounded_tr(corners.top_right)
        .rounded_bl(corners.bottom_left)
        .rounded_br(corners.bottom_right)
}

/// Возвращает общую форму для фона пузыря и крайних кадров альбома.
fn message_bubble_radii(own: bool, ends_group: bool) -> Corners<Pixels> {
    let mut radii = Corners::all(MESSAGE_BUBBLE_RADIUS);
    let (top, bottom) = if own {
        (&mut radii.top_right, &mut radii.bottom_right)
    } else {
        (&mut radii.top_left, &mut radii.bottom_left)
    };
    if ends_group {
        *bottom = PANEL_RADIUS;
    } else {
        *top = SURFACE_RADIUS;
        *bottom = SURFACE_RADIUS;
    }
    radii
}

#[cfg(test)]
mod radius_tests {
    use super::*;

    #[cfg(feature = "gpui-test")]
    /// На широком окне пузырь использует 88% строки без потолка в 680 px.
    #[gpui::test]
    fn message_bubble_width_scales_on_ultrawide_windows(cx: &mut gpui::TestAppContext) {
        /// Рисует длинный текст, чтобы ширину задавал предел пузыря.
        struct WideMessage {
            own: bool,          // Направление проверяемого сообщения.
            body: SharedString, // Текст, задающий естественную ширину пузыря.
            media: bool,        // Включает пример медиа вместо текстового содержимого.
        }
        impl gpui::Render for WideMessage {
            /// Собирает сообщение в ширине окна для измерения общего компонента.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let palette = Palette::for_window(window, cx);
                let bubble = MessageBubble {
                    author: None,
                    body: self.body.clone(),
                    time: Some("10:32".into()),
                    own: self.own,
                    delivery: Some(DeliveryMark::Read),
                };
                let rendered = if self.media {
                    bubble.render_with_media(
                        palette,
                        div()
                            .w(px(2400.))
                            .max_w_full()
                            .h(px(100.))
                            .debug_selector(|| "wide-message-media".into()),
                        None,
                        None,
                        true,
                        None,
                        None,
                    )
                } else {
                    bubble.render(palette)
                };
                div()
                    .size_full()
                    .child(rendered.debug_selector(|| "wide-message-row".into()))
            }
        }

        let (view, ui) = cx.add_window_view(|_, _| WideMessage {
            own: true,
            body: "Широкое сообщение. ".repeat(120).into(),
            media: false,
        });
        ui.simulate_resize(gpui::size(px(2400.), px(900.)));
        ui.run_until_parked();
        for own in [true, false] {
            ui.update(|_, app| {
                view.update(app, |message, cx| {
                    message.own = own;
                    cx.notify();
                });
            });
            ui.run_until_parked();
            let row = ui.debug_bounds("wide-message-row").unwrap();
            let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
            assert!(bubble.size.width > px(680.), "направление own={own}");
            assert!(
                bubble.size.width <= row.size.width * 0.88 + px(1.),
                "направление own={own}: bubble={:?}, row={:?}",
                bubble.size,
                row.size
            );
        }

        ui.update(|_, app| {
            view.update(app, |message, cx| {
                message.body = "Привет".into();
                cx.notify();
            });
        });
        ui.run_until_parked();
        let short = ui.debug_bounds("message-bubble-surface").unwrap();
        assert!(short.size.width < px(680.), "короткое сообщение: {short:?}");

        ui.update(|_, app| {
            view.update(app, |message, cx| {
                message.media = true;
                cx.notify();
            });
        });
        ui.run_until_parked();
        let row = ui.debug_bounds("wide-message-row").unwrap();
        let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
        let media = ui.debug_bounds("wide-message-media").unwrap();
        assert!(bubble.size.width <= row.size.width * 0.88 + px(1.));
        assert!(media.size.width <= bubble.size.width + px(1.));

        ui.update(|_, app| {
            view.update(app, |message, cx| {
                message.media = false;
                message.body = "Широкое сообщение. ".repeat(120).into();
                cx.notify();
            });
        });
        ui.simulate_resize(gpui::size(px(760.), px(900.)));
        ui.run_until_parked();
        let row = ui.debug_bounds("wide-message-row").unwrap();
        let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
        assert!(bubble.size.width <= row.size.width * 0.88 + px(1.));
    }

    #[cfg(feature = "gpui-test")]
    /// Перенос автора над узким входящим пузырём сохраняет ширину тела и место времени.
    #[gpui::test]
    fn message_bubble_keeps_external_author_and_time_in_narrow_row(cx: &mut gpui::TestAppContext) {
        /// Показывает короткое сообщение с именем, которое шире всей строки.
        struct IncomingMessage {
            external_author: bool, // Выбирает положение подписи в начале группы.
        }

        impl gpui::Render for IncomingMessage {
            /// Использует тот же пузырь внутри и с вынесенной подписью.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let palette = Palette::for_window(window, cx);
                let mut message = MessageBubble {
                    author: Some("Имя участника с длинной подписью ".repeat(4).into()),
                    body: "Короткий текст".into(),
                    time: Some("10:32".into()),
                    own: false,
                    delivery: None,
                };
                let author = self
                    .external_author
                    .then(|| message.take_author_header(palette))
                    .flatten();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(author)
                    .child(message.render(palette))
                    .debug_selector(|| "narrow-message-row".into())
            }
        }

        let (_, ui) = cx.add_window_view(|_, _| IncomingMessage {
            external_author: false,
        });
        ui.simulate_resize(gpui::size(px(220.), px(360.)));
        ui.run_until_parked();
        let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
        let inner_author = ui.debug_bounds("message-bubble-author").unwrap();
        assert!(inner_author.top() >= bubble.top());
        assert!(inner_author.bottom() <= bubble.bottom());
        assert!(ui.debug_bounds("message-bubble-external-author").is_none());

        // Новое окно исключает селекторы из старых кадров тестовой платформы.
        let (_, ui) = cx.add_window_view(|_, _| IncomingMessage {
            external_author: true,
        });
        ui.simulate_resize(gpui::size(px(220.), px(360.)));
        ui.run_until_parked();
        let row = ui.debug_bounds("narrow-message-row").unwrap();
        let bubble = ui.debug_bounds("message-bubble-surface").unwrap();
        let author = ui.debug_bounds("message-bubble-external-author").unwrap();
        let time = ui.debug_bounds("message-meta").unwrap();
        assert!(author.bottom() + px(4.) <= bubble.top());
        assert_eq!(author.left(), bubble.left());
        assert!(author.size.width <= row.size.width * 0.88 + px(1.));
        assert!(bubble.size.width <= row.size.width * 0.88 + px(1.));
        assert!(
            bubble.size.height <= px(40.),
            "время должно помещаться рядом с текстом"
        );
        assert!(time.top() >= bubble.top() && time.bottom() <= bubble.bottom());
        assert!(time.right() <= bubble.right());
        assert!(ui.debug_bounds("message-bubble-author").is_none());
    }

    #[cfg(feature = "gpui-test")]
    /// Текст сохраняет свою строку при переносе времени и статуса на следующий ряд.
    #[gpui::test]
    fn message_metadata_wraps_as_one_group_after_the_last_text_line(cx: &mut gpui::TestAppContext) {
        struct TailMessage {
            layout: Option<gpui::TextLayout>, // Фактическая разметка текста без резерва в строке.
        }

        impl gpui::Render for TailMessage {
            /// Рисует сообщение с шириной, которую ограничивает окно.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let palette = Palette::for_window(window, cx);
                let body: SharedString = "Первая строка\nТекст Текст".into();
                let message = MessageBubble {
                    author: None,
                    body: body.clone(),
                    time: Some("10:32".into()),
                    own: true,
                    delivery: Some(DeliveryMark::Read),
                };
                let metadata = message.metadata_size(palette, window).unwrap();
                let styled = gpui::StyledText::new(body.clone());
                self.layout = Some(styled.layout().clone());
                let content = super::super::text_role(palette, TextRole::Body)
                    .min_w_0()
                    .max_w_full()
                    .child(metadata.wrap(styled, body, Vec::new()))
                    .into_any_element();
                div().size_full().child(message.render_with_content(
                    palette,
                    Some(BubbleContent::InlineTail(content)),
                    true,
                    None,
                    None,
                    false,
                ))
            }
        }

        let (view, ui) = cx.add_window_view(|_, _| TailMessage { layout: None });
        for (window_width, wraps) in [(240., false), (165., true)] {
            ui.simulate_resize(gpui::size(px(window_width), px(640.)));
            ui.run_until_parked();
            let body = ui.debug_bounds("message-body").unwrap();
            let meta = ui.debug_bounds("message-meta").unwrap();
            ui.read(|app| {
                let layout = view.read(app).layout.as_ref().unwrap();
                assert_eq!(layout.len(), "Первая строка\nТекст Текст".len());
                let last = layout.position_for_index(layout.len()).unwrap();
                assert_eq!(last.y, layout.bounds().top() + layout.line_height());
                let line_bottom = last.y + layout.line_height();
                if wraps {
                    assert!(meta.top() >= line_bottom, "{meta:?}, {last:?}, {body:?}");
                    assert_eq!(body.bottom(), line_bottom + layout.line_height());
                } else {
                    assert!(meta.left() >= last.x + px(7.), "{meta:?}, {last:?}");
                    assert_eq!(body.bottom(), line_bottom);
                }
            });
            assert_eq!(meta.bottom(), body.bottom());
            assert_eq!(meta.right(), body.right());
        }
    }

    #[cfg(feature = "gpui-test")]
    /// Реальная полоса реакций переводит время в footer без скрытого резерва.
    #[gpui::test]
    fn narrow_reaction_footer_does_not_keep_tail_reserve(cx: &mut gpui::TestAppContext) {
        struct ReactionMessage;
        impl gpui::Render for ReactionMessage {
            /// Рисует короткое сообщение и чип реакции в узком окне.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let palette = Palette::for_window(window, cx);
                let message = MessageBubble {
                    author: None,
                    body: "Ок".into(),
                    time: Some("10:32".into()),
                    own: true,
                    delivery: Some(DeliveryMark::Sent),
                };
                let chip = div()
                    .w(px(40.))
                    .h(px(22.))
                    .flex_none()
                    .max_w_full()
                    .px(px(6.))
                    .child("👍 1")
                    .debug_selector(|| "test-reaction-chip".into())
                    .into_any_element();
                let reactions = vec![chip];
                let content = super::super::text_role(palette, TextRole::Body)
                    .child("Ок")
                    .debug_selector(|| "reaction-footer-body".into())
                    .into_any_element();
                message.render_with_content(
                    palette,
                    Some(BubbleContent::ReactionFooter {
                        content: Some(content),
                        reactions,
                    }),
                    true,
                    None,
                    None,
                    false,
                )
            }
        }

        let (_, ui) = cx.add_window_view(|_, _| ReactionMessage);
        ui.simulate_resize(gpui::size(px(350.), px(400.)));
        ui.run_until_parked();
        let body = ui.debug_bounds("reaction-footer-body").unwrap();
        let metadata = ui.debug_bounds("message-block-footer-time").unwrap();
        let chip = ui.debug_bounds("test-reaction-chip").unwrap();
        let surface = ui.debug_bounds("message-bubble-surface").unwrap();
        assert!(metadata.top() >= body.bottom());
        assert!(chip.top() >= body.bottom());
        assert_eq!(chip.size.width, px(40.));
        assert!(chip.right() < metadata.left());
        assert_eq!(metadata.right(), surface.right() - px(12.));
        assert_eq!(metadata.bottom(), surface.bottom() - px(8.));
        assert_eq!(chip.bottom(), metadata.bottom());
    }

    #[cfg(feature = "gpui-test")]
    /// Переносит подпись по ширине медиа, включая отдельную рамку узкого фото.
    #[gpui::test]
    fn media_caption_keeps_available_width(cx: &mut gpui::TestAppContext) {
        /// Показывает подпись под широким медиа или отдельным фото.
        struct CaptionExample {
            photo_width: Option<Pixels>, // Явная ширина отдельного фото.
        }
        impl gpui::Render for CaptionExample {
            /// Собирает подпись тем же способом, что и история.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let palette = Palette::for_window(window, cx);
                let message = MessageBubble {
                    author: None,
                    body: "".into(),
                    time: Some("10:32".into()),
                    own: false,
                    delivery: None,
                };
                let text = if self.photo_width.is_some() {
                    "Длинная подпись должна переноситься в пределах узкого кадра"
                } else {
                    "Отец"
                };
                let body: SharedString = text.into();
                let caption_text = message.metadata_size(palette, window).unwrap().wrap(
                    gpui::StyledText::new(body.clone()),
                    body,
                    Vec::new(),
                );
                let caption = div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .max_w_full()
                    .gap_1()
                    .child(
                        super::super::text_role(palette, TextRole::Body)
                            .when(self.photo_width.is_some(), |text| text.w(px(480.)))
                            .min_w_0()
                            .max_w_full()
                            .child(caption_text)
                            .debug_selector(|| "caption-text".into()),
                    );
                message.render_with_media(
                    palette,
                    div().w(self.photo_width.unwrap_or(px(400.))).h(px(100.)),
                    Some(BubbleContent::InlineTail(caption.into_any_element())),
                    self.photo_width,
                    true,
                    None,
                    None,
                )
            }
        }
        let (example, ui) = cx.add_window_view(|_, _| CaptionExample { photo_width: None });
        let text = ui.debug_bounds("caption-text").unwrap();
        let body = ui.debug_bounds("message-body").unwrap();
        let meta = ui.debug_bounds("message-meta").unwrap();
        assert!(
            text.size.width > px(30.) && text.size.height < px(30.),
            "Подпись перенеслась по буквам: {text:?}"
        );
        assert_eq!(meta.bottom(), body.bottom());
        assert_eq!(meta.right(), body.right());

        let photo_width = px(150.);
        ui.update(|_, app| {
            example.update(app, |example, cx| {
                example.photo_width = Some(photo_width);
                cx.notify();
            });
        });
        ui.run_until_parked();
        let photo = ui.debug_bounds("history-media-bubble").unwrap();
        let caption = ui.debug_bounds("caption-text").unwrap();
        assert_eq!(photo.size.width, photo_width);
        assert!(caption.right() <= photo.right());
        assert!(caption.size.height > px(20.));
    }

    /// Проверяет четыре формы пузыря по направлению и месту сообщения в группе.
    #[test]
    fn message_bubble_rounds_corners_by_author_and_group_position() {
        for (own, ends_group, expected) in [
            (true, true, [18., 18., 6., 18.]),
            (false, true, [18., 18., 18., 6.]),
            (true, false, [18., 10., 10., 18.]),
            (false, false, [10., 18., 18., 10.]),
        ] {
            let mut bubble = message_bubble_surface(own, ends_group);
            let corners = &bubble.style().corner_radii;
            assert_eq!(
                [
                    corners.top_left,
                    corners.top_right,
                    corners.bottom_right,
                    corners.bottom_left,
                ],
                expected.map(|radius| Some(px(radius).into())),
            );
        }
    }
}

#[cfg(test)]
mod contrast_tests {
    use gpui::rgb;

    use super::*;

    /// Цвет канала может совпасть со штатным текстом любой палитры.
    #[test]
    fn channel_initials_keep_contrast_on_server_colors() {
        for color in [0x1a2330, 0xf7fbff, 0x777777, 0x0000ff, 0xff0000, 0x00ff00] {
            let background = rgb(color).into();
            let a = super::super::theme::relative_luminance(background);
            let b = super::super::theme::relative_luminance(avatar_foreground(background));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= 4.5, "#{color:06x}: {ratio:.2}:1");
        }
    }
}
