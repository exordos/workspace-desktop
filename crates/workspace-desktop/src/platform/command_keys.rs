//! Передаёт приложению изменения левой и правой клавиши Command на macOS.
//! Здесь находятся состояние сторон, локальный монитор событий окна и тесты преобразования флагов.

use std::{cell::RefCell, ptr::NonNull};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplication, NSEvent, NSFlagsChangedMask};
use objc2_foundation::MainThreadMarker;

/// Состояние двух физических клавиш Command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandKeyState {
    pub(crate) left: bool,  // Левая клавиша Command нажата.
    pub(crate) right: bool, // Правая клавиша Command нажата.
}

/// Следит за событиями клавиш одного окна и снимает подписку при удалении.
pub(crate) struct CommandKeyObserver {
    monitor: Retained<AnyObject>, // Метка локального монитора, которую нужно передать AppKit при снятии.
    _main_thread: MainThreadMarker, // AppKit создаёт и удаляет монитор на главном потоке.
}

impl CommandKeyObserver {
    /// Подписывается на изменения Command в указанном окне и возвращает каждое событие без изменений.
    pub(crate) fn install(
        window_number: isize,
        changed: impl FnMut(CommandKeyState) + 'static,
    ) -> Option<Self> {
        let main_thread = MainThreadMarker::new()?;
        let changed = RefCell::new(changed);
        let callback = RcBlock::new(move |event: NonNull<NSEvent>| {
            let event_ref = unsafe { event.as_ref() };
            // Локальный монитор получает события всего приложения; оставляем только окно-владелец.
            let event_window = unsafe { event_ref.windowNumber() };
            let event_window = if event_window == 0 {
                // Некоторые события модификатора не содержат окно; в момент их доставки AppKit уже выбрал key window.
                unsafe {
                    NSApplication::sharedApplication(main_thread)
                        .keyWindow()
                        .map(|window| window.windowNumber())
                        .unwrap_or(0)
                }
            } else {
                event_window
            };
            if event_window == window_number {
                let key_code = unsafe { event_ref.keyCode() };
                if key_code == 54 || key_code == 55 {
                    let flags = unsafe { event_ref.modifierFlags() }.0 as u32;
                    (changed.borrow_mut())(state_from_device_flags(flags));
                }
            }
            event.as_ptr()
        });
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSFlagsChangedMask, &callback)
        }?;
        Some(Self {
            monitor,
            _main_thread: main_thread,
        })
    }
}

impl Drop for CommandKeyObserver {
    /// Удаляет локальный монитор, чтобы его блок больше не вызывался.
    fn drop(&mut self) {
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}

/// Читает левый и правый Command из младших, привязанных к устройству битов AppKit.
fn state_from_device_flags(flags: u32) -> CommandKeyState {
    // Значения совпадают с NX_DEVICELCMDKEYMASK и NX_DEVICERCMDKEYMASK из IOLLEvent.h.
    CommandKeyState {
        left: flags & 0x0008 != 0,
        right: flags & 0x0010 != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandKeyState, state_from_device_flags};

    /// Стороны Command меняются независимо даже при одновременном удержании.
    #[test]
    fn reads_each_command_side_from_device_flags() {
        assert_eq!(state_from_device_flags(0), CommandKeyState::default());
        assert_eq!(
            state_from_device_flags(0x0008),
            CommandKeyState {
                left: true,
                right: false,
            }
        );
        assert_eq!(
            state_from_device_flags(0x0018),
            CommandKeyState {
                left: true,
                right: true,
            }
        );
        assert_eq!(
            state_from_device_flags(0x0010),
            CommandKeyState {
                left: false,
                right: true,
            }
        );
    }
}
