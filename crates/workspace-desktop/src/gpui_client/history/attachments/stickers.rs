//! Загружает авторизованные превью стикеров только для видимых строк истории.
//! Здесь хранятся ограниченные сущности кадров, состояния повтора и проверка входа.

use std::{cell::RefCell, collections::VecDeque, io::Cursor, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, Entity, ImageSource, IntoElement, Pixels, Render, RenderImage,
    Task, WeakEntity, Window, canvas, div, img, prelude::*, px,
};
use image::{AnimationDecoder, Frame, ImageDecoder, ImageReader, Limits, RgbaImage};
use uuid::Uuid;
use workspace_core::{
    auth::SessionStatus,
    messenger::{encryption::ProtectedMessage, stickers::StickerMediaFormat},
};

use super::Conversation;
use crate::gpui_client::{
    contracts::{AccountSession, ConversationAddress},
    preferences::{Language, Preferences},
    runtime::RuntimeClient,
    ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label},
};

const MAX_STICKERS: usize = 8;
const MAX_ENCODED_BYTES: usize = 10 * 1024 * 1024;
const MAX_FRAME_SIDE: u32 = 160;
/// Сторона области стикера в истории в логических пикселях.
pub(super) const DISPLAY_SIDE: Pixels = px(MAX_FRAME_SIDE as f32);
const MAX_SOURCE_SIDE: u32 = 4096;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ANIMATION_BYTES: usize = 4 * 1024 * 1024;
const MAX_ANIMATION_FRAMES: usize = 40;

/// Адрес запроса истории стикера в одном разговоре.
#[derive(Clone)]
pub(super) struct Load {
    pub(super) runtime: RuntimeClient, // Авторизованный рабочий поток.
    pub(super) address: ConversationAddress, // Вход и поколение истории, запустившей запрос.
    pub(super) target: WeakEntity<Conversation>, // Экран, которому разрешён показ файла.
}

/// Различает обычный кадр и кадр, привязанный к отзываемому сообщению.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    id: Uuid,                // UUID карточки каталога.
    row: Option<Uuid>,       // UUID защищённой строки; обычные сообщения используют None.
    session: AccountSession, // Превью нельзя переносить между аккаунтами или входами.
}

/// Состояние одного превью и данные, нужные для безопасного повтора.
struct Thumbnail {
    key: Key,                             // Запрошенная карточка и место защищённого показа.
    alt: String, // Описание из проверенной карточки или локальная заглушка.
    load: Load,  // Вход, от имени которого разрешена загрузка.
    guard: Option<Arc<ProtectedMessage>>, // Кадр защищённой строки виден только при активном ключе.
    language: Language, // Локаль аккаунта для статуса и действия повтора.
    animated: bool, // Отключает движение по настройке профиля.
    image: Option<Arc<RenderImage>>, // Ограниченные декодированные пиксели.
    failed: bool, // Кнопка повтора видна только после ошибки.
    task: Option<Task<()>>, // Отмена ожидания при удалении карточки.
}

impl Render for Thumbnail {
    /// Показывает стикер или локализованный статус в области постоянной высоты.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.with_current(|| ()).is_none())
        {
            self.image = None;
            self.task.take();
            self.failed = false;
        }
        let palette = Palette::for_window(window, cx);
        let element_id = gpui::ElementId::Uuid(self.key.id);
        let debug_id = self.key.id;
        let failed = self.failed;
        let mut content = sticker_space().id(element_id).debug_selector(move || {
            if failed {
                format!("history-sticker-unavailable-{debug_id}")
            } else {
                format!("history-sticker-{debug_id}")
            }
        });
        if let Some(image) = &self.image {
            let language = self.language;
            let alt = self.alt.clone();
            let sticker_id = self.key.id;
            content = content
                .child(
                    img(ImageSource::Render(image.clone()))
                        // По идентификатору GPUI запоминает текущий кадр GIF или WebP.
                        .id("history-sticker-image")
                        .max_w_full()
                        .max_h_full()
                        .object_fit(gpui::ObjectFit::Contain)
                        .debug_selector(move || format!("history-sticker-image-{sticker_id}")),
                )
                .tooltip(move |_, app| {
                    crate::gpui_client::ui::popup::tooltip(
                        palette,
                        if alt.trim().is_empty() {
                            language.tr("desktop.messenger.stickers.altFallback").into()
                        } else {
                            alt.clone().into()
                        },
                        app,
                    )
                });
        } else {
            content = content.child(placeholder_status(self.language, palette, self.failed));
            if self.failed {
                let mut retry = Button::new(
                    gpui::ElementId::NamedInteger(
                        "history-sticker-retry".into(),
                        self.key.id.as_u128() as u64,
                    ),
                    self.language.tr("desktop.messenger.stickers.retry"),
                );
                retry.appearance = ButtonAppearance::Ghost;
                let entry = cx.entity().downgrade();
                content = content.child(retry.render(palette, None, move |_, app| {
                    let _ = entry.update(app, |thumbnail, cx| thumbnail.retry(cx));
                }));
            }
        }
        content
    }
}

