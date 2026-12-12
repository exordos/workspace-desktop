//! Показывает системный индикатор непрочитанного в Dock или на панели задач.
//! Поддерживает снятие индикатора, системное число и красную точку поверх значка.

/// Состояние системного индикатора, выбранное оболочкой.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BadgeState {
    #[default]
    Hidden, // Индикатор скрыт.
    Count(u64), // Число непрочитанного активной организации.
    Dot,        // В фоновой организации есть непрочитанное.
}

#[cfg(target_os = "macos")]
pub(crate) use macos::DockBadge;

#[cfg(any(target_os = "windows", test))]
mod taskbar_state;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(crate) use windows::DockBadge;

/// Адаптер для платформ, где системный индикатор пока не подключён.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[derive(Default)]
pub(crate) struct DockBadge {
    _unsupported: (), // Позволяет использовать единый способ создания адаптера на всех ОС.
    #[cfg(all(test, feature = "gpui-test"))]
    state: BadgeState, // Последнее состояние, переданное оболочкой в тесте.
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl DockBadge {
    /// Принимает состояние без обращения к ОС.
    pub(crate) fn set(&mut self, _state: BadgeState) {
        #[cfg(all(test, feature = "gpui-test"))]
        {
            self.state = _state;
        }
    }

    /// Возвращает последнее состояние для проверки сигналов оболочки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn state(&self) -> BadgeState {
        self.state
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::BadgeState;
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol;
    use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability};
    use objc2_app_kit::{
        NSApplication, NSAutoresizingMaskOptions, NSBezierPath, NSColor, NSDockTile, NSView,
    };
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

    /// Изменение, которое надо применить к Dock.
    #[derive(Debug, PartialEq, Eq)]
    struct DockUpdate {
        restore_view: bool, // Нужно вернуть прежний вид Dock перед применением состояния.
        state: BadgeState,  // Новое состояние после удаления предыдущего индикатора.
    }

    impl DockUpdate {
        /// Пропускает повторы и отмечает переходы, при которых нужно убрать точку.
        fn between(previous: BadgeState, requested: BadgeState) -> Option<Self> {
            let state = match requested {
                BadgeState::Count(0) => BadgeState::Hidden,
                state => state,
            };
            (previous != state).then_some(Self {
                restore_view: previous == BadgeState::Dot,
                state,
            })
        }
    }

    /// Обновляет плитку приложения на главном потоке и удерживает исходный вид плитки.
    #[derive(Default)]
    pub(crate) struct DockBadge {
        state: BadgeState,                       // Последнее применённое состояние.
        original_view: Option<Retained<NSView>>, // Исходный вид плитки, None для стандартной иконки.
    }

    impl DockBadge {
        /// Применяет счётчик или точку через AppKit. Вне главного потока Dock не трогаем.
        pub(crate) fn set(&mut self, state: BadgeState) {
            let Some(update) = DockUpdate::between(self.state, state) else {
                return;
            };
            // Тесты оболочки проходят без подключения к системному Dock.
            if cfg!(test) {
                self.state = update.state;
                return;
            }
            let Some(main_thread) = MainThreadMarker::new() else {
                return;
            };

            // AppKit доступен на главном потоке. Обновляем плитку после смены её содержимого.
            unsafe {
                let tile = NSApplication::sharedApplication(main_thread).dockTile();
                if update.restore_view {
                    tile.setContentView(self.original_view.take().as_deref());
                }

                match update.state {
                    BadgeState::Hidden => tile.setBadgeLabel(None),
                    BadgeState::Count(count) => {
                        let label = NSString::from_str(&count.to_string());
                        tile.setBadgeLabel(Some(&label));
                    }
                    BadgeState::Dot => self.show_dot(&tile, main_thread),
                }
                tile.display();
            }
            self.state = update.state;
        }

        /// Возвращает последнее состояние для проверки сигналов оболочки.
        #[cfg(all(test, feature = "gpui-test"))]
        pub(crate) fn state(&self) -> BadgeState {
            self.state
        }

