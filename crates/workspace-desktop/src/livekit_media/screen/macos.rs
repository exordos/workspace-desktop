//! Читает кадры системного выбора macOS из ScreenCaptureKit.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Duration;

use super::{CaptureStatus, Frames};

unsafe extern "C" {
    fn workspace_screen_start() -> *mut c_void;
    fn workspace_screen_read(
        capture: *mut c_void,
        handler: unsafe extern "C" fn(*mut c_void, *const u8, i32, i32, u32),
        context: *mut c_void,
        pixels: bool,
    ) -> i32;
    fn workspace_screen_stop(capture: *mut c_void);
}

/// Дескриптор открытого системного выбора или захвата macOS.
struct Capture(NonNull<c_void>); // Принадлежит потоку, который опрашивает кадры.

impl Drop for Capture {
    /// Закрывает выбор и освобождает системный источник.
    fn drop(&mut self) {
        unsafe { workspace_screen_stop(self.0.as_ptr()) }
    }
}

/// Считывает разрешённый macOS источник до явной отмены, ошибки или закрытия окна.
pub(super) fn capture(frames: &mut Frames) {
    let Some(capture) = NonNull::new(unsafe { workspace_screen_start() }).map(Capture) else {
        frames.finish(CaptureStatus::Failed);
        return;
    };
    while frames.running(Duration::from_secs(120)) {
        let pixels = frames.needs_pixels();
        let status = unsafe {
            workspace_screen_read(
                capture.0.as_ptr(),
                read_frame,
                (frames as *mut Frames).cast(),
                pixels,
            )
        };
        match status {
            0 | 1 => std::thread::sleep(Duration::from_millis(100)),
            2 => frames.finish(CaptureStatus::Cancelled),
            _ => frames.finish(CaptureStatus::Failed),
        }
    }
}

/// Использует кадр синхронно, пока ScreenCaptureKit удерживает его память.
unsafe extern "C" fn read_frame(
    frames: *mut c_void,
    data: *const u8,
    width: i32,
    height: i32,
    stride: u32,
) {
    let frames = unsafe { &mut *frames.cast::<Frames>() };
    if data.is_null() {
        frames.check_geometry(width, height);
        return;
    }
    let Some(length) = super::frame_byte_len(width, height, stride) else {
        return;
    };
    let bytes = unsafe { std::slice::from_raw_parts(data, length) };
    frames.frame(bytes, width, height, stride);
}
