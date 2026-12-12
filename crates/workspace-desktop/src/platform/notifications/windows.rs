//! Оставляет Windows подключённой к общему контракту до появления WinRT-моста.
//! AppNotificationManager не входит в текущие Win32 bindings этого проекта.

use futures::{channel::mpsc, future::BoxFuture};

use super::{NotificationClick, NotificationError};

/// Заглушка явно сообщает, что Windows-доставка ещё не подключена.
pub(super) struct Center;

impl Center {
    /// Пока не создаёт центр: для AppNotificationManager нужен отдельный WinRT interop слой.
    pub(super) fn new() -> Option<Self> {
        None
    }

    /// Возвращает поток кликов, когда появится нативный event hookup.
    pub(super) fn take_clicks(&self) -> Option<mpsc::Receiver<NotificationClick>> {
        None
    }

    /// Сохраняет тип результата до появления поддерживаемого Windows API.
    pub(super) fn show(
        &self,
        _id: &str,
        _title: &str,
        _body: &str,
        _click: NotificationClick,
    ) -> BoxFuture<'static, Result<(), NotificationError>> {
        Box::pin(async { Err(NotificationError::Unavailable) })
    }
}
