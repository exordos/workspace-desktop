//! Проверяет добавление папки через настоящую боковую панель почты.

use super::*;
use crate::gpui_client::ui::ThemeMode;
use gpui::{Modifiers, Render, TestAppContext, size};

/// Окно с боковой панелью и наблюдением за изменениями её состояния.
struct SidebarWindow {
    inbox: Entity<MailInbox>, // Состояние панели.
    _observer: Subscription,  // Перерисовка после действий пользователя.
}

impl Render for SidebarWindow {
    /// Показывает ту же панель, что и экран почты.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        MailInbox::render_sidebar(&self.inbox, Palette::for_mode(ThemeMode::Dark), window, cx)
    }
}

/// Форма стоит после папок, а сохранённая папка становится обычной выбираемой строкой.
#[gpui::test]
fn created_folder_joins_the_folder_list(cx: &mut TestAppContext) {
    let (view, ui) = cx.add_window_view(|_, cx| {
        let inbox = cx.new(|cx| MailInbox::new(Language::Ru, cx));
        let observer = cx.observe(&inbox, |_, _, cx| cx.notify());
        SidebarWindow {
            inbox,
            _observer: observer,
        }
    });
    ui.simulate_resize(size(px(400.), px(1200.)));
    ui.run_until_parked();
    let add = ui
        .debug_bounds("mail-add-folder-0")
        .expect("кнопка добавления");
    ui.simulate_click(add.center(), Modifiers::none());
    ui.run_until_parked();
    let last = ui
        .debug_bounds("mail-folder-0-6")
        .expect("последняя стандартная папка");
    let form = ui
        .debug_bounds("mail-folder-create-form")
        .expect("форма создания");
    let add = ui
        .debug_bounds("mail-add-folder-0")
        .expect("кнопка добавления");
    assert!(last.bottom() <= form.top());
    assert!(form.bottom() <= add.top());
    ui.simulate_input("Новая папка");
    ui.simulate_keystrokes("enter");
    ui.run_until_parked();
    let created = ui.debug_bounds("mail-folder-0-7").expect("созданная папка");
    let add = ui
        .debug_bounds("mail-add-folder-0")
        .expect("кнопка добавления");
    assert!(last.bottom() <= created.top());
    assert!(created.bottom() <= add.top());
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert_eq!(inbox.folders[0][7].title, "Новая папка");
        assert_eq!(inbox.folder, 7);
    });
    let first = ui.debug_bounds("mail-folder-0-0").unwrap();
    ui.simulate_click(first.center(), Modifiers::none());
    ui.simulate_click(created.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert_eq!(view.read(app).inbox.read(app).folder, 7));
}

/// Форма другого ящика не меняет текущий выбор до сохранения и добавляет папку в нужный список.
#[gpui::test]
fn creating_in_another_mailbox_preserves_selection_until_save(cx: &mut TestAppContext) {
    let (view, ui) = cx.add_window_view(|_, cx| {
        let inbox = cx.new(|cx| MailInbox::new(Language::Ru, cx));
        let observer = cx.observe(&inbox, |_, _, cx| cx.notify());
        SidebarWindow {
            inbox,
            _observer: observer,
        }
    });
    ui.simulate_resize(size(px(400.), px(1600.)));
    ui.run_until_parked();
    let first = ui.debug_bounds("mail-folder-0-1").unwrap();
    ui.simulate_click(first.center(), Modifiers::none());
    let add = ui
        .debug_bounds("mail-add-folder-1")
        .expect("добавление во втором ящике");
    ui.simulate_click(add.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert_eq!((inbox.mailbox, inbox.folder), (0, 1));
        assert_eq!(inbox.creating_for, Some(1));
    });
    let last = ui.debug_bounds("mail-folder-1-6").unwrap();
    let form = ui.debug_bounds("mail-folder-create-form").unwrap();
    let add = ui.debug_bounds("mail-add-folder-1").unwrap();
    assert!(last.bottom() <= form.top() && form.bottom() <= add.top());
    let name = "Длинное название созданной папки второго почтового ящика";
    ui.simulate_input(name);
    ui.simulate_keystrokes("enter");
    ui.run_until_parked();
    let created = ui
        .debug_bounds("mail-folder-1-7")
        .expect("новая строка второго ящика");
    let add = ui.debug_bounds("mail-add-folder-1").unwrap();
    assert!(created.bottom() <= add.top());
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert_eq!((inbox.mailbox, inbox.folder), (1, 7));
        assert_eq!(inbox.folders[0].len(), 7);
        assert_eq!(inbox.folders[1][7].title, name);
    });
}
