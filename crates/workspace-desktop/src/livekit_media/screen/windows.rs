//! Привязывает захват Windows к конкретному окну или монитору и читает кадры WGC.

use std::mem::size_of;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_FAIL, HWND, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Texture2D,
            },
            Dxgi::IDXGIDevice,
            Gdi::{
                DEVMODEW, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS,
                EnumDisplayDevicesW, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR,
                MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW, MonitorFromRect,
            },
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
        UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsIconic, IsWindowVisible},
    },
    core::{Interface, PCWSTR, Result, factory},
};

use super::{CaptureStatus, Frames, ScreenSource};

/// Дескриптор источника и данные, по которым обнаруживаем его подмену.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    Window { handle: usize, thread: u32 }, // HWND и поток, который создал окно.
    Monitor { handle: usize, device: [u16; 32] }, // HMONITOR и имя устройства Windows.
}

impl Target {
    /// Преобразует ID из списка WebRTC в дескриптор для Windows Graphics Capture.
    pub(super) fn from_source(id: u64, window: bool) -> Option<Self> {
        if window {
            let handle = usize::try_from(id).ok()?;
            let thread = unsafe { GetWindowThreadProcessId(HWND(handle as _), None) };
            return (thread != 0).then_some(Self::Window { handle, thread });
        }
        // WebRTC нумерует экраны по индексу EnumDisplayDevicesW.
        unsafe {
            let mut display = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(PCWSTR::null(), u32::try_from(id).ok()?, &mut display, 0)
                .as_bool()
                || !display.StateFlags.contains(DISPLAY_DEVICE_ACTIVE)
            {
                return None;
            }
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsW(
                PCWSTR(display.DeviceName.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
            .as_bool()
            {
                return None;
            }
            let origin = mode.Anonymous1.Anonymous2.dmPosition;
            let rect = RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + 1,
                bottom: origin.y + 1,
            };
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
            let target = Self::Monitor {
                handle: monitor.0 as usize,
                device: display.DeviceName,
            };
            target.available().then_some(target)
        }
    }

    /// Проверяет, что источник всё ещё принадлежит тому же окну или устройству.
    fn available(&self) -> bool {
        unsafe {
            match self {
                Self::Window { handle, thread } => {
                    let window = HWND(*handle as _);
                    GetWindowThreadProcessId(window, None) == *thread
                        && IsWindowVisible(window).as_bool()
                        && !IsIconic(window).as_bool()
                }
                Self::Monitor { handle, device } => {
                    let mut info = MONITORINFOEXW {
                        monitorInfo: MONITORINFO {
                            cbSize: size_of::<MONITORINFOEXW>() as u32,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    GetMonitorInfoW(HMONITOR(*handle as _), &mut info.monitorInfo).as_bool()
                        && info.szDevice == *device
                }
            }
        }
    }

    /// Открывает только привязанный объект, возвращая ошибку при потере источника.
    fn item(&self) -> Result<GraphicsCaptureItem> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        unsafe {
            match self {
                Self::Window { handle, .. } => interop.CreateForWindow(HWND(*handle as _)),
                Self::Monitor { handle, .. } => interop.CreateForMonitor(HMONITOR(*handle as _)),
            }
        }
    }
}

/// Завершает WinRT на том же потоке, где открыт захват.
struct WinRt;

impl Drop for WinRt {
    /// Освобождает инициализацию потока WinRT.
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

/// Захватывает выбранный источник или публикует событие об ошибке.
pub(super) fn capture(selection: Option<ScreenSource>, frames: &mut Frames) {
    if capture_source(selection.and_then(|source| source.target), frames).is_err() {
        frames.finish(CaptureStatus::Failed);
    }
}

/// Читает кадры из одной WGC-сессии до закрытия исходного окна или отмены.
fn capture_source(target: Option<Target>, frames: &mut Frames) -> Result<()> {
    let target = target.filter(Target::available).ok_or(E_FAIL)?;
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _winrt = WinRt;
    if !GraphicsCaptureSession::IsSupported()? {
        return Err(E_FAIL.into());
    }
    let item = target.item()?;
    let closed = Arc::new(AtomicBool::new(false));
    let closed_event = closed.clone();
    item.Closed(&TypedEventHandler::new(move |_, _| {
        closed_event.store(true, Ordering::Release);
        Ok(())
    }))?;

    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?
    };
    let device = device.ok_or(E_FAIL)?;
    let context = context.ok_or(E_FAIL)?;
    let dxgi = device.cast::<IDXGIDevice>()?;
    let winrt_device: IDirect3DDevice =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
    let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let mut size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, format, 2, size)?;
    let session = pool.CreateCaptureSession(&item)?;
    // В ранних версиях Windows 10 курсор уже включён, свойство добавлено позже.
    let _ = session.SetIsCursorCaptureEnabled(true);
    session.StartCapture()?;

    let result = (|| {
        let mut staging = None;
        while frames.running(Duration::from_secs(8)) {
            if closed.load(Ordering::Acquire) || !target.available() {
                return Err(E_FAIL.into());
            }
            if let Ok(frame) = pool.TryGetNextFrame() {
                let content = frame.ContentSize()?;
                if content != size {
                    frame.Close()?;
                    pool.Recreate(&winrt_device, format, 2, content)?;
                    staging = None;
                    size = content;
                } else if (2..=8192).contains(&size.Width) && (2..=8192).contains(&size.Height) {
                    if frames.needs_pixels() {
                        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                        let texture: ID3D11Texture2D = unsafe { surface.GetInterface()? };
                        let readback = match &staging {
                            Some(texture) => texture,
                            None => staging.insert(staging_texture(&device, &texture, size)?),
                        };
                        let rect = D3D11_BOX {
                            right: size.Width as u32,
                            bottom: size.Height as u32,
                            back: 1,
                            ..Default::default()
                        };
                        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                        unsafe {
                            context.CopySubresourceRegion(
                                readback,
                                0,
                                0,
                                0,
                                0,
                                &texture,
                                0,
                                Some(&rect),
                            );
                            context.Map(readback, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                            let bytes = std::slice::from_raw_parts(
                                map.pData.cast::<u8>(),
                                map.RowPitch as usize * size.Height as usize,
                            );
                            frames.frame(bytes, size.Width, size.Height, map.RowPitch);
                            context.Unmap(readback, 0);
                        }
                    } else {
                        frames.check_geometry(size.Width, size.Height);
                    }
                    frame.Close()?;
                } else {
                    return Err(E_FAIL.into());
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    })();
    let _ = session.Close();
    let _ = pool.Close();
    result
}

/// Создаёт буфер чтения, подходящий под видимую область исходного кадра.
fn staging_texture(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    source: &ID3D11Texture2D,
    size: SizeInt32,
) -> Result<ID3D11Texture2D> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut desc) };
    if desc.Width < size.Width as u32 || desc.Height < size.Height as u32 {
        return Err(E_FAIL.into());
    }
    desc.Width = size.Width as u32;
    desc.Height = size.Height as u32;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.MiscFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.ok_or(E_FAIL.into())
}