/// Очередь от давно показанных карточек к недавно показанным.
type Entries = VecDeque<(Key, Entity<Thumbnail>)>;

/// Хранит готовые кадры одного разговора и не загружает весь виртуальный список.
#[derive(Clone, Default)]
pub(super) struct Thumbnails {
    entries: Rc<RefCell<Entries>>, // Одни и те же сущности между отрисовками истории.
}

impl Thumbnails {
    /// Отзывает готовые кадры и прерывает запросы удалённого стикера.
    pub(super) fn invalidate(&self, id: Uuid, cx: &mut Context<Conversation>) {
        self.entries.borrow_mut().retain(|(key, entry)| {
            if key.id != id {
                return true;
            }
            entry.update(cx, Thumbnail::retire);
            false
        });
        cx.notify();
    }

    /// Возвращает готовую сущность или ставит заглушку, которая начнёт запрос при показе.
    pub(super) fn render(
        &self,
        id: Uuid,
        protected: Option<(Uuid, Arc<ProtectedMessage>)>,
        language: Language,
        load: Load,
        palette: Palette,
        app: &mut App,
    ) -> AnyElement {
        let key = Key {
            id,
            row: protected.as_ref().map(|(row, _)| *row),
            session: AccountSession {
                owner: load.address.route.owner.clone(),
                generation: load.address.generation,
            },
        };
        let protected = protected.map(|(_, access)| access);
        let animated = Preferences::animations_enabled(app);
        let mut entries = self.entries.borrow_mut();
        entries.retain(|(stored, entry)| {
            if stored.session == key.session {
                return true;
            }
            entry.update(app, Thumbnail::retire);
            false
        });
        if let Some(index) = entries.iter().position(|(stored, _)| stored == &key)
            && let Some((_, entry)) = entries.remove(index)
        {
            let matching_guard = match (entry.read(app).guard.as_ref(), protected.as_ref()) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            };
            if matching_guard && entry.read(app).animated == animated {
                entries.push_back((key, entry.clone()));
                return entry.into_any_element();
            }
            entry.update(app, Thumbnail::retire);
        }
        let frame = sticker_space().child(Icon::Image.element(px(28.), palette.text_secondary));
        frame
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, app| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        let address_load = load.clone();
                        let address_target = load.target.clone();
                        let access_guard = protected.clone();
                        app.defer(move |app| {
                            let _ = address_target.update(app, |view, cx| {
                                if view.has_access()
                                    && view.address == address_load.address
                                    && access_guard
                                        .as_ref()
                                        .is_none_or(|guard| guard.with_current(|| ()).is_some())
                                {
                                    view.attachments.sticker_thumbs.start(
                                        key,
                                        address_load,
                                        access_guard,
                                        language,
                                        animated,
                                        cx,
                                    );
                                }
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// Запускает одну попытку только после проверки текущего адреса и защищённого ключа.
    fn start(
        &self,
        key: Key,
        load: Load,
        guard: Option<Arc<ProtectedMessage>>,
        language: Language,
        animated: bool,
        cx: &mut Context<Conversation>,
    ) {
        let oldest = {
            let mut entries = self.entries.borrow_mut();
            if entries.iter().any(|(stored, _)| stored == &key) {
                return;
            }
            (entries.len() >= MAX_STICKERS)
                .then(|| entries.pop_front())
                .flatten()
        };
        if let Some((_, oldest)) = oldest {
            oldest.update(cx, Thumbnail::retire);
        }
        let cache_key = key.clone();
        let entry = cx.new(|cx: &mut Context<Thumbnail>| {
            let mut thumbnail = Thumbnail {
                key,
                alt: String::new(),
                load,
                guard,
                language,
                animated,
                image: None,
                failed: false,
                task: None,
            };
            thumbnail.start(cx);
            thumbnail
        });
        self.entries.borrow_mut().push_back((cache_key, entry));
        cx.notify();
    }
}

impl Thumbnail {
    /// Загружает карточку и файл через Core; ошибки сети не раскрывают адреса или токены.
    fn start(&mut self, cx: &mut Context<Self>) {
        let load = self.load.clone();
        let id = self.key.id;
        let guard = self.guard.clone();
        let animated = self.animated;
        self.failed = false;
        self.image = None;
        self.task = Some(cx.spawn(async move |entry, cx| {
            let address = load.address.clone();
            let reply = load
                .runtime
                .conversation(load.address, move |services, address| async move {
                    let session = services.auth.snapshot().into_iter().find(|session| {
                        session.context == address.route.owner
                            && session.generation == address.generation
                            && session.status == SessionStatus::Active
                    });
                    let Some(session) = session else {
                        return Err(());
                    };
                    let api = services.messenger.stickers();
                    let card = api
                        .get(&services.auth, &session, id)
                        .await
                        .map_err(|_| ())?;
                    let media = api
                        .download(&services.auth, &session, &card)
                        .await
                        .map_err(|_| ())?;
                    if media.bytes.len() > MAX_ENCODED_BYTES {
                        return Err(());
                    }
                    tokio::task::spawn_blocking(move || {
                        let image = decode(&media.bytes, media.format, animated)?;
                        Ok::<_, ()>((Arc::new(image), card.alt_text))
                    })
                    .await
                    .map_err(|_| ())?
                })
                .await;
            let result = reply.for_current(Some(&address)).and_then(Result::ok);
            let result = result.filter(|_| {
                guard
                    .as_ref()
                    .is_none_or(|guard| guard.with_current(|| ()).is_some())
            });
            let _ = entry.update(cx, |thumbnail, cx| {
                if thumbnail.task.is_some() {
                    match result {
                        Some(Ok((image, alt))) => {
                            thumbnail.image = Some(image);
                            thumbnail.alt = if alt.trim().is_empty() {
                                thumbnail
                                    .language
                                    .tr("desktop.messenger.stickers.altFallback")
                                    .into()
                            } else {
                                alt
                            };
                        }
                        _ => thumbnail.failed = true,
                    }
                    cx.notify();
                }
            });
        }));
    }

    /// Повторяет загрузку из той же активной истории после явного нажатия.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.with_current(|| ()).is_none())
        {
            self.image = None;
            self.failed = false;
            self.task.take();
            cx.notify();
            return;
        }
        self.task.take();
        self.start(cx);
        cx.notify();
    }

    /// Отменяет ожидание и освобождает кадр при удалении сущности из ограниченного кэша.
    fn retire(&mut self, cx: &mut Context<Self>) {
        self.task.take();
        if let Some(image) = self.image.take() {
            cx.defer(move |app| app.drop_image(image, None));
        }
    }
}

/// Сохраняет место в ленте при загрузке, оставляя фон стикера прозрачным.
fn sticker_space() -> Div {
    div()
        .relative()
        .size(DISPLAY_SIDE)
        .max_w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
}

/// Показывает статус загрузки или недоступности рядом со значком.
fn placeholder_status(language: Language, palette: Palette, failed: bool) -> Div {
    let text = if failed {
        "desktop.messenger.stickers.unavailable"
    } else {
        "desktop.messenger.stickers.loading"
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .px_2()
        .text_center()
        .child(Icon::Image.element(px(28.), palette.text_secondary))
        .child(label(palette, TextRole::Caption, language.tr(text)))
}

/// Показывает стикер без доступа к загрузке в той же области истории.
pub(super) fn unavailable(id: Uuid, language: Language, palette: Palette) -> AnyElement {
    sticker_space()
        .id(gpui::ElementId::Uuid(id))
        .debug_selector(move || format!("history-sticker-unavailable-{id}"))
        .child(placeholder_status(language, palette, true))
        .into_any_element()
}

/// Ограничивает декодирование и приводит неподдерживаемые форматы к закрытой ошибке.
fn decode(bytes: &[u8], format: StickerMediaFormat, animated: bool) -> Result<RenderImage, ()> {
    if bytes.is_empty() || bytes.len() > MAX_ENCODED_BYTES {
        return Err(());
    }
    let limits = limits();
    if animated {
        match format {
            StickerMediaFormat::Gif => {
                let mut decoder =
                    image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(|_| ())?;
                decoder.set_limits(limits).map_err(|_| ())?;
                return render_frames(decoder.into_frames());
            }
            StickerMediaFormat::Webp => {
                let decoder =
                    image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| ())?;
                if !safe_dimensions(decoder.dimensions()) {
                    return Err(());
                }
                return render_frames(decoder.into_frames());
            }
            StickerMediaFormat::Png => {}
        }
    }
    let format = match format {
        StickerMediaFormat::Gif => image::ImageFormat::Gif,
        StickerMediaFormat::Webp => image::ImageFormat::WebP,
        StickerMediaFormat::Png => image::ImageFormat::Png,
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| ())?.into_rgba8();
    if !safe_dimensions(image.dimensions()) {
        return Err(());
    }
    let image = resize_frame(image);
    Ok(RenderImage::new(vec![frame(
        image,
        image::Delay::from_numer_denom_ms(100, 1),
    )]))
}

/// Даёт одной загрузке общий предел по размеру исходника и выделению памяти.
fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_SOURCE_BYTES);
    limits
}

/// Отсекает нулевые и чрезмерно большие исходники до декодирования кадров.
fn safe_dimensions((width, height): (u32, u32)) -> bool {
    width > 0 && height > 0 && width <= MAX_SOURCE_SIDE && height <= MAX_SOURCE_SIDE
}

/// Сохраняет короткую GIF/WebP анимацию, а при превышении бюджета оставляет первый кадр.
fn render_frames<'a>(
    frames: impl Iterator<Item = image::ImageResult<Frame>> + 'a,
) -> Result<RenderImage, ()> {
    let mut rendered = Vec::new();
    let mut byte_count = 0;
    for next in frames.take(MAX_ANIMATION_FRAMES + 1) {
        let source = next.map_err(|_| ())?;
        let delay = source.delay();
        let source = source.into_buffer();
        if !safe_dimensions(source.dimensions()) {
            return Err(());
        }
        let image = resize_frame(source);
        byte_count += image.as_raw().len();
        if byte_count > MAX_ANIMATION_BYTES || rendered.len() == MAX_ANIMATION_FRAMES {
            rendered.truncate(1);
            break;
        }
        rendered.push(frame(image, delay));
    }
    if rendered.is_empty() {
        return Err(());
    }
    Ok(RenderImage::new(rendered))
}

