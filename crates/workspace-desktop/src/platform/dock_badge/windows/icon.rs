//! Рисует красный значок панели задач размером 16×16 при 96 dpi.
//! Собирает непрозрачный текст и фон на прозрачном растре и владеет HICON.

use std::mem::size_of;
use std::ptr;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};
use windows::core::Error;

use super::BadgeState;

const SIDE: usize = 16;
const RED: u32 = 0xffc7_2431;
const WHITE: u32 = 0xffff_ffff;
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

/// Дескриптор значка, который нужно освободить после передачи копии Windows.
pub(super) struct OverlayIcon(pub(super) HICON); // Собственный значок, созданный через CreateIconIndirect.

impl OverlayIcon {
    /// Возвращает значок для числа или точки. Скрытому состоянию соответствует пустой дескриптор.
    pub(super) fn for_state(state: BadgeState) -> windows::core::Result<Option<Self>> {
        let mut pixels = [0; SIDE * SIDE];
        match state {
            BadgeState::Hidden | BadgeState::Count(0) => return Ok(None),
            BadgeState::Dot => draw_circle(&mut pixels, 8),
            BadgeState::Count(count) => {
                draw_circle(&mut pixels, 16);
                let label = if count > 99 {
                    // Три символа умещаются в круге. Точное число передаётся в описании.
                    "99+".into()
                } else {
                    count.to_string()
                };
                draw_label(&mut pixels, &label);
            }
        }
        Self::from_pixels(&pixels).map(Some)
    }

    /// Преобразует растр с альфа-каналом в нативный значок.
    fn from_pixels(pixels: &[u32; SIDE * SIDE]) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIDE as i32,
                biHeight: -(SIDE as i32), // Отрицательная высота сохраняет порядок строк сверху вниз.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        let color =
            Bitmap(unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? });
        // DIB выделил 16×16 пикселей по четыре байта. u32 в памяти имеет нужный Windows порядок BGRA.
        unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len()) };

        // Два байта маски на строку. Единица обозначает прозрачный пиксель без альфа-канала.
        let mut mask_bits = [0_u8; SIDE * 2];
        for (index, &pixel) in pixels.iter().enumerate() {
            if pixel == 0 {
                mask_bits[index / 8] |= 0x80 >> (index % 8);
            }
        }
        let mask = unsafe {
            CreateBitmap(
                SIDE as i32,
                SIDE as i32,
                1,
                1,
                Some(mask_bits.as_ptr().cast()),
            )
        };
        if mask.is_invalid() {
            return Err(Error::from_win32());
        }
        let mask = Bitmap(mask);
        let icon = unsafe {
            CreateIconIndirect(&ICONINFO {
                fIcon: true.into(),
                hbmMask: mask.0,
                hbmColor: color.0,
                ..Default::default()
            })?
        };
        Ok(Self(icon))
    }
}

impl Drop for OverlayIcon {
    /// Освобождает значок после того, как панель задач сделала свою копию.
    fn drop(&mut self) {
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

/// Временный растр, из которого Windows копирует изображение для HICON.
struct Bitmap(HBITMAP); // Дескриптор одного цветного растра или маски.

impl Drop for Bitmap {
    /// Освобождает растр и при успехе, и при ошибке создания значка.
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// Рисует круг в центре прозрачного растра. Диаметр задан в пикселях.
fn draw_circle(pixels: &mut [u32; SIDE * SIDE], diameter: isize) {
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let x = 2 * (index % SIDE) as isize + 1 - SIDE as isize;
        let y = 2 * (index / SIDE) as isize + 1 - SIDE as isize;
        if x * x + y * y <= diameter * diameter {
            *pixel = RED;
        }
    }
}

/// Центрирует белые цифры и знак плюса с помощью матриц размером 3×5.
fn draw_label(pixels: &mut [u32; SIDE * SIDE], label: &str) {
    let scale = if label.len() == 1 { 2 } else { 1 };
    let width = (label.len() * 4 - 1) * scale;
    let left = (SIDE - width) / 2;
    let top = (SIDE - 5 * scale) / 2;
    for (index, byte) in label.bytes().enumerate() {
        let glyph = if byte == b'+' {
            &PLUS
        } else {
            &DIGITS[(byte - b'0') as usize]
        };
        for (row, &bits) in glyph.iter().enumerate() {
            for y in top + row * scale..top + (row + 1) * scale {
                for column in 0..3 {
                    if bits & (0b100 >> column) != 0 {
                        let start = y * SIDE + left + (index * 4 + column) * scale;
                        pixels[start..start + scale].fill(WHITE);
                    }
                }
            }
        }
    }
}
