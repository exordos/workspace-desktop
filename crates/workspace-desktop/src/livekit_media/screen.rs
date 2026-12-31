//! Получает локальный кадр источника и подключает его захват к звонку после подтверждения.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use gpui::RenderImage;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use livekit::webrtc::desktop_capturer::CaptureError;
#[cfg(not(target_os = "macos"))]
use livekit::webrtc::desktop_capturer::{
    DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};
use livekit::{
    Room,
    webrtc::{
        video_frame::{I420Buffer, VideoFrame, VideoRotation},
        video_source::{RtcVideoSource, VideoResolution, native::NativeVideoSource},
    },
};
use tokio::sync::{oneshot, watch};

/// Источник, который пользователь может выбрать для демонстрации.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSource {
    pub id: u64,       // Идентификатор источника WebRTC.
    pub window: bool,  // Окно или весь экран.
    pub title: String, // Название для списка выбора.
    #[cfg(target_os = "windows")]
    target: Option<windows::Target>, // Окно или монитор, найденные при построении списка.
}

#[cfg(all(test, feature = "gpui-test"))]
impl ScreenSource {
    /// Создаёт строку без системного дескриптора для проверки интерфейса.
    pub(crate) fn fixture(id: u64, window: bool, title: &str) -> Self {
        Self {
            id,
            window,
            title: title.into(),
            #[cfg(target_os = "windows")]
            target: None,
        }
    }
}

/// Возвращает источники для собственного диалога на платформах без системного выбора.
#[cfg(not(target_os = "macos"))]
pub fn sources() -> Vec<ScreenSource> {
    let mut result = Vec::new();
    for (window, kind) in [
        (false, DesktopCaptureSourceType::Screen),
        (true, DesktopCaptureSourceType::Window),
    ] {
        let Some(capturer) = DesktopCapturer::new(DesktopCapturerOptions::new(kind)) else {
            continue;
        };
        for source in capturer.get_source_list() {
            let title = source.title();
            if window && title.trim().is_empty() {
                continue;
            }
            #[cfg(target_os = "windows")]
            let Some(target) = windows::Target::from_source(source.id(), window) else {
                continue;
            };
            result.push(ScreenSource {
                id: source.id(),
                window,
                title,
                #[cfg(target_os = "windows")]
                target: Some(target),
            });
        }
    }
    result
}

/// События локального захвата до публикации.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CaptureStatus {
    Waiting,   // Система ждёт выбора или первого кадра.
    Ready,     // Кадр доступен в локальном канале.
    Cancelled, // Пользователь закрыл системный выбор.
    Failed,    // Источник или кадр недоступен.
}

/// Захват существует отдельно от комнаты и владеет разрешением на выбранный источник.
pub struct ScreenCapture {
    stop: Arc<AtomicBool>,                       // Сигнал немедленной остановки.
    thread: Option<std::thread::JoinHandle<()>>, // Поток с объектом захвата ОС.
    output: watch::Sender<Option<NativeVideoSource>>, // Получатель кадров после подтверждения.
    first_sent: oneshot::Receiver<()>,           // Первый кадр, принятый видеотреком.
}

/// Куда передавать кадры одного захвата.
struct Frames {
    stop: Arc<AtomicBool>, // Остановка захвата и передачи кадров.
    output: watch::Receiver<Option<NativeVideoSource>>, // Видеотрек появляется после подтверждения.
    first_sent: Option<oneshot::Sender<()>>, // Готовность к публикации.
    preview: watch::Sender<Option<Arc<RenderImage>>>, // Один кадр в памяти для GPUI.
    status: watch::Sender<CaptureStatus>, // Состояние источника для обработчика звонка.
    started: Instant,      // Время запуска захвата.
    previewed: Option<(i32, i32, Instant)>, // Размер и время кадра, который видел пользователь.
    preview_required: bool, // Нужно показать кадр перед отправкой.
}

impl Frames {
    /// Принимает исходный кадр и передаёт его в доступный локальный или сетевой выход.
    fn frame(&mut self, data: &[u8], width: i32, height: i32, stride: u32) {
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        self.check_geometry(width, height);
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        let output = self.output.borrow().clone();
        if output.is_none() && (!self.preview_required || self.previewed.is_some()) {
            return;
        }
        let Some(buffer) = screen_to_i420(data, width, height, stride) else {
            return;
        };
        let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
        frame.timestamp_us = self.started.elapsed().as_micros() as i64;
        if let Some(output) = output {
            if !self.stop.load(Ordering::Acquire) {
                output.capture_frame(&frame);
                if let Some(sent) = self.first_sent.take() {
                    let _ = sent.send(());
                }
            }
        } else if let Some(image) = super::render_frame(&frame) {
            self.previewed = Some((width, height, Instant::now()));
            self.preview.send_replace(Some(Arc::new(image)));
            self.status.send_replace(CaptureStatus::Ready);
        }
    }

