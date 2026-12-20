//! Запускает галерею компонентов, иконок, почты или выбора эмодзи.

#[path = "calendar_gallery/mod.rs"]
mod calendar_gallery;
mod emoji_gallery;
#[cfg(target_os = "macos")]
mod gallery;
mod icon_gallery;
#[path = "mail_gallery/mod.rs"]
mod mail_gallery;

/// Запускает выбранную галерею по аргументу командной строки.
fn main() {
    if std::env::args().any(|argument| argument == "--icons") {
        icon_gallery::run();
        return;
    }
    if std::env::args().any(|argument| argument == "--emoji") {
        emoji_gallery::run();
        return;
    }
    if std::env::args().any(|argument| argument == "--mail") {
        mail_gallery::run();
        return;
    }
    if std::env::args().any(|argument| argument == "--calendar") {
        calendar_gallery::run();
        return;
    }
    #[cfg(target_os = "macos")]
    gallery::run();
    #[cfg(not(target_os = "macos"))]
    eprintln!("Для галереи иконок добавьте --icons, для почты — --mail");
}
