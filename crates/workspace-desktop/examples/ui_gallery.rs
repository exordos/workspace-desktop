//! Показывает галерею компонентов или демонстрационный экран почты.

#[cfg(target_os = "macos")]
mod gallery;
#[path = "mail_gallery/mod.rs"]
mod mail_gallery;

/// Выбирает галерею почты по аргументу, иначе сохраняет прежний запуск.
fn main() {
    if std::env::args().any(|argument| argument == "--mail") {
        mail_gallery::run();
        return;
    }
    #[cfg(target_os = "macos")]
    gallery::run();
    #[cfg(not(target_os = "macos"))]
    eprintln!("Галерея GPUI запускается на macOS; для почты добавьте --mail");
}
