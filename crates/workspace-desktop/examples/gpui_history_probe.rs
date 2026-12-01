//! Открывает рабочий список GPUI с локальной историей и управляемой догрузкой.

/// Открывает отдельное окно истории GPUI.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn main() {
    workspace_desktop::gpui_client::conversation::history_lab::run();
}

/// Сообщает, на какой платформе запускается прототип.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn main() {
    eprintln!("Прототип GPUI запускается на macOS и Windows");
}
