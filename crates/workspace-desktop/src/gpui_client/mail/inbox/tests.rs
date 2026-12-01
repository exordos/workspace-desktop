//! Проверяет фильтр и выбор писем через реальные элементы списка.

use super::*;
use crate::gpui_client::{mail::MailPreview, ui::ThemeMode};
use gpui::{Modifiers, Render, TestAppContext, size};

/// Тестовое окно показывает тот же список, что и оболочка почты.
struct TestInbox {
    inbox: Entity<MailInbox>,          // Независимое состояние списка в окне.
    opened: Option<&'static str>,      // ID письма, открытого пользователем.
    open_count: usize,                 // Число событий открытия для проверки повторного клика.
    _subscriptions: Vec<Subscription>, // Связь списка с тестовым окном.
}

impl Render for TestInbox {
    /// Передаёт списку тестовую палитру и размеры окна.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        MailInbox::render_list(&self.inbox, Palette::for_mode(ThemeMode::Dark), window, cx)
    }
}

/// Фильтр оставляет непрочитанные письма, а выбор отмечает только нажатую строку.
#[gpui::test]
fn filters_and_selection_follow_clicks(cx: &mut TestAppContext) {
    let (view, ui) = cx.add_window_view(|_, cx| {
        let inbox = cx.new(|cx| MailInbox::new(Language::Ru, cx));
        let observer = cx.observe(&inbox, |_, _, cx| cx.notify());
        let events = cx.subscribe(&inbox, |this: &mut TestInbox, _, event, cx| {
            if let MailInboxEvent::Open(message) = event {
                this.opened = Some(message.id);
                this.open_count += 1;
                cx.notify();
            }
        });
        TestInbox {
            inbox,
            opened: None,
            open_count: 0,
            _subscriptions: vec![observer, events],
        }
    });
    ui.simulate_resize(size(px(1000.), px(700.)));
    ui.run_until_parked();
    let filter = ui
        .debug_bounds("mail-filter-1")
        .expect("кнопка непрочитанных");
    ui.simulate_click(filter.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert!(inbox.unread_only);
        assert_eq!(inbox.visible(app).len(), 2);
    });
    let search = ui.debug_bounds("mail-search").expect("поле поиска");
    ui.simulate_click(search.center(), Modifiers::none());
    ui.simulate_input("Анна");
    ui.run_until_parked();
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert_eq!(inbox.visible(app)[0].request.id, "demo-1");
        assert_eq!(inbox.visible(app).len(), 1);
    });
    let clear = ui
        .debug_bounds("mail-clear-search")
        .expect("очистка поиска");
    ui.simulate_click(clear.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert_eq!(view.read(app).inbox.read(app).visible(app).len(), 2));
    let mode = ui.debug_bounds("mail-select-mode").expect("кнопка выбора");
    ui.simulate_click(mode.center(), Modifiers::none());
    ui.run_until_parked();
    let row = ui.debug_bounds("mail-row-demo-1").expect("первое письмо");
    assert_eq!(row.size.height, px(48.));
    ui.simulate_click(row.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| {
        let inbox = view.read(app).inbox.read(app);
        assert_eq!(inbox.selected.len(), 1);
        assert!(inbox.selected.contains("demo-1"));
    });
    let mode = ui
        .debug_bounds("mail-select-mode")
        .expect("выход из выбора");
    ui.simulate_click(mode.center(), Modifiers::none());
    ui.run_until_parked();
    ui.update(|window, app| {
        let inbox = view.read(app).inbox.read(app);
        window.focus(&inbox.row_focus["demo-1"]);
    });
    ui.simulate_keystrokes("enter");
    ui.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(view.read(app).opened, Some("demo-1"));
        assert_eq!(view.read(app).open_count, 1);
    });
}

