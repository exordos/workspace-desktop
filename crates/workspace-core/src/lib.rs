//! Объявляет модули ядра Workspace Desktop.
//! Здесь подключены запуск, авторизация, справочник, почта, мессенджер, события и хранение.

pub mod auth;
pub mod bootstrap;
pub mod calendar;
pub mod context;
pub mod directory;
pub mod iam_http;
pub mod mail;
pub mod messenger;
pub mod notification_target;
pub mod push_registration;
pub mod runtime;
pub mod storage;
pub mod sync;
pub mod update_policy;
pub mod workspace_direct;
