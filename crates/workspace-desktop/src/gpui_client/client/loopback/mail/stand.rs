//! Проверяет подключение двух ящиков и SMTP из рабочего окна на выделенном стенде.
//! Пароли подаются через окружение теста и вводятся сразу в маскированное поле.

use std::{env, num::NonZeroU32};

use workspace_core::mail::{
    DeliveryStatus, Folder, FolderKind, MailError, Mailbox, MailboxEndpoint, MailboxTls,
    MessageQuery, MessageScope, MessageSummary,
};
use zeroize::Zeroizing;

use super::*;

const STEP_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(75);
const BODY: &str = "Проверка отправки после подключения почты";

/// Почтовые данные одного тестового ящика у провайдера.
struct TestMailbox {
    email: String,               // Адрес входит в локальный набор тестовых ящиков.
    password: Zeroizing<String>, // Секрет держится в памяти только во время заполнения формы.
}

impl TestMailbox {
    /// Читает данные для MAILBOX_FIRST или MAILBOX_SECOND из окружения теста.
    fn from_env(prefix: &str) -> Self {
        Self {
            email: test_value(&format!("{prefix}_EMAIL")),
            password: Zeroizing::new(test_value(&format!("{prefix}_PASSWORD"))),
        }
    }
}

/// Читает обязательную настройку без печати её значения при ошибке.
fn test_value(name: &str) -> String {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| panic!("Для проверки почты подготовьте {name}"))
}

/// Читает параметры IMAP или SMTP, принятые формой подключения.
fn endpoint(prefix: &str) -> MailboxEndpoint {
    MailboxEndpoint {
        host: test_value(&format!("{prefix}_HOST")),
        port: test_value(&format!("{prefix}_PORT"))
            .parse()
            .ok()
            .filter(|port| *port > 0)
            .unwrap_or_else(|| panic!("Некорректный тестовый порт {prefix}")),
        tls: match test_value(&format!("{prefix}_TLS")).as_str() {
            "implicit" => MailboxTls::Implicit,
            "starttls" => MailboxTls::StartTls,
            _ => panic!("Некорректный тестовый режим TLS {prefix}"),
        },
    }
}

