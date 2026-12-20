//! Меняет значок запущенного Workspace в Dock по системному оформлению macOS.

use std::cell::Cell;

use gpui::{App, Global, Window};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, sel};
use objc2_app_kit::{NSApplication, NSApplicationDidBecomeActiveNotification, NSImage};
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSDistributedNotificationCenter, NSGlobalDomain, NSNotification,
    NSNotificationCenter, NSNotificationSuspensionBehavior, NSString, NSUserDefaults,
};

/// Подключает одну подписку на оформление Dock после открытия рабочего окна.
pub(super) fn install(_window: &mut Window, app: &mut App) {
    if cfg!(test) || app.has_global::<DockIconObserver>() {
        return;
    }
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let Some(image) = load_dark_icon(main_thread) else {
        // При запуске отдельного бинарника Dock сохраняет системный значок по умолчанию.
        log::debug!("event=workspace_dock_icon_unavailable reason=missing_bundle_resource");
        return;
    };
    app.set_global(DockIconObserver::subscribe(main_thread, image));
}

/// Загружает тёмный ICNS из ресурсов подписанного приложения.
fn load_dark_icon(main_thread: MainThreadMarker) -> Option<Retained<NSImage>> {
    let name = NSString::from_str("app-icon-dark");
    let extension = NSString::from_str("icns");
    unsafe {
        let url =
            NSBundle::mainBundle().URLForResource_withExtension(Some(&name), Some(&extension))?;
        NSImage::initWithContentsOfURL(main_thread.alloc(), &url)
    }
}

/// Считывает действующее оформление пользователя из системного домена.
fn system_uses_dark_icon() -> bool {
    let key = NSString::from_str("AppleInterfaceStyle");
    let dark = NSString::from_str("Dark");
    // У окна может быть своя тема, поэтому читаем системное значение при каждом сигнале.
    let domain =
        unsafe { NSUserDefaults::standardUserDefaults().persistentDomainForName(NSGlobalDomain) };
    domain
        .as_deref()
        .and_then(|domain| domain.get(&key))
        .is_some_and(|style| dark.isEqual(style))
}

/// Хранит загруженный значок и помнит оформление, уже применённое к Dock.
struct DockIconState {
    dark_image: Retained<NSImage>, // Тёмная версия из пакета приложения.
    was_dark: Cell<bool>,          // true, когда Dock показывает тёмную версию.
}

declare_class!(
    /// Получает нативные уведомления на главном потоке.
    struct DockIconTarget;

    unsafe impl ClassType for DockIconTarget {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "WorkspaceDesktopDockIconTarget";
    }

    impl DeclaredClass for DockIconTarget {
        type Ivars = DockIconState;
    }

    unsafe impl NSObjectProtocol for DockIconTarget {}

    unsafe impl DockIconTarget {
        /// Считывает тему заново при смене оформления или активации приложения.
        #[method(workspaceDockAppearanceChanged:)]
        fn appearance_changed(&self, _notification: &NSNotification) {
            if let Some(main_thread) = MainThreadMarker::new() {
                self.update_icon(main_thread);
            }
        }
    }
);

impl DockIconTarget {
    /// Применяет новый значок к Dock только при смене системной темы.
    fn update_icon(&self, main_thread: MainThreadMarker) {
        let state = self.ivars();
        let dark = system_uses_dark_icon();
        if state.was_dark.replace(dark) == dark {
            return;
        }

        // nil возвращает светлый значок из Info.plist и сохраняет штатное оформление Dock.
        let image = dark.then_some(&*state.dark_image);
        unsafe {
            let app = NSApplication::sharedApplication(main_thread);
            app.setApplicationIconImage(image);
            // Вид плитки с красной точкой сам перерисовывает обновлённый значок.
            app.dockTile().display();
        }
        let theme = if dark { "dark" } else { "light" };
        log::debug!("event=workspace_dock_icon_updated theme={theme}");
    }
}

/// Удерживает получателя уведомлений и снимает обе подписки при завершении GPUI.
struct DockIconObserver {
    system: Retained<NSDistributedNotificationCenter>, // Уведомления о теме из других процессов.
    local: Retained<NSNotificationCenter>,             // Уведомления об активации приложения.
    target: Retained<DockIconTarget>, // Получатель остаётся жив до снятия подписок.
}

impl DockIconObserver {
    /// Сразу применяет тему и отслеживает её, пока приложение работает.
    fn subscribe(main_thread: MainThreadMarker, dark_image: Retained<NSImage>) -> Self {
        let system_signal = NSString::from_str("AppleInterfaceThemeChangedNotification");
        let selector = sel!(workspaceDockAppearanceChanged:);
        let state = DockIconState {
            dark_image,
            was_dark: Cell::new(false),
        };

        // Обработчик обращается только к AppKit. Состояние окна GPUI ему не требуется.
        unsafe {
            let target: Retained<DockIconTarget> = msg_send_id![
                super(main_thread.alloc::<DockIconTarget>().set_ivars(state)),
                init
            ];
            let system = NSDistributedNotificationCenter::defaultCenter();
            system.addObserver_selector_name_object_suspensionBehavior(
                &target,
                selector,
                Some(&system_signal),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );

            // Сверяемся при активации на случай пропуска системного уведомления.
            let local = NSNotificationCenter::defaultCenter();
            local.addObserver_selector_name_object(
                &target,
                selector,
                Some(NSApplicationDidBecomeActiveNotification),
                Some(&NSApplication::sharedApplication(main_thread)),
            );
            target.update_icon(main_thread);
            Self {
                system,
                local,
                target,
            }
        }
    }
}

impl Global for DockIconObserver {}

impl Drop for DockIconObserver {
    /// Убирает регистрацию до освобождения объекта, получавшего уведомления.
    fn drop(&mut self) {
        unsafe {
            self.system.removeObserver(&self.target);
            self.local.removeObserver(&self.target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет, что AppKit может вызывать обработчик по зарегистрированному селектору.
    #[test]
    fn registers_native_appearance_callback() {
        assert!(
            DockIconTarget::class()
                .instance_method(sel!(workspaceDockAppearanceChanged:))
                .is_some()
        );
    }
}