    /// Не копирует пиксели после первого кадра, пока пользователь решает, начать ли показ.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn needs_pixels(&self) -> bool {
        self.previewed.is_none() || self.output.borrow().is_some()
    }

    /// Сбрасывает предпросмотр, если границы источника изменились до начала отправки.
    fn check_geometry(&self, width: i32, height: i32) {
        if self.preview_required && (width <= 1 || height <= 1)
            || self.first_sent.is_some()
                && self
                    .previewed
                    .is_some_and(|(w, h, _)| (w, h) != (width, height))
        {
            self.finish(CaptureStatus::Failed);
        }
    }

    /// Сообщает о завершении источника и запрещает принимать новые кадры.
    fn finish(&self, status: CaptureStatus) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            self.preview.send_replace(None);
            self.status.send_replace(status);
        }
    }

    /// Проверяет, требуется ли ещё опрашивать источник.
    fn running(&self, first_frame_timeout: Duration) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        let expired = match self.previewed {
            Some((_, _, at)) => {
                self.output.borrow().is_none() && at.elapsed() >= Duration::from_secs(60)
            }
            None => self.first_sent.is_some() && self.started.elapsed() >= first_frame_timeout,
        };
        if expired {
            self.finish(CaptureStatus::Failed);
        }
        !expired
    }
}

impl ScreenCapture {
    /// Начинает захват в отдельном потоке, не создавая трек или публикацию.
    pub fn start(
        selection: Option<ScreenSource>,
        preview_required: bool,
        preview: watch::Sender<Option<Arc<RenderImage>>>,
        status: watch::Sender<CaptureStatus>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let (output, output_rx) = watch::channel(None);
        let (sent, first_sent) = oneshot::channel();
        let mut frames = Frames {
            stop: stop.clone(),
            output: output_rx,
            first_sent: Some(sent),
            preview,
            status,
            started: Instant::now(),
            previewed: None,
            preview_required,
        };
        let thread = std::thread::spawn(move || {
            if frames.stop.load(Ordering::Acquire) {
                return;
            }
            #[cfg(target_os = "macos")]
            macos::capture(&mut frames);
            #[cfg(target_os = "windows")]
            windows::capture(selection, &mut frames);
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            capture_with_webrtc(selection, frames);
            #[cfg(target_os = "macos")]
            let _ = selection;
        });
        Self {
            stop,
            thread: Some(thread),
            output,
            first_sent,
        }
    }

    /// Прерывает захват и дожидается освобождения выбранного источника.
    pub async fn close(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

impl Drop for ScreenCapture {
    /// Останавливает поток и при выходе из комнаты во время публикации.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Использует исходный захват WebRTC с выбранным источником на Linux.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn capture_with_webrtc(selection: Option<ScreenSource>, mut frames: Frames) {
    let Some(selection) = selection else {
        frames.finish(CaptureStatus::Failed);
        return;
    };
    let kind = if selection.window {
        DesktopCaptureSourceType::Window
    } else {
        DesktopCaptureSourceType::Screen
    };
    let mut options = DesktopCapturerOptions::new(kind);
    options.set_include_cursor(true);
    let Some(mut capturer) = DesktopCapturer::new(options) else {
        frames.finish(CaptureStatus::Failed);
        return;
    };
    let Some(source) = capturer
        .get_source_list()
        .into_iter()
        .find(|source| source.id() == selection.id)
    else {
        frames.finish(CaptureStatus::Failed);
        return;
    };
    let frames = Arc::new(std::sync::Mutex::new(frames));
    let sink = frames.clone();
    capturer.start_capture(Some(source), move |result| {
        let mut sink = sink.lock().unwrap();
        match result {
            Ok(frame) => sink.frame(frame.data(), frame.width(), frame.height(), frame.stride()),
            Err(CaptureError::Temporary) => {}
            Err(CaptureError::Permanent) => sink.finish(CaptureStatus::Failed),
        }
    });
    while frames.lock().unwrap().running(Duration::from_secs(120)) {
        capturer.capture_frame();
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Публикация экрана и захват, который её питает.
pub struct ScreenShare {
    capture: ScreenCapture,          // Системный захват выбранного источника.
    sid: livekit::prelude::TrackSid, // Идентификатор публикации экрана.
}

impl ScreenShare {
    /// Подключает подтверждённый захват к треку и ждёт свежий кадр перед публикацией.
    pub async fn publish(
        room: &Room,
        mut capture: ScreenCapture,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use livekit::prelude::{LocalTrack, LocalVideoTrack, TrackPublishOptions, TrackSource};
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 1280,
                height: 720,
            },
            true,
        );
        let track =
            LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source.clone()));
        capture.output.send_replace(Some(source));
        let timeout = if cfg!(target_os = "linux") { 120 } else { 8 };
        let frame =
            tokio::time::timeout(Duration::from_secs(timeout), &mut capture.first_sent).await;
        if !matches!(frame, Ok(Ok(()))) || capture.stop.load(Ordering::Acquire) {
            capture.close().await;
            return Err("Захват экрана остановлен".into());
        }
        let options = TrackPublishOptions {
            source: TrackSource::Screenshare,
            ..Default::default()
        };
        let publication = match room
            .local_participant()
            .publish_track(LocalTrack::Video(track), options)
            .await
        {
            Ok(publication) => publication,
            Err(error) => {
                capture.close().await;
                return Err(error.into());
            }
        };
        if capture.stop.load(Ordering::Acquire) {
            let _ = room
                .local_participant()
                .unpublish_track(&publication.sid())
                .await;
            capture.close().await;
            return Err("Захват экрана остановлен".into());
        }
        Ok(Self {
            capture,
            sid: publication.sid(),
        })
    }