/// Ждёт наблюдаемого результата, пока GPUI принимает события реального времени.
fn until_stand<T>(
    ui: &mut VisualTestContext,
    step: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> Option<T>,
) -> T {
    let deadline = Instant::now() + STEP_TIMEOUT;
    loop {
        // Таймеры GPUI работают по тестовым часам, события стенда приходят в реальном времени.
        ui.background_executor.advance_clock(POLL_INTERVAL);
        ui.run_until_parked();
        if let Some(result) = ready(ui) {
            return result;
        }
        assert!(Instant::now() < deadline, "Нет результата шага: {step}");
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Нажимает видимый элемент по диагностическому селектору.
fn press(ui: &mut VisualTestContext, selector: &'static str) {
    let position = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Не виден элемент {selector}"))
        .center();
    ui.simulate_click(position, Modifiers::none());
    ui.run_until_parked();
}

/// Вводит текст обычным вводом GPUI, в том числе в маскированное поле.
fn enter(ui: &mut VisualTestContext, selector: &'static str, value: &str, replace: bool) {
    press(ui, selector);
    if replace {
        ui.simulate_keystrokes("secondary-a");
    }
    ui.simulate_input(value);
    ui.run_until_parked();
}

/// Заполняет реальную форму подключения и передаёт серверу подтверждённый ввод.
fn submit_connection(
    ui: &mut VisualTestContext,
    mailbox: TestMailbox,
    imap: &MailboxEndpoint,
    smtp: &MailboxEndpoint,
) {
    until_stand(
        ui,
        "открыта форма подключения",
        |ui| ui.debug_bounds("mail-mailbox-form").map(|_| ()),
    );
    enter(ui, "mail-mailbox-email", &mailbox.email, false);
    enter(ui, "mail-mailbox-password", &mailbox.password, false);
    enter(ui, "mail-mailbox-imap-host", &imap.host, false);
    enter(ui, "mail-mailbox-imap-port", &imap.port.to_string(), true);
    press(
        ui,
        match imap.tls {
            MailboxTls::Implicit => "mail-mailbox-imap-tls",
            MailboxTls::StartTls => "mail-mailbox-imap-starttls",
        },
    );
    enter(ui, "mail-mailbox-smtp-host", &smtp.host, false);
    enter(ui, "mail-mailbox-smtp-port", &smtp.port.to_string(), true);
    press(
        ui,
        match smtp.tls {
            MailboxTls::Implicit => "mail-mailbox-smtp-tls",
            MailboxTls::StartTls => "mail-mailbox-smtp-starttls",
        },
    );
    press(ui, "mail-mailbox-form-submit");
}

/// Читает подтверждённые сервером ящики и папки того же входа через штатный Core.
fn read_directory(
    runtime: &RuntimeClient,
    session: &AccountSession,
) -> (Vec<Mailbox>, Vec<Folder>) {
    let AccountSession { owner, generation } = session.clone();
    futures::executor::block_on(runtime.request(move |services| async move {
        let mailboxes = services.mail.list_mailboxes(&owner, generation).await?;
        let folders = services.mail.list_folders(&owner, generation).await?;
        Ok::<_, MailError>((mailboxes, folders))
    }))
    .expect("Рабочий поток при сверке ящиков")
    .expect("Workspace вернул ящики и папки")
}

/// Возвращает первые письма указанной служебной папки.
fn read_folder(
    runtime: &RuntimeClient,
    session: &AccountSession,
    folder_id: Uuid,
) -> Vec<MessageSummary> {
    let AccountSession { owner, generation } = session.clone();
    futures::executor::block_on(runtime.request(move |services| async move {
        services
            .mail
            .list_messages(
                &owner,
                generation,
                MessageQuery {
                    scope: MessageScope::Folder(folder_id),
                    read: None,
                    starred: None,
                },
                NonZeroU32::new(30).unwrap(),
                None,
            )
            .await
    }))
    .expect("Рабочий поток при просмотре папки")
    .expect("Workspace вернул письма из папки")
    .messages
}

/// Возвращает состояние настоящего редактора, поскольку селектор может пережить его закрытие.
fn editor_state(
    ui: &VisualTestContext,
    client: &Entity<Client>,
) -> Option<(bool, bool, Option<&'static str>)> {
    ui.read(|app| {
        client
            .read(app)
            .mail
            .as_ref()?
            .read(app)
            .compose_state_for_test(app)
    })
}

/// Проходит от пустой почты до первой доставки и проверяет добавление ящика внутри чтения.
#[gpui::test]
#[ignore = "нужен пустой локальный Workspace и переменные WORKSPACE_TEST_*, MAILBOX_* и MAILBOX_STAND_SUBJECT"]
fn mailbox_connects_two_and_sends_on_local_stand(cx: &mut TestAppContext) {
    assert!(
        test_value("WORKSPACE_TEST_URL")
            .strip_prefix("https://127.0.0.1:")
            .is_some_and(|port| port.parse::<u16>().is_ok()),
        "Команды подключения рассчитаны на явно указанный локальный тестовый стенд"
    );
    let imap = endpoint("MAILBOX_IMAP");
    let smtp = endpoint("MAILBOX_SMTP");
    let recipient = test_value("MAILBOX_RECIPIENT_EMAIL");
    let subject = test_value("MAILBOX_STAND_SUBJECT");
    let first = TestMailbox::from_env("MAILBOX_FIRST");
    let first_address = first.email.clone();
    let second = TestMailbox::from_env("MAILBOX_SECOND");
    let second_address = second.email.clone();

    cx.update(bind_keys);
    let profile = tempfile::tempdir().expect("временный профиль приёмки");
    let (runtime, events) = super::super::stand_scenario::start_stand_account(profile.path(), 'A');
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(1050.)));
    let session = until_stand(ui, "вход в локальный Workspace", |ui| {
        ui.read(|app| client.read(app).shell.selected().cloned())
    });
    let (mailboxes, folders) = read_directory(&runtime, &session);
    assert!(mailboxes.is_empty(), "для сценария нужен вход без ящиков");
    assert!(folders.is_empty(), "для сценария нужен вход без папок");

    open_mail(ui);
    until_stand(
        ui,
        "пустой экран предлагает подключить первый ящик",
        |ui| ui.debug_bounds("mail-connect-mailbox-empty").map(|_| ()),
    );
    assert!(ui.debug_bounds("mail-connect-mailbox-add").is_none());
    press(ui, "mail-compose");
    submit_connection(ui, first, &imap, &smtp);
    until_stand(
        ui,
        "открыт редактор после подключения первого ящика",
        |ui| (editor_state(ui, &client) == Some((false, true, None))).then_some(()),
    );
    let (mailboxes, folders) = read_directory(&runtime, &session);
    assert_eq!(mailboxes.len(), 1);
    let first_mailbox = &mailboxes[0];
    assert_eq!(
        first_mailbox.address.as_deref(),
        Some(first_address.as_str())
    );
    assert!(first_mailbox.can_send());
    let first_id = first_mailbox.id;
    assert!(folders.iter().any(|folder| {
        folder.mailbox_id == Some(first_id) && folder.kind == FolderKind::Drafts
    }));
    let inbox = folders
        .iter()
        .find(|folder| folder.mailbox_id == Some(first_id) && folder.kind == FolderKind::Inbox)
        .expect("Импортирована папка входящих первого ящика");
    let inbound = read_folder(&runtime, &session, inbox.id)
        .into_iter()
        .find(|message| message.delivery_status == DeliveryStatus::Received)
        .expect("В тестовый ящик заранее доставлено входящее письмо");

    press(ui, "mail-compose-close");
    let initial_row: &'static str = format!("mail-row-{}", inbound.id).leak();
    until_stand(
        ui,
        "в списке появилось импортированное письмо",
        |ui| {
            (editor_state(ui, &client).is_none() && ui.debug_bounds(initial_row).is_some())
                .then_some(())
        },
    );
    press(ui, initial_row);
    let expected_open = Some((inbound.id, true));
    until_stand(
        ui,
        "открыто входящее письмо первого ящика",
        |ui| (with_page(ui, &client, LiveMail::tested_reading) == expected_open).then_some(()),
    );
    press(ui, "mail-connect-mailbox-add");
    submit_connection(ui, second, &imap, &smtp);
    until_stand(
        ui,
        "вторая учётная запись и её входящие появились в сайдбаре",
        |ui| {
            let (mailboxes, folders) = read_directory(&runtime, &session);
            let second = mailboxes.iter().find(|mailbox| {
                mailbox.can_send() && mailbox.address.as_deref() == Some(second_address.as_str())
            })?;
            let inbox = folders.iter().find(|folder| {
                folder.mailbox_id == Some(second.id) && folder.kind == FolderKind::Inbox
            })?;
            with_page(ui, &client, |page| page.tested_folder_unread(inbox.id)).map(|_| ())
        },
    );
    assert_eq!(
        with_page(ui, &client, LiveMail::tested_reading),
        expected_open,
        "подключение второго ящика сохранило открытую карточку первого"
    );

    press(ui, "mail-compose");
    until_stand(
        ui,
        "на текущем ящике снова открыт редактор",
        |ui| (editor_state(ui, &client) == Some((false, true, None))).then_some(()),
    );
    enter(ui, "mail-compose-recipient-box-0", &recipient, false);
    press_enter(ui);
    enter(ui, "mail-compose-subject", &subject, false);
    enter(ui, "workspace-composer-editor", BODY, false);
    press(ui, "mail-compose-send-part");
    let (sent_folder, sent) = until_stand(
        ui,
        "SMTP подтвердил письмо в Отправленных",
        |_ui| {
            let (_, folders) = read_directory(&runtime, &session);
            let sent = folders.into_iter().find(|folder| {
                folder.mailbox_id == Some(first_id) && folder.kind == FolderKind::Sent
            })?;
            let messages = read_folder(&runtime, &session, sent.id);
            let mut matching = messages
                .into_iter()
                .filter(|message| message.subject == subject);
            let delivered = matching.next()?;
            assert!(
                matching.next().is_none(),
                "письмо поставлено в очередь дважды"
            );
            assert_ne!(
                delivered.delivery_status,
                DeliveryStatus::Failed,
                "SMTP отклонил письмо"
            );
            (delivered.delivery_status == DeliveryStatus::Sent).then_some((sent.id, delivered))
        },
    );
    assert_eq!(sent.from_address, first_address);
    assert_eq!(sent.to_addresses, vec![recipient]);

    if editor_state(ui, &client).is_some() {
        press(ui, "mail-compose-close");
    }
    let folder_selector: &'static str = format!("mail-folder-{sent_folder}").leak();
    until_stand(
        ui,
        "видна служебная папка Отправленные",
        |ui| {
            (editor_state(ui, &client).is_none() && ui.debug_bounds(folder_selector).is_some())
                .then_some(())
        },
    );
    press(ui, folder_selector);
    until_stand(
        ui,
        "отправленное письмо видно в списке",
        |ui| with_page(ui, &client, |page| page.tested_row_ids().contains(&sent.id)).then_some(()),
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
