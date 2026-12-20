//! Создаёт меню Workspace в строке macOS и передаёт команды разделов, показа и выхода.

use futures::channel::mpsc::UnboundedSender;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{
    ClassType, DeclaredClass, class, declare_class, msg_send, msg_send_id, mutability, sel,
};
use objc2_foundation::{MainThreadMarker, NSString};

/// Команда, которую меню передаёт оконному циклу.
#[derive(Debug, Clone)]
pub enum Command {
    Show,                 // Вернуть существующее окно.
    OpenSection(Section), // Открыть раздел в текущем окне.
    Quit,                 // Завершить оконный цикл.
}

/// Разделы, доступные из системного меню.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Section {
    Messenger, // Мессенджер текущего аккаунта.
    Calendar,  // Календарь текущего аккаунта.
    Mail,      // Почта текущего аккаунта.
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

declare_class!(
    /// Получает команды меню на главном потоке macOS.
    struct MenuTarget;

    unsafe impl ClassType for MenuTarget {
        type Super = NSObject;
        type Mutability = mutability::Immutable;
        const NAME: &'static str = "WorkspaceDesktopTrayTarget";
    }

    impl DeclaredClass for MenuTarget {
        type Ivars = UnboundedSender<Command>;
    }

    unsafe impl NSObjectProtocol for MenuTarget {}

    unsafe impl MenuTarget {
        /// Просит оболочку вернуть существующее окно.
        #[method(workspaceShow:)]
        fn show(&self, _sender: &NSObject) {
            let _ = self.ivars().unbounded_send(Command::Show);
        }

        /// Просит оболочку открыть мессенджер текущего аккаунта.
        #[method(workspaceMessenger:)]
        fn messenger(&self, _sender: &NSObject) {
            let _ = self
                .ivars()
                .unbounded_send(Command::OpenSection(Section::Messenger));
        }

        /// Просит оболочку открыть календарь текущего аккаунта.
        #[method(workspaceCalendar:)]
        fn calendar(&self, _sender: &NSObject) {
            let _ = self
                .ivars()
                .unbounded_send(Command::OpenSection(Section::Calendar));
        }

        /// Просит оболочку открыть почту текущего аккаунта.
        #[method(workspaceMail:)]
        fn mail(&self, _sender: &NSObject) {
            let _ = self.ivars().unbounded_send(Command::OpenSection(Section::Mail));
        }

        /// Просит оболочку завершить приложение.
        #[method(workspaceQuit:)]
        fn quit(&self, _sender: &NSObject) {
            let _ = self.ivars().unbounded_send(Command::Quit);
        }
    }
);

/// Держит значок и получателя команд, пока работает окно.
pub struct Tray {
    bar: Retained<NSObject>,       // Системная строка меню.
    item: Retained<NSObject>,      // Значок, который нужно убрать при выходе.
    show: Retained<NSObject>,      // Строка возврата окна, её подпись меняется при выборе языка.
    messenger: Retained<NSObject>, // Пункт мессенджера с подписью текущего языка.
    calendar: Retained<NSObject>,  // Пункт календаря с подписью текущего языка.
    mail: Retained<NSObject>,      // Пункт почты с подписью текущего языка.
    quit: Retained<NSObject>,      // Строка выхода с обновляемой подписью.
    _target: Retained<MenuTarget>, // AppKit хранит слабую ссылку на получателя.
}

impl Tray {
    /// Создаёт меню из главного потока. При сбое приложение оставляет обычное закрытие.
    pub fn install(
        _main_thread: MainThreadMarker,
        commands: UnboundedSender<Command>,
        show_label: &str,
        messenger_label: &str,
        calendar_label: &str,
        mail_label: &str,
        quit_label: &str,
    ) -> Option<Self> {
        // Все обращения к AppKit выполняются на главном потоке.
        unsafe {
            let bar: Retained<NSObject> = msg_send_id![class!(NSStatusBar), systemStatusBar];
            let item: Option<Retained<NSObject>> =
                msg_send_id![&bar, statusItemWithLength: -1.0f64];
            let item = item?;
            let button: Option<Retained<NSObject>> = msg_send_id![&item, button];
            let Some(button) = button else {
                let _: () = msg_send![&bar, removeStatusItem: &*item];
                return None;
            };
            let _: () = msg_send![&button, setTitle: &*NSString::from_str("Workspace")];
            let target: Retained<MenuTarget> =
                msg_send_id![super(MenuTarget::alloc().set_ivars(commands)), init];
            let menu: Retained<NSObject> = msg_send_id![class!(NSMenu), new];
            let [messenger, calendar, mail, show, quit] = [
                (messenger_label, sel!(workspaceMessenger:)),
                (calendar_label, sel!(workspaceCalendar:)),
                (mail_label, sel!(workspaceMail:)),
                (show_label, sel!(workspaceShow:)),
                (quit_label, sel!(workspaceQuit:)),
            ]
            .map(|(title, action)| {
                let menu_item: Allocated<NSObject> = msg_send_id![class!(NSMenuItem), alloc];
                let menu_item: Retained<NSObject> = msg_send_id![menu_item,
                    initWithTitle: &*NSString::from_str(title),
                    action: action,
                    keyEquivalent: &*NSString::from_str("")
                ];
                let _: () = msg_send![&menu_item, setTarget: &*target];
                let _: () = msg_send![&menu, addItem: &*menu_item];
                menu_item
            });
            let _: () = msg_send![&item, setMenu: &*menu];
            Some(Self {
                bar,
                item,
                show,
                messenger,
                calendar,
                mail,
                quit,
                _target: target,
            })
        }
    }

    /// Меняет только подписи, оставляя системный значок и команды на месте.
    pub fn set_labels(
        &self,
        _main_thread: MainThreadMarker,
        show: &str,
        messenger: &str,
        calendar: &str,
        mail: &str,
        quit: &str,
    ) {
        unsafe {
            let _: () = msg_send![&self.show, setTitle: &*NSString::from_str(show)];
            let _: () = msg_send![&self.messenger, setTitle: &*NSString::from_str(messenger)];
            let _: () = msg_send![&self.calendar, setTitle: &*NSString::from_str(calendar)];
            let _: () = msg_send![&self.mail, setTitle: &*NSString::from_str(mail)];
            let _: () = msg_send![&self.quit, setTitle: &*NSString::from_str(quit)];
        }
    }
}

impl Drop for Tray {
    /// Убирает значок из системной строки меню.
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&self.bar, removeStatusItem: &*self.item];
        }
    }
}