    /// Останавливает захват и удаляет публикацию из комнаты.
    pub async fn close(self, room: &Room) -> bool {
        self.capture.stop.store(true, Ordering::Release);
        let unpublished = room
            .local_participant()
            .unpublish_track(&self.sid)
            .await
            .is_ok();
        self.capture.close().await;
        unpublished
    }
}

/// Возвращает число доступных байтов с учётом шага строки и возможного обрезанного кадра.
fn frame_byte_len(width: i32, height: i32, stride: u32) -> Option<usize> {
    if !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || stride > i32::MAX as u32
        || stride < width as u32 * 4
    {
        return None;
    }
    ((height as usize - 1).checked_mul(stride as usize)?).checked_add(width as usize * 4)
}

/// Переводит BGRA в I420 средствами WebRTC и ограничивает размер кадра.
fn screen_to_i420(data: &[u8], width: i32, height: i32, stride: u32) -> Option<I420Buffer> {
    if data.len() < frame_byte_len(width, height, stride)? {
        return None;
    }
    let (width, height) = (width as u32, height as u32);
    let mut buffer = I420Buffer::new(width, height);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    // В libyuv имя ARGB означает порядок байтов BGRA на little-endian машине.
    livekit::webrtc::native::yuv_helper::argb_to_i420(
        data,
        stride,
        y,
        sy,
        u,
        su,
        v,
        sv,
        width as i32,
        height as i32,
    );
    let scale = (1280.0 / width as f64).min(720.0 / height as f64).min(1.0);
    if scale < 1.0 {
        let w = ((width as f64 * scale) as i32).max(1);
        let h = ((height as f64 * scale) as i32).max(1);
        Some(buffer.scale(w, h))
    } else {
        Some(buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет отказ при неверных размерах и преобразование цвета BGRA.
    #[test]
    fn converts_screen_pixels_and_rejects_invalid_frames() {
        assert!(screen_to_i420(&[], 1, 1, 4).is_none());
        assert!(screen_to_i420(&[0; 4], -1, 1, 4).is_none());
        let frame = screen_to_i420(&[0, 0, 255, 255], 1, 1, 4).unwrap();
        let (y, u, v) = frame.data();
        assert!((80..=83).contains(&y[0]));
        assert!((89..=92).contains(&u[0]));
        assert!((239..=241).contains(&v[0]));
    }

    /// Проверяет локальный кадр, запрет отправки до подтверждения и удаление кадра при потере окна.
    #[test]
    fn lost_source_discards_local_preview() {
        let (output, output_rx) = watch::channel(None);
        let (preview, image) = watch::channel(None);
        let (status, status_rx) = watch::channel(CaptureStatus::Waiting);
        let (sent, mut first_sent) = oneshot::channel();
        let mut frames = Frames {
            stop: Arc::new(AtomicBool::new(false)),
            output: output_rx,
            first_sent: Some(sent),
            preview,
            status,
            started: Instant::now(),
            previewed: None,
            preview_required: true,
        };
        let pixels = [0, 0, 255, 255].repeat(16);
        frames.frame(&pixels, 4, 4, 16);
        assert!(*status_rx.borrow() == CaptureStatus::Ready);
        assert!(image.borrow().is_some());
        assert!(output.borrow().is_none());
        assert!(matches!(
            first_sent.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        frames.finish(CaptureStatus::Failed);
        frames.frame(&pixels, 4, 4, 16);
        assert!(*status_rx.borrow() == CaptureStatus::Failed);
        assert!(image.borrow().is_none());
    }
}
