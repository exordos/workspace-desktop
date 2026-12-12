//! Хранит желаемый и применённый значки Windows. Не обращается к операционной системе.

use super::BadgeState;

/// Значок и текст, который Windows сможет прочитать средствами доступности.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TaskbarBadge {
    pub(super) state: BadgeState, // Вид значка и точное число для счётчика.
    pub(super) description: String, // Локализованное описание, пустое при скрытом значке.
}

/// Отслеживает готовность кнопки и пропускает повторы успешных обновлений.
#[derive(Default)]
pub(super) struct TaskbarState {
    desired: TaskbarBadge, // Последнее состояние, которое запросила оболочка.
    applied: Option<TaskbarBadge>, // Последнее успешное обновление текущей кнопки.
    ready: bool,           // Текущая кнопка панели задач уже создана.
}

impl TaskbarState {
    /// Запоминает новое состояние, в том числе до создания кнопки.
    pub(super) fn set(&mut self, state: BadgeState, description: &str) {
        let state = match state {
            BadgeState::Count(0) => BadgeState::Hidden,
            state => state,
        };
        let description = if state == BadgeState::Hidden {
            ""
        } else {
            description
        };
        if self.desired.state != state || self.desired.description != description {
            self.desired = TaskbarBadge {
                state,
                description: description.into(),
            };
        }
    }

    /// После создания кнопки Windows ждёт повторной установки актуального значка.
    pub(super) fn button_created(&mut self) {
        self.ready = true;
        self.applied = None;
    }

    /// Закрывает кнопку и забывает значок, установленный на ней.
    #[cfg(any(target_os = "windows", test))]
    pub(super) fn button_removed(&mut self) {
        self.ready = false;
        self.applied = None;
    }

    /// Возвращает запрос, который можно отправить Windows сейчас.
    pub(super) fn pending(&self) -> Option<&TaskbarBadge> {
        (self.ready && self.applied.as_ref() != Some(&self.desired)).then_some(&self.desired)
    }

    /// Запоминает успешное обновление. После ошибки запрос остаётся доступен для повтора.
    pub(super) fn mark_applied(&mut self, badge: TaskbarBadge) {
        self.applied = Some(badge);
    }

    /// Возвращает состояние, запрошенное оболочкой.
    #[cfg(all(target_os = "windows", test, feature = "gpui-test"))]
    pub(super) fn desired_state(&self) -> BadgeState {
        self.desired.state
    }
}

#[cfg(test)]
mod tests;
