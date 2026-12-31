//! Прототип связи LiveKit с GPUI. Подключает комнату и передаёт свежие кадры экрану.

use std::sync::Arc;

use futures::StreamExt;
use gpui::{RenderImage, img};
use image::{Frame, RgbaImage};
use livekit::{
    Room, RoomEvent, RoomOptions,
    webrtc::{
        video_frame::{VideoFormatType, VideoFrame},
        video_stream::native::NativeVideoStream,
    },
};
use tokio::sync::watch;

/// Подключает комнату и возвращает события для владельца сессии.
pub async fn connect(
    url: &str,
    token: &str,
) -> Result<(Room, tokio::sync::mpsc::UnboundedReceiver<RoomEvent>), livekit::RoomError> {
    Room::connect(url, token, RoomOptions::default()).await
}

/// Читает удалённый видеотрек до его закрытия. Канал хранит только последний кадр.
pub async fn receive_video(
    track: livekit::prelude::RemoteVideoTrack,
    frames: watch::Sender<Option<Arc<RenderImage>>>,
) {
    let mut stream = NativeVideoStream::new(track.rtc_track());
    while let Some(frame) = stream.next().await {
        if frames.is_closed() {
            break;
        }
        if let Some(image) = render_frame(&frame) {
            frames.send_replace(Some(Arc::new(image)));
        }
    }
}

/// Кадр удалённой камеры или экрана с данными публикации.
#[derive(Clone)]
pub struct RemoteVideo {
    pub identity: String, // Владелец трека для связи со списком участников.
    pub muted: bool,      // При выключении трека старый кадр скрывается.
    pub screen: bool,     // Демонстрация экрана получает приоритет в раскладке.
    pub name: String,     // Имя владельца публикации.
    pub frame: Option<Arc<RenderImage>>, // Последний кадр этого трека.
}

/// Состояние участника независимо от наличия видеотрека.
#[derive(Clone, PartialEq)]
pub struct RemoteParticipantView {
    pub name: String,   // Отображаемое имя участника.
    pub speaking: bool, // Участник сейчас говорит.
    pub muted: bool,    // Микрофон выключен или ещё не опубликован.
}

/// Читает участников комнаты и состояние их микрофонов.
pub fn participants(room: &Room) -> std::collections::BTreeMap<String, RemoteParticipantView> {
    room.remote_participants()
        .into_iter()
        .map(|(identity, participant)| {
            let microphone = participant
                .track_publications()
                .values()
                .any(|publication| {
                    publication.source() == livekit::prelude::TrackSource::Microphone
                        && !publication.is_muted()
                });
            (
                identity.0,
                RemoteParticipantView {
                    name: participant.name(),
                    speaking: participant.is_speaking(),
                    muted: !microphone,
                },
            )
        })
        .collect()
}

/// Обновляет только свой трек, сохраняя кадры остальных участников.
pub async fn receive_remote_video(
    track: livekit::prelude::RemoteVideoTrack,
    sid: String,
    videos: watch::Sender<std::collections::BTreeMap<String, RemoteVideo>>,
) {
    let mut stream = NativeVideoStream::new(track.rtc_track());
    while let Some(frame) = stream.next().await {
        let Some(image) = render_frame(&frame) else {
            continue;
        };
        videos.send_if_modified(|videos| {
            let Some(video) = videos.get_mut(&sid) else {
                return false;
            };
            if video.muted {
                return false;
            }
            video.frame = Some(Arc::new(image));
            true
        });
    }
}

/// Переводит кадр WebRTC в формат пикселей GPUI.
fn render_frame(
    frame: &VideoFrame<impl AsRef<dyn livekit::webrtc::video_frame::VideoBuffer>>,
) -> Option<RenderImage> {
    let buffer = frame.buffer.as_ref();
    let (width, height) = (buffer.width(), buffer.height());
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    let mut pixels = vec![0; (width * height * 4) as usize];
    buffer.to_argb(
        VideoFormatType::RGBA,
        &mut pixels,
        width * 4,
        width as i32,
        height as i32,
    );
    // GPUI ожидает BGRA, как и существующий декодер аватаров.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let pixels = RgbaImage::from_raw(width, height, pixels)?;
    Some(RenderImage::new(vec![Frame::new(pixels)]))
}

/// Показывает последний полученный кадр в дереве GPUI.
pub fn video_tile(frames: &watch::Receiver<Option<Arc<RenderImage>>>) -> Option<gpui::Img> {
    frames.borrow().clone().map(img)
}

/// Удерживает доступ к микрофону до завершения звонка.
pub struct Microphone {
    sid: livekit::prelude::TrackSid, // Публикация микрофона в комнате.
}

impl Microphone {
    /// Включает микрофон и публикует его в комнате.
    pub async fn publish(
        room: &Room,
        audio: &livekit::PlatformAudio,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use livekit::prelude::{LocalAudioTrack, LocalTrack, TrackPublishOptions, TrackSource};
        if let Err(error) = audio.start_recording() {
            let _ = audio.stop_recording();
            return Err(error.into());
        }
        let track = LocalAudioTrack::create_audio_track("microphone", audio.rtc_source());
        let options = TrackPublishOptions {
            source: TrackSource::Microphone,
            ..Default::default()
        };
        match room
            .local_participant()
            .publish_track(LocalTrack::Audio(track), options)
            .await
        {
            Ok(publication) => Ok(Self {
                sid: publication.sid(),
            }),
            Err(error) => {
                let _ = audio.stop_recording();
                Err(error.into())
            }
        }
    }

