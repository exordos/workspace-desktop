//! Готовит общие кадры стикеров для истории и пикера. Декодер ограничивает память,
//! а элемент GPUI проигрывает разрешённые кадры только на активной поверхности.

use std::{io::Cursor, sync::Arc};

use gpui::{ElementId, ImageSource, Img, RenderImage, img, prelude::*};
use image::{AnimationDecoder, Frame, ImageDecoder, ImageReader, Limits, RgbaImage};
use sha2::{Digest, Sha256};
use workspace_core::messenger::stickers::{StickerMediaBytes, StickerMediaFormat};

/// Максимальная сторона кадра превью в пикселях.
pub(in crate::gpui_client) const FRAME_SIDE: u32 = 160;
const MAX_ENCODED_BYTES: usize = 10 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 4096;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ANIMATION_BYTES: usize = 16 * 1024 * 1024;
const MAX_ANIMATION_FRAMES: usize = 160;

/// Общий декодированный кадр или набор кадров для одной карточки каталога.
#[derive(Clone)]
pub(in crate::gpui_client) struct Preview {
    pub(in crate::gpui_client) image: Arc<RenderImage>, // Готовые пиксели GPUI.
    pub(in crate::gpui_client) digest: [u8; 32],        // SHA-256 исходных байтов.
    pub(in crate::gpui_client) motion_decoded: bool, // Можно использовать для режима с анимацией.
    pub(in crate::gpui_client) bytes: usize, // Вес кадров для ограничения памяти представления.
}

/// Оставляет первый кадр без запроса анимации, если движение или видимость выключены.
pub(in crate::gpui_client) fn sticker_image(
    image: Arc<RenderImage>,
    id: impl Into<ElementId>,
    play: bool,
) -> Img {
    let animated = play && image.frame_count() > 1;
    let mut element = img(ImageSource::Render(image)).object_fit(gpui::ObjectFit::Contain);
    // У Img без стабильного идентификатора GPUI рисует первый кадр и не просит следующий.
    if animated {
        element.interactivity().element_id = Some(id.into());
    }
    element
}

/// Декодирует новые байты и возвращает None для уже показанного оригинала.
pub(in crate::gpui_client) fn decode_media(
    media: StickerMediaBytes,
    animated: bool,
    current: Option<[u8; 32]>,
) -> Result<Option<Preview>, ()> {
    let digest: [u8; 32] = Sha256::digest(&media.bytes).into();
    if current == Some(digest) {
        return Ok(None);
    }
    decode_with_digest(media, animated, digest).map(Some)
}

/// Возвращает отпечаток нечитабельного оригинала, чтобы Core мог заменить только ту же копию.
pub(super) fn decode_attempt(
    media: StickerMediaBytes,
    animated: bool,
) -> Result<Preview, [u8; 32]> {
    let digest: [u8; 32] = Sha256::digest(&media.bytes).into();
    decode_with_digest(media, animated, digest).map_err(|()| digest)
}

/// Декодирует кадры и считает их вес для общего кэша представления.
fn decode_with_digest(
    media: StickerMediaBytes,
    animated: bool,
    digest: [u8; 32],
) -> Result<Preview, ()> {
    let motion_decoded = animated || media.format == StickerMediaFormat::Png;
    let image = Arc::new(decode(&media.bytes, media.format, animated)?);
    let bytes = (0..image.frame_count())
        .filter_map(|index| image.as_bytes(index))
        .map(|pixels| pixels.len())
        .sum();
    Ok(Preview {
        image,
        digest,
        motion_decoded,
        bytes,
    })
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
    Ok(RenderImage::new(vec![frame(
        resize_frame(image),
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
fn render_frames(
    frames: impl Iterator<Item = image::ImageResult<Frame>>,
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
    if image.width().max(image.height()) <= FRAME_SIDE {
        return image;
    }
    image::DynamicImage::ImageRgba8(image)
        .thumbnail(FRAME_SIDE, FRAME_SIDE)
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

    /// Декодирует анимацию и первый кадр с теми же пропорциями для обеих поверхностей.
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

        let media = StickerMediaBytes {
            bytes,
            format: StickerMediaFormat::Gif,
        };
        let animated = decode_media(media.clone(), true, None).unwrap().unwrap();
        let still = decode_media(media, false, None).unwrap().unwrap();
        assert!(animated.motion_decoded);
        assert_eq!(animated.image.frame_count(), 3);
        assert!(!still.motion_decoded);
        assert_eq!(still.image.frame_count(), 1);
        assert_eq!(animated.digest, still.digest);
        assert_eq!(animated.image.size(0).width.0, 160);
        assert_eq!(animated.image.size(0).height.0, 80);
        assert_eq!(
            &animated.image.as_bytes(0).unwrap()[..4],
            &[180, 30, 5, 255]
        );

        // GPUI хранит номер кадра и запрашивает следующий только у многорамочного Img с id.
        let playback_id = ElementId::Name("sticker-playback".into());
        let playing = sticker_image(animated.image.clone(), playback_id.clone(), true);
        let repainted = sticker_image(animated.image.clone(), playback_id.clone(), true);
        let paused = sticker_image(animated.image, playback_id.clone(), false);
        let single_frame = sticker_image(still.image, playback_id.clone(), true);
        assert_eq!(gpui::Element::id(&playing), Some(playback_id.clone()));
        assert_eq!(gpui::Element::id(&repainted), Some(playback_id));
        assert_eq!(gpui::Element::id(&paused), None);
        assert_eq!(gpui::Element::id(&single_frame), None);
    }

    /// Длинный стикер сохраняет все кадры, а при превышении нового предела остаётся первый.
    #[test]
    fn longer_sticker_animation_stays_within_frame_budget() {
        let make_frames = |count| {
            (0..count).map(|_| {
                Ok(Frame::from_parts(
                    RgbaImage::from_pixel(160, 160, image::Rgba([5, 30, 180, 255])),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                ))
            })
        };
        assert_eq!(render_frames(make_frames(80)).unwrap().frame_count(), 80);
        assert_eq!(render_frames(make_frames(161)).unwrap().frame_count(), 1);
    }
}