        /// Скрывает системное число и ставит вид, который рисует красную точку.
        fn show_dot(&mut self, tile: &NSDockTile, main_thread: MainThreadMarker) {
            // Отдельный вид сохраняет applicationIconImage под управлением системной темы.
            unsafe {
                let view = UnreadDotView::new(main_thread, tile.size());
                self.original_view = tile.contentView(main_thread);
                tile.setBadgeLabel(None);
                view.setAutoresizingMask(
                    NSAutoresizingMaskOptions::NSViewWidthSizable
                        | NSAutoresizingMaskOptions::NSViewHeightSizable,
                );
                tile.setContentView(Some(&view));
            }
        }
    }

    impl Drop for DockBadge {
        /// Снимает индикатор при уничтожении владельца на главном потоке.
        fn drop(&mut self) {
            self.set(BadgeState::Hidden);
        }
    }

    declare_class!(
        /// Рисует текущий значок приложения и круг в правом верхнем углу плитки.
        struct UnreadDotView;

        unsafe impl ClassType for UnreadDotView {
            type Super = NSView;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "WorkspaceDesktopUnreadDotView";
        }

        impl DeclaredClass for UnreadDotView {
            type Ivars = ();
        }

        unsafe impl NSObjectProtocol for UnreadDotView {}

        unsafe impl UnreadDotView {
            /// Рисует плитку в графическом контексте, который подготовил AppKit.
            #[method(drawRect:)]
            fn draw_rect(&self, _dirty_rect: NSRect) {
                let Some(main_thread) = MainThreadMarker::new() else {
                    return;
                };
                let bounds = self.bounds();
                // Стандартный NSView отсчитывает координату Y от нижней границы.
                let side = bounds.size.width.min(bounds.size.height);
                let diameter = side * 0.22;
                let inset = side * 0.04;
                let dot = NSRect::new(
                    NSPoint::new(
                        bounds.origin.x + bounds.size.width - diameter - inset,
                        bounds.origin.y + bounds.size.height - diameter - inset,
                    ),
                    NSSize::new(diameter, diameter),
                );
                unsafe {
                    if let Some(icon) = NSApplication::sharedApplication(main_thread).applicationIconImage() {
                        icon.drawInRect(bounds);
                    }
                    NSColor::systemRedColor().setFill();
                    NSBezierPath::bezierPathWithOvalInRect(dot).fill();
                }
            }
        }
    );

    impl UnreadDotView {
        /// Создаёт нативный вид по размеру плитки Dock.
        fn new(main_thread: MainThreadMarker, size: NSSize) -> Retained<Self> {
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
            // У выделенного объекта уже заданы поля, осталось настроить рамку NSView.
            unsafe {
                msg_send_id![super(main_thread.alloc::<Self>().set_ivars(())), initWithFrame: frame]
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Проверяет повторы, смену числа, переходы через точку и очистку.
        #[test]
        fn dock_badge_updates_restore_the_original_view_only_when_leaving_dot() {
            use BadgeState::{Count, Dot, Hidden};

            for (previous, next, expected) in [
                (Hidden, Hidden, None),
                (Hidden, Count(0), None),
                (Hidden, Count(7), Some((false, Count(7)))),
                (Hidden, Dot, Some((false, Dot))),
                (Count(7), Count(7), None),
                (Count(7), Count(2), Some((false, Count(2)))),
                (Count(7), Dot, Some((false, Dot))),
                (Count(7), Hidden, Some((false, Hidden))),
                (Dot, Dot, None),
                (Dot, Count(2), Some((true, Count(2)))),
                (Dot, Count(0), Some((true, Hidden))),
                (Dot, Hidden, Some((true, Hidden))),
            ] {
                assert_eq!(
                    DockUpdate::between(previous, next),
                    expected.map(|(restore_view, state)| DockUpdate {
                        restore_view,
                        state
                    }),
                    "{previous:?} -> {next:?}",
                );
            }
        }
    }
}
