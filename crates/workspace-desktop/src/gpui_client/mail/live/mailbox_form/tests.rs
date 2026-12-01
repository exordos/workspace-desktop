//! Проверяет клавиатурный ввод, события и восстановление формы при неизвестном результате.

use std::{cell::RefCell, rc::Rc};

use gpui::{Modifiers, TestAppContext, VisualTestContext, size};

use super::*;

/// Оборачивает диалог в экран с отдельной точкой возврата фокуса.
struct Root {
    form: Entity<MailboxForm>, // Форма, открытая поверх экрана.
    launcher: FocusHandle,     // Кнопка, с которой форму открыли.
}

impl Render for Root {
    /// Показывает одну обычную кнопку и форму над ней.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(Button::new("mail-launcher", "Почта").render(
                Palette::for_window(window, cx),
                Some(&self.launcher),
                |_, _| {},
            ))
            .child(self.form.clone())
    }
}

/// Различает намерения формы, сохраняя из пароля только результат сравнения.
#[derive(Debug, PartialEq)]
enum Recorded {
    Connect(String, Option<String>, String, u16, String, u16, bool), // Адрес, серверы и корректность тестового пароля.
    Password(bool), // Совпал ли тестовый пароль при переподключении.
    Disable,        // Пользователь подтвердил отключение.
    Check,          // Пользователь проверил состояние.
    Cancel,         // Пользователь закрыл форму.
}

/// Даёт тесту окно, форму и намерения, которые получил бы экран.
struct Harness<'a> {
    root: Entity<Root>,                 // Экран и место возврата фокуса.
    form: Entity<MailboxForm>,          // Открытая форма.
    events: Rc<RefCell<Vec<Recorded>>>, // Намерения, записанные без пароля.
    ui: &'a mut VisualTestContext,      // Ввод и отрисовка тестового окна.
}

/// Открывает форму и подписывается на события как обычный экран почты.
fn open(mode: MailboxFormMode, cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(TextInput::bind_keys);
    let (root, ui) = cx.add_window_view(|_, cx| {
        let launcher = cx.focus_handle().tab_stop(true);
        let form = cx.new(|cx| MailboxForm::new(mode, Language::Ru, Some(launcher.clone()), cx));
        Root { form, launcher }
    });
    let form = ui.read(|app| root.read(app).form.clone());
    let events = Rc::new(RefCell::new(Vec::new()));
    let events_out = events.clone();
    ui.update(|_, app| {
        app.subscribe(&form, move |_, event, _| {
            let event = match event {
                MailboxFormEvent::Connect(fields) => Recorded::Connect(
                    fields.email.clone(),
                    fields.username.clone(),
                    fields.imap.host.clone(),
                    fields.imap.port,
                    fields.smtp.host.clone(),
                    fields.smtp.port,
                    fields.password == " app password ",
                ),
                MailboxFormEvent::UpdatePassword(password) => {
                    Recorded::Password(password == "new pass")
                }
                MailboxFormEvent::Disable => Recorded::Disable,
                MailboxFormEvent::CheckStatus => Recorded::Check,
                MailboxFormEvent::Cancel => Recorded::Cancel,
            };
            events_out.borrow_mut().push(event);
        })
        .detach();
    });
    ui.simulate_resize(size(px(700.), px(600.)));
    ui.run_until_parked();
    Harness {
        root,
        form,
        events,
        ui,
    }
}

/// Вводит значение через отрисованное поле, используя обычный клик и системный ввод.
fn input(ui: &mut VisualTestContext, selector: &'static str, value: &str) {
    let bounds = ui.debug_bounds(selector).expect("поле формы");
    ui.simulate_click(bounds.center(), Modifiers::none());
    ui.simulate_input(value);
    ui.run_until_parked();
}

/// Первое поле принимает ввод. Ошибка и сверка сохраняют адрес и ограничивают повторную отправку.
#[gpui::test]
fn connect_form_validates_submits_once_and_checks_unknown_write(cx: &mut TestAppContext) {
    let Harness {
        form, events, ui, ..
    } = open(MailboxFormMode::Connect, cx);
    ui.update(|window, app| assert!(form.read(app).email.read(app).is_focused(window)));
    ui.simulate_keystrokes("enter");
    ui.run_until_parked();
    assert!(events.borrow().is_empty());
    assert!(ui.debug_bounds("mail-mailbox-form-problem").is_some());

    ui.simulate_input("person@example.org");
    ui.simulate_keystrokes("tab tab");
    ui.update(|window, app| assert!(form.read(app).password.read(app).is_focused(window)));
    ui.simulate_input(" app password ");
    input(ui, "mail-mailbox-imap-host", "imap.example.org");
    input(ui, "mail-mailbox-smtp-host", "smtp.example.org");
    ui.simulate_keystrokes("enter enter");
    ui.run_until_parked();
    assert_eq!(
        events.borrow().as_slice(),
        [Recorded::Connect(
            "person@example.org".into(),
            None,
            "imap.example.org".into(),
            993,
            "smtp.example.org".into(),
            587,
            true,
        )]
    );
    ui.read(|app| assert!(form.read(app).password.read(app).text().is_empty()));

    ui.update(|_, app| {
        form.update(app, |form, cx| {
            form.set_state(
                MailboxFormState::Unconfirmed("mail.mailboxForm.unknownResult"),
                cx,
            );
        })
    });
    ui.run_until_parked();
    ui.update(|window, app| assert!(form.read(app).check_focus.is_focused(window)));
    let check = ui
        .debug_bounds("mail-mailbox-form-check")
        .expect("доступна кнопка проверки");
    ui.simulate_click(check.center(), Modifiers::none());
    ui.run_until_parked();
    assert_eq!(events.borrow().last(), Some(&Recorded::Check));
    ui.read(|app| assert_eq!(form.read(app).email.read(app).text(), "person@example.org"));
}

/// Подтверждение начинается на безопасном действии, а Escape возвращает фокус на исходную кнопку.
#[gpui::test]
fn disable_confirmation_cancels_and_restores_focus(cx: &mut TestAppContext) {
    let Harness {
        root,
        form,
        events,
        ui,
    } = open(
        MailboxFormMode::Disable {
            address: "person@example.org".into(),
        },
        cx,
    );
    ui.update(|window, app| assert!(form.read(app).cancel_focus.is_focused(window)));
    assert!(ui.debug_bounds("mail-mailbox-password").is_none());
    ui.simulate_keystrokes("shift-tab");
    ui.update(|window, app| assert!(form.read(app).submit_focus.is_focused(window)));
    ui.simulate_keystrokes("tab");
    ui.update(|window, app| assert!(form.read(app).cancel_focus.is_focused(window)));
    ui.simulate_keystrokes("escape");
    assert_eq!(events.borrow().as_slice(), [Recorded::Cancel]);
    ui.update(|window, app| assert!(root.read(app).launcher.is_focused(window)));
}

/// Переподключение открывает только пароль и передаёт его экрану один раз.
#[gpui::test]
fn reconnect_form_submits_password(cx: &mut TestAppContext) {
    let Harness {
        form, events, ui, ..
    } = open(
        MailboxFormMode::Password {
            address: "person@example.org".into(),
            reconnect: true,
        },
        cx,
    );
    assert!(ui.debug_bounds("mail-mailbox-email").is_none());
    ui.simulate_input("new pass");
    ui.simulate_keystrokes("enter enter");
    assert_eq!(events.borrow().as_slice(), [Recorded::Password(true)]);
    ui.read(|app| assert!(form.read(app).password.read(app).text().is_empty()));
}