/// Ограничивает длинную сторону стикера, сохраняя исходные пропорции.
fn resize_frame(image: RgbaImage) -> RgbaImage {
    if image.width().max(image.height()) <= MAX_FRAME_SIDE {
        return image;
    }
    image::DynamicImage::ImageRgba8(image)
        .thumbnail(MAX_FRAME_SIDE, MAX_FRAME_SIDE)
        .into_rgba8()
}

/// Меняет порядок каналов и готовит кадр GPUI с сохранённой длительностью.
fn frame(mut image: RgbaImage, delay: image::Delay) -> Frame {
    for color in image.pixels_mut() {
        color.0.swap(0, 2);
    }
    Frame::from_parts(image, 0, 0, delay)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Декодирует GIF с несколькими кадрами и сохраняет пропорции при уменьшении.
    #[test]
    fn sticker_gif_respects_animation_preference_and_frame_size() {
        let mut bytes = Vec::new();
        let frames = [30, 70, 120].map(|green| {
            let image = RgbaImage::from_pixel(320, 160, image::Rgba([5, green, 180, 255]));
            Frame::from_parts(image, 0, 0, image::Delay::from_numer_denom_ms(100, 1))
        });
        image::codecs::gif::GifEncoder::new(&mut bytes)
            .encode_frames(frames)
            .unwrap();

        let animated = decode(&bytes, StickerMediaFormat::Gif, true).unwrap();
        let static_image = decode(&bytes, StickerMediaFormat::Gif, false).unwrap();
        assert_eq!(animated.frame_count(), 3);
        assert_eq!(static_image.frame_count(), 1);
        assert_eq!(animated.size(0).width.0, 160);
        assert_eq!(animated.size(0).height.0, 80);
        assert_eq!(&animated.as_bytes(0).unwrap()[..4], &[180, 30, 5, 255]);
    }
}
