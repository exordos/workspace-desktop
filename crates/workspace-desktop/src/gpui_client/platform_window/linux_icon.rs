//! Обновляет значок главного окна X11 при смене системной темы.
//! Находит окно Workspace и передаёт оконному менеджеру подходящий набор PNG.

use std::{collections::HashSet, error::Error, io, time::Duration};

use futures::{StreamExt, channel::mpsc};
use gpui::{App, BackgroundExecutor, Window, WindowAppearance};
use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode, Window as X11Window},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

const APP_ID: &[u8] = b"com.exordos.workspace-desktop"; // Класс окна и имя ярлыка.
const CHANGE_PROPERTY_HEADER_BYTES: usize = 28; // 24 байта запроса и до 4 байт для BIG-REQUESTS.

x11rb::atom_manager! {
    /// Свойства X11 для поиска окна и записи его значка.
    IconAtoms: IconAtomsCookie {
        _NET_CLIENT_LIST, // Список окон от оконного менеджера.
        _NET_WM_PID,      // Номер процесса, которому принадлежит окно.
        _NET_WM_ICON,     // Изображения для значка окна.
    }
}

/// Набор изображений для системного оформления окна.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IconTheme {
    Light, // Чёрный знак на белой подложке.
    Dark,  // Белый знак на графитовой подложке.
}

impl From<WindowAppearance> for IconTheme {
    /// Выбирает набор по оформлению ОС, которое GPUI получает от XDG Desktop Portal.
    fn from(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
        }
    }
}

/// Передаёт начальную тему окна и последующие изменения фоновому соединению X11.
pub(super) fn install(window: &mut Window, app: &mut App) {
    if app.compositor_name() != "X11" {
        return;
    }

    let (sender, receiver) = mpsc::unbounded();
    let _ = sender.unbounded_send(IconTheme::from(window.appearance()));
    window
        .observe_window_appearance(move |window, _| {
            let _ = sender.unbounded_send(IconTheme::from(window.appearance()));
        })
        .detach();

    let executor = app.background_executor();
    let timers = executor.clone();
    executor
        .spawn(async move {
            if let Err(error) = update_icons(timers, receiver).await {
                log::warn!("event=workspace_x11_icon_failed error={error}");
            }
        })
        .detach();
}

/// Ставит первый значок и обновляет его при смене темы до закрытия окна.
async fn update_icons(
    executor: BackgroundExecutor,
    mut themes: mpsc::UnboundedReceiver<IconTheme>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (connection, screen) = x11rb::connect(None)?;
    let atoms = IconAtoms::new(&connection)?.reply()?;
    let root = connection.setup().roots[screen].root;
    let window = find_window(&executor, &connection, &atoms, root).await?;
    let max_cardinals = connection
        .maximum_request_bytes()
        .saturating_sub(CHANGE_PROPERTY_HEADER_BYTES)
        / size_of::<u32>();

    let mut current = None;
    while let Some(theme) = themes.next().await {
        if current == Some(theme) {
            continue;
        }
        let pixels = encode_icons(theme, max_cardinals)?;
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                atoms._NET_WM_ICON,
                AtomEnum::CARDINAL,
                &pixels,
            )?
            .check()?;
        current = Some(theme);
    }
    Ok(())
}

/// Находит единственное окно процесса с классом Workspace после регистрации в оконном менеджере.
async fn find_window(
    executor: &BackgroundExecutor,
    connection: &RustConnection,
    atoms: &IconAtoms,
    root: X11Window,
) -> Result<X11Window, Box<dyn Error + Send + Sync>> {
    // GPUI 0.2.2 не выдаёт дескриптор окна X11. Ищем окно по PID и классу, которые он задаёт.
    for _ in 0..8 {
        let clients = connection
            .get_property(
                false,
                root,
                atoms._NET_CLIENT_LIST,
                AtomEnum::WINDOW,
                0,
                4096,
            )?
            .reply()?;
        let children = connection.query_tree(root)?.reply()?.children;
        let candidates = clients
            .value32()
            .into_iter()
            .flatten()
            .chain(children)
            .collect::<HashSet<_>>();
        let mut own_windows = candidates
            .into_iter()
            .filter(|&window| is_workspace_window(connection, atoms, window));
        if let Some(window) = own_windows.next()
            && own_windows.next().is_none()
        {
            return Ok(window);
        }
        executor.timer(Duration::from_millis(80)).await;
    }
    Err(io::Error::other("X11 window with Workspace Desktop PID and class was not found").into())
}

/// Сверяет два свойства окна и пропускает окна, закрытые во время поиска.
fn is_workspace_window(connection: &RustConnection, atoms: &IconAtoms, window: X11Window) -> bool {
    let pid_matches = connection
        .get_property(false, window, atoms._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)
        .ok()
        .and_then(|request| request.reply().ok())
        .and_then(|reply| reply.value32()?.next())
        == Some(std::process::id());
    pid_matches
        && connection
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 32)
            .ok()
            .and_then(|request| request.reply().ok())
            .is_some_and(|reply| reply.value.split(|&byte| byte == 0).nth(1) == Some(APP_ID))
}

/// Кодирует изображения в CARDINAL ARGB и оставляет только размеры, которые помещаются в запрос.
fn encode_icons(theme: IconTheme, max_cardinals: usize) -> image::ImageResult<Vec<u32>> {
    let files: [&[u8]; 5] = match theme {
        IconTheme::Light => [
            include_bytes!("../../../assets/branding/app-icon-16.png"),
            include_bytes!("../../../assets/branding/app-icon-32.png"),
            include_bytes!("../../../assets/branding/app-icon-48.png"),
            include_bytes!("../../../assets/branding/app-icon-64.png"),
            include_bytes!("../../../assets/branding/app-icon-128.png"),
        ],
        IconTheme::Dark => [
            include_bytes!("../../../assets/branding/app-icon-dark-16.png"),
            include_bytes!("../../../assets/branding/app-icon-dark-32.png"),
            include_bytes!("../../../assets/branding/app-icon-dark-48.png"),
            include_bytes!("../../../assets/branding/app-icon-dark-64.png"),
            include_bytes!("../../../assets/branding/app-icon-dark-128.png"),
        ],
    };

    let mut icons = Vec::new();
    for file in files {
        let image =
            image::load_from_memory_with_format(file, image::ImageFormat::Png)?.into_rgba8();
        if icons.len() + 2 + image.as_raw().len() / 4 > max_cardinals {
            break;
        }
        icons.extend([image.width(), image.height()]);
        // По EWMH прозрачность занимает старший байт, за ней идут красный, зелёный и синий.
        icons.extend(image.pixels().map(|pixel| {
            let [red, green, blue, alpha] = pixel.0;
            u32::from_be_bytes([alpha, red, green, blue])
        }));
    }
    Ok(icons)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет формат первого размера и прозрачность в обеих темах.
    #[test]
    fn packs_light_and_dark_images_for_x11() {
        let light = encode_icons(IconTheme::Light, 258).unwrap();
        let dark = encode_icons(IconTheme::Dark, 258).unwrap();
        assert_eq!(light.len(), 258);
        assert_eq!(dark.len(), 258);
        assert_eq!(&light[..3], &[16, 16, 0]);
        assert_eq!(&dark[..3], &[16, 16, 0]);
        assert_eq!(light[10], 0xffff_ffff);
        assert_eq!(dark[10], 0xff1b_1b1d);
    }
}
