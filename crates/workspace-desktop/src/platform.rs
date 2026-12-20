//! Подключает системные адаптеры Desktop и общий реестр аккаунтов.

pub use workspace_core::auth::JsonAccountStore;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod profile;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use profile::state_directory;

#[cfg(target_os = "macos")]
mod keychain;

#[cfg(target_os = "macos")]
pub use keychain::MacKeychain;

#[cfg(all(
    feature = "gpui",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(crate) mod chat_keys;

#[cfg(all(feature = "gpui", any(target_os = "windows", target_os = "linux")))]
pub(crate) mod protected;

#[cfg(all(
    feature = "gpui",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(crate) mod clipboard;

#[cfg(all(
    feature = "gpui",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(crate) mod dock_badge;

#[cfg(all(target_os = "macos", feature = "gpui"))]
pub(crate) mod message_time;

#[cfg(all(feature = "gpui", any(target_os = "windows", target_os = "linux")))]
#[path = "platform/message_time_portable.rs"]
pub(crate) mod message_time;

#[cfg(all(
    feature = "gpui",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(crate) mod media;

#[cfg(all(
    feature = "gpui",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub(crate) mod microphone;

#[cfg(all(target_os = "macos", feature = "gpui"))]
pub(crate) mod command_keys;

#[cfg(any(feature = "macos-adapters", target_os = "windows"))]
pub mod notifications;

#[cfg(all(target_os = "macos", feature = "macos-adapters"))]
pub mod tray;

#[cfg(all(target_os = "macos", feature = "macos-adapters"))]
pub mod wake;