    /// Удаляет публикацию и освобождает системный микрофон.
    pub async fn close(
        self,
        room: &Room,
        audio: &livekit::PlatformAudio,
    ) -> Result<(), livekit::AudioError> {
        let _ = room.local_participant().unpublish_track(&self.sid).await;
        audio.stop_recording()
    }
}

/// Камера и её опубликованный трек. Остановка освобождает устройство.
#[cfg(target_os = "macos")]
pub struct Camera {
    stop: Arc<std::sync::atomic::AtomicBool>, // Сигнал потоку захвата.
    thread: Option<std::thread::JoinHandle<()>>, // Поток владеет системной камерой.
    sid: livekit::prelude::TrackSid,          // Идентификатор публикации комнаты.
}

#[cfg(target_os = "macos")]
impl Camera {
    /// Запрашивает разрешение и запускает захват через AVFoundation.
    pub async fn publish(
        room: &Room,
        preview: watch::Sender<Option<Arc<RenderImage>>>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use livekit::prelude::{LocalTrack, LocalVideoTrack, TrackPublishOptions, TrackSource};
        use livekit::webrtc::video_source::{
            RtcVideoSource, VideoResolution, native::NativeVideoSource,
        };
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let (permission, granted) = tokio::sync::oneshot::channel();
        let permission = Mutex::new(Some(permission));
        nokhwa::nokhwa_initialize(move |allowed| {
            if let Some(sender) = permission.lock().unwrap().take() {
                let _ = sender.send(allowed);
            }
        });
        if !granted.await? {
            return Err("Нет разрешения на камеру".into());
        }
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 640,
                height: 480,
            },
            false,
        );
        let capture = source.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, opened) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
            use nokhwa::{
                Camera,
                pixel_format::RgbFormat,
                utils::{CameraIndex, RequestedFormat, RequestedFormatType},
            };
            let requested =
                RequestedFormat::new::<RgbFormat>(RequestedFormatType::HighestFrameRate(30));
            let Ok(mut camera) = Camera::new(CameraIndex::Index(0), requested) else {
                return;
            };
            if camera.open_stream().is_err() {
                return;
            }
            let _ = ready.send(());
            let started = std::time::Instant::now();
            while !stopping.load(Ordering::Relaxed) {
                let Ok(frame) = camera.frame() else {
                    break;
                };
                let Ok(rgb) = frame.decode_image::<RgbFormat>() else {
                    break;
                };
                let rgb =
                    image::imageops::resize(&rgb, 640, 480, image::imageops::FilterType::Triangle);
                // Для окна достаточно нескольких кадров в секунду.
                if started.elapsed().as_millis() % 200 < 34 {
                    let pixels = RgbaImage::from_fn(640, 480, |x, y| {
                        let [r, g, b] = rgb.get_pixel(x, y).0;
                        image::Rgba([b, g, r, 255])
                    });
                    preview
                        .send_replace(Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)]))));
                }
                let buffer: I420Buffer = rgb_to_i420(&rgb);
                let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
                frame.timestamp_us = started.elapsed().as_micros() as i64;
                capture.capture_frame(&frame);
            }
            let _ = camera.stop_stream();
        });
        if let Err(error) = opened.await {
            stop.store(true, Ordering::Relaxed);
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
            return Err(error.into());
        }
        let track = LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Camera,
            ..Default::default()
        };
        match room
            .local_participant()
            .publish_track(LocalTrack::Video(track), options)
            .await
        {
            Ok(publication) => Ok(Self {
                stop,
                thread: Some(thread),
                sid: publication.sid(),
            }),
            Err(error) => {
                stop.store(true, Ordering::Relaxed);
                let _ = tokio::task::spawn_blocking(move || thread.join()).await;
                Err(error.into())
            }
        }
    }

    /// Останавливает захват и удаляет трек из комнаты.
    pub async fn close(mut self, room: &Room) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = room.local_participant().unpublish_track(&self.sid).await;
        if let Some(thread) = self.thread.take() {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Camera {
    /// Просит поток остановиться и при отмене операции.
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Переводит RGB камеры в плоскости YUV для WebRTC.
#[cfg(target_os = "macos")]
fn rgb_to_i420(rgb: &image::RgbImage) -> livekit::webrtc::video_frame::I420Buffer {
    use livekit::webrtc::video_frame::I420Buffer;
    let (width, height) = rgb.dimensions();
    let mut buffer = I420Buffer::new(width, height);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    for row in 0..height {
        for col in 0..width {
            let [r, g, b] = rgb.get_pixel(col, row).0.map(f32::from);
            y[(row * sy + col) as usize] =
                (16.0 + 0.257 * r + 0.504 * g + 0.098 * b).clamp(0.0, 255.0) as u8;
        }
    }
    for row in (0..height).step_by(2) {
        for col in (0..width).step_by(2) {
            let mut sums = [0.0; 3];
            let mut count = 0.0;
            for dy in 0..2 {
                for dx in 0..2 {
                    if row + dy < height && col + dx < width {
                        for (sum, value) in sums.iter_mut().zip(rgb.get_pixel(col + dx, row + dy).0)
                        {
                            *sum += f32::from(value);
                        }
                        count += 1.0;
                    }
                }
            }
            let [r, g, b] = sums.map(|value| value / count);
            u[(row / 2 * su + col / 2) as usize] =
                (128.0 - 0.148 * r - 0.291 * g + 0.439 * b).clamp(0.0, 255.0) as u8;
            v[(row / 2 * sv + col / 2) as usize] =
                (128.0 + 0.439 * r - 0.368 * g - 0.071 * b).clamp(0.0, 255.0) as u8;
        }
    }
    buffer
}

/// Захват и публикация экрана.
pub mod screen;
