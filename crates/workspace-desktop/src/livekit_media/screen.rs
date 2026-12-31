//! Захватывает выбранный через системный диалог экран и публикует его в комнате.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use livekit::{
    Room,
    webrtc::{
        desktop_capturer::{
            CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
        },
        video_frame::{I420Buffer, VideoFrame, VideoRotation},
        video_source::{RtcVideoSource, VideoResolution, native::NativeVideoSource},
    },
};
use tokio::sync::watch;

/// Источник, который пользователь может выбрать для демонстрации.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSource {
    pub id: u64,       // Идентификатор источника WebRTC.
    pub window: bool,  // Окно или весь экран.
    pub title: String, // Название для списка выбора.
}

/// Возвращает источники для собственного диалога на платформах без системного выбора.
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
            result.push(ScreenSource {
                id: source.id(),
                window,
                title,
            });
        }
    }
    result
}

/// Поток захвата останавливается и при отмене ожидания системного выбора.
struct Capture {
    stop: Arc<AtomicBool>,                       // Сигнал остановки.
    thread: Option<std::thread::JoinHandle<()>>, // Владеет системным захватом.
}

impl Drop for Capture {
    /// Просит поток завершиться при отмене операции.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Публикация экрана и поток захвата. Остановка освобождает оба ресурса.
pub struct ScreenShare {
    capture: Capture,                // Системный захват.
    sid: livekit::prelude::TrackSid, // Идентификатор публикации экрана.
}

impl ScreenShare {
    /// Ждёт первый кадр после выбора источника и публикует видеотрек экрана.
    pub async fn publish(
        room: &Room,
        selection: Option<ScreenSource>,
        failed: watch::Sender<bool>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        use livekit::prelude::{LocalTrack, LocalVideoTrack, TrackPublishOptions, TrackSource};
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 1280,
                height: 720,
            },
            true,
        );
        let video = source.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, first_frame) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            let kind = match selection.as_ref() {
                Some(source) if source.window => DesktopCaptureSourceType::Window,
                Some(_) => DesktopCaptureSourceType::Screen,
                None => {
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    {
                        DesktopCaptureSourceType::Generic
                    }
                    #[cfg(target_os = "windows")]
                    {
                        failed.send_replace(true);
                        return;
                    }
                }
            };
            let mut options = DesktopCapturerOptions::new(kind);
            options.set_include_cursor(true);
            #[cfg(target_os = "macos")]
            options.set_sck_system_picker(selection.is_none());
            let Some(mut capturer) = DesktopCapturer::new(options) else {
                failed.send_replace(true);
                return;
            };
            let selected = if let Some(selection) = selection {
                let Some(source) = capturer
                    .get_source_list()
                    .into_iter()
                    .find(|source| source.id() == selection.id)
                else {
                    failed.send_replace(true);
                    return;
                };
                Some(source)
            } else {
                None
            };
            let callback_stop = stopping.clone();
            let callback_failed = failed.clone();
            let started = Instant::now();
            let mut ready = Some(ready);
            capturer.start_capture(selected, move |result| {
                if callback_stop.load(Ordering::Relaxed) {
                    return;
                }
                match result {
                    Ok(frame) => {
                        if let Some(buffer) = screen_to_i420(
                            frame.data(),
                            frame.width(),
                            frame.height(),
                            frame.stride(),
                        ) {
                            let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
                            frame.timestamp_us = started.elapsed().as_micros() as i64;
                            video.capture_frame(&frame);
                            if let Some(ready) = ready.take() {
                                let _ = ready.send(());
                            }
                        }
                    }
                    Err(CaptureError::Temporary) => {}
                    Err(CaptureError::Permanent) => {
                        callback_failed.send_replace(true);
                    }
                }
            });
            while !stopping.load(Ordering::Relaxed) && !*failed.borrow() {
                capturer.capture_frame();
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let capture = Capture {
            stop,
            thread: Some(thread),
        };
        tokio::time::timeout(Duration::from_secs(120), first_frame).await??;
        if *failed.borrow() {
            return Err("Захват экрана остановлен".into());
        }
        let track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::ScreenShare,
            ..Default::default()
        };
        let publication = room
            .local_participant()
            .publish_track(LocalTrack::Video(track), options)
            .await?;
        Ok(Self {
            capture,
            sid: publication.sid(),
        })
    }

    /// Останавливает захват и удаляет публикацию из комнаты.
    pub async fn close(mut self, room: &Room) {
        self.capture.stop.store(true, Ordering::Relaxed);
        let _ = room.local_participant().unpublish_track(&self.sid).await;
        if let Some(thread) = self.capture.thread.take() {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

/// Масштабирует BGRA-кадр экрана в пределах 1280×720 и переводит его в I420.
fn screen_to_i420(data: &[u8], width: i32, height: i32, stride: u32) -> Option<I420Buffer> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if width == 0
        || height == 0
        || stride < width.checked_mul(4)?
        || data.len() < (stride as usize).checked_mul(height as usize)?
    {
        return None;
    }
    let scale = (1280.0 / width as f64).min(720.0 / height as f64).min(1.0);
    let (out_w, out_h) = (
        ((width as f64 * scale) as u32).max(1),
        ((height as f64 * scale) as u32).max(1),
    );
    let mut buffer = I420Buffer::new(out_w, out_h);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    let pixel = |x: u32, row: u32| {
        let offset = ((row as u64 * height as u64 / out_h as u64) * stride as u64
            + (x as u64 * width as u64 / out_w as u64) * 4) as usize;
        [
            data[offset + 2] as f32,
            data[offset + 1] as f32,
            data[offset] as f32,
        ]
    };
    for row in 0..out_h {
        for col in 0..out_w {
            let [r, g, b] = pixel(col, row);
            y[(row * sy + col) as usize] =
                (16.0 + 0.257 * r + 0.504 * g + 0.098 * b).clamp(0.0, 255.0) as u8;
        }
    }
    for row in (0..out_h).step_by(2) {
        for col in (0..out_w).step_by(2) {
            let [r, g, b] = pixel(col, row);
            u[(row / 2 * su + col / 2) as usize] =
                (128.0 - 0.148 * r - 0.291 * g + 0.439 * b).clamp(0.0, 255.0) as u8;
            v[(row / 2 * sv + col / 2) as usize] =
                (128.0 + 0.439 * r - 0.368 * g - 0.071 * b).clamp(0.0, 255.0) as u8;
        }
    }
    Some(buffer)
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
        assert_eq!((y[0], u[0], v[0]), (81, 90, 239));
    }
}