/// Архив в режиме выбора совпадает с широким макетом, а на узком окне панели переносятся.
#[gpui::test]
fn inbox_geometry_matches_design(cx: &mut TestAppContext) {
    let (_, ui) = cx.add_window_view(|_, cx| MailPreview::new(Language::Ru, cx));
    ui.simulate_resize(size(px(1920.), px(1080.)));
    ui.run_until_parked();
    for selector in ["mail-folder-0-4", "mail-select-mode", "mail-row-archive-01"] {
        let control = ui.debug_bounds(selector).expect(selector);
        ui.simulate_click(control.center(), Modifiers::none());
        ui.run_until_parked();
    }
    let group = ui
        .debug_bounds("mail-filters-group")
        .expect("группа фильтров");
    let first = ui.debug_bounds("mail-filter-0").expect("первый фильтр");
    let second = ui.debug_bounds("mail-filter-1").expect("второй фильтр");
    let search = ui.debug_bounds("mail-search-box").expect("поиск");
    let row = ui
        .debug_bounds("mail-row-archive-01")
        .expect("строка письма");
    assert_eq!(group.size, size(px(364.), px(40.)));
    assert!((first.size.width - px(181.5)).abs() <= px(0.5));
    assert!((second.size.width - px(181.5)).abs() <= px(0.5));
    assert_eq!(first.size.height, px(38.));
    assert_eq!(second.size.height, px(38.));
    assert!((second.origin.x - first.origin.x - first.size.width - px(1.)).abs() <= px(0.5));
    assert_eq!(search.size, size(px(364.), px(40.)));
    assert_eq!(row.size.width, px(1563.));
    assert_eq!(row.size.height, px(48.));

    for (width, height) in [(1920., 1080.), (1280., 860.), (900., 700.), (700., 600.)] {
        ui.simulate_resize(size(px(width), px(height)));
        ui.run_until_parked();
        let heading = ui
            .debug_bounds("mail-list-heading")
            .expect("название папки");
        let controls = ui
            .debug_bounds("mail-list-controls")
            .expect("панель фильтров");
        let filters = ui
            .debug_bounds("mail-filters-group")
            .expect("группа фильтров");
        let toggle = ui.debug_bounds("mail-select-mode").expect("режим выбора");
        let search = ui.debug_bounds("mail-search-box").expect("поиск");
        let tune = ui
            .debug_bounds("mail-search-filters")
            .expect("дополнительные фильтры");
        let left = ui
            .debug_bounds("mail-preview-bulk-0")
            .expect("действие слева");
        let right = ui
            .debug_bounds("mail-preview-bulk-7")
            .expect("действие справа");
        let row = ui
            .debug_bounds("mail-row-archive-01")
            .expect("строка письма");
        let sender = ui
            .debug_bounds("mail-row-sender-archive-01")
            .expect("отправитель");
        let subject = ui
            .debug_bounds("mail-row-subject-archive-01")
            .expect("тема письма");
        let time = ui
            .debug_bounds("mail-row-time-archive-01")
            .expect("время письма");

        assert_eq!(heading.bottom(), controls.top());
        assert_eq!(toggle.size, size(px(129.), px(40.)));
        assert_eq!(toggle.left() - filters.right(), px(8.));
        assert_eq!(search.right() + px(8.), tune.left());
        assert_eq!(tune.right(), controls.right());
        if width >= 1280. {
            assert_eq!(search.top(), filters.top());
            assert!(search.left() >= toggle.right() + px(8.));
        } else {
            assert_eq!(search.top(), filters.bottom() + px(8.));
        }
        assert_eq!(left.top(), controls.bottom() + px(12.));
        assert_eq!(left.size, size(px(40.), px(40.)));
        assert_eq!(right.size, left.size);
        assert_eq!(left.left(), controls.left());
        assert_eq!(right.right(), controls.right());
        if width == 700. {
            assert_eq!(right.top(), left.bottom() + px(8.));
        } else {
            assert_eq!(right.top(), left.top());
        }
        assert!(row.top() >= right.bottom() + px(4.));
        assert!(subject.size.width > px(0.));
        assert!(sender.right() < subject.left());
        assert!(subject.right() < time.left());
        assert_eq!(time.right() + px(12.), row.right());
    }
}
/// Граница суток и переход года сравниваются по календарным датам.
#[test]
fn groups_use_calendar_days_across_midnight_and_year() {
    let today = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    assert_eq!(day_group(today, today), 0);
    assert_eq!(
        day_group(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(), today),
        1
    );
    assert_eq!(
        day_group(NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(), today),
        2
    );
}

/// Длинный третий ящик позволяет проверить прокрутку без повторяющихся ID.
#[test]
fn third_mailbox_contains_unique_scroll_samples() {
    let samples = samples();
    let ids: HashSet<_> = samples.iter().map(|sample| sample.request.id).collect();
    assert_eq!(ids.len(), samples.len());
    assert!(
        samples
            .iter()
            .filter(|sample| sample.mailbox == 2 && sample.folder == 0)
            .count()
            >= 20
    );
    assert_ne!(
        MailDestination::Archive.folder(),
        MailDestination::Spam.folder()
    );
    assert_ne!(
        MailDestination::Spam.folder(),
        MailDestination::Trash.folder()
    );
}
