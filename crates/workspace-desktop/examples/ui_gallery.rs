//! Запускает общую галерею компонентов, экран почты или выбор эмодзи.

mod emoji_gallery;
#[cfg(target_os = "macos")]
mod gallery;
#[path = "mail_gallery/mod.rs"]
mod mail_gallery;

/// Запускает выбранную галерею по аргументу командной строки.
fn main() {
    if std::env::args().any(|argument| argument == "--emoji") {
        emoji_gallery::run();
        return;
    }
    if std::env::args().any(|argument| argument == "--mail") {
        mail_gallery::run();
        return;
    }
    #[cfg(target_os = "macos")]
    gallery::run();
    #[cfg(not(target_os = "macos"))]
    eprintln!("Галерея GPUI запускается на macOS; для почты добавьте --mail");
}
