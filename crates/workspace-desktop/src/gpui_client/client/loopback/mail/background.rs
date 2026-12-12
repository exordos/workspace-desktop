//! Проверяет фоновую сводку двух входов GPUI и сверку при сбое сети или журнала.

use workspace_core::{
    mail::{MailChange, MailChangeKind, MailResource},
    sync::{SyncChange, SyncUpdate},
};

use super::*;

/// Отдаёт независимые количества для аккаунтов и один временный отказ.
#[derive(Default)]
pub(super) struct Fixture {
    a_count: AtomicUsize,       // Текущее число входящих первого аккаунта.
    b_count: AtomicUsize,       // Текущее число входящих второго аккаунта.
    b_reads: AtomicUsize,       // Сколько раз окно запросило сводку второго аккаунта.
    fail_b: AtomicBool,         // Следующий запрос второго аккаунта получит 503.
    fail_directory: AtomicBool, // Следующая полная сверка папок A получит 503.
}

impl Fixture {
    /// Отдаёт папки открытой страницы A с обновлённым серверным счётчиком.
    pub(super) fn directory(&self) -> Response<Full<Bytes>> {
        if self.fail_directory.swap(false, Ordering::SeqCst) {
            return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
        }
        json_response(
            StatusCode::OK,
            json!([{
                "uuid": INBOX, "project_id": PROJECT, "external_account_uuid": MAILBOX,
                "name": "Inbox", "kind": "inbox", "unread_count": self.a_count.load(Ordering::SeqCst)
            }]),
        )
    }

    /// Возвращает счётчик только физической папки «Входящие» запрошенного аккаунта.
    pub(super) fn summary(&self, owner: &str) -> Response<Full<Bytes>> {
        let count = if owner == USER {
            self.a_count.load(Ordering::SeqCst)
        } else {
            assert_eq!(owner, PEER);
            self.b_reads.fetch_add(1, Ordering::SeqCst);
            if self.fail_b.swap(false, Ordering::SeqCst) {
                return json_response(StatusCode::SERVICE_UNAVAILABLE, Value::Null);
            }
            self.b_count.load(Ordering::SeqCst)
        };
        json_response(
            StatusCode::OK,
            json!([{
                "uuid": INBOX, "project_id": PROJECT, "name": "Inbox", "kind": "inbox", "unread_count": count
            }]),
        )
    }
}

/// Проверяет, что события B объединяются, счётчик восстанавливается, а выбор A сохраняется.
#[gpui::test]
fn background_mail_rechecks_other_accounts_and_recovers_after_lag(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let clock = cx.background_executor.clone();
    let server = Server::serve(Received {
        mail: Some(super::Fixture {
            background: Some(Fixture {
                a_count: AtomicUsize::new(2),
                b_count: AtomicUsize::new(7),
                ..Fixture::default()
            }),
            ..super::Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server
        .state
        .mail
        .as_ref()
        .unwrap()
        .background
        .as_ref()
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let a = saved_account(&server, USER, Uuid::nil());
    let b = saved_account(&server, PEER, PEER.parse().unwrap());
    let a_id = a.context.account_id.clone();
    let b_id = b.context.account_id.clone();
    JsonAccountStore::open(profile.path())
        .unwrap()
        .save(&b)
        .unwrap();
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| {
        Client::new(
            Options {
                active: Some(a_id.clone()),
                ..Options::default()
            },
            runtime.clone(),
            cx,
        )
    });
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "два аккаунта работают в общем окне",
        |ui| server.state.ready.load(Ordering::SeqCst) >= 2 && ui.debug_bounds(CHAT_ROW).is_some(),
    );
    let session = |account: &AccountId| {
        ui.read(|app| {
            client
                .read(app)
                .shell
                .accounts()
                .iter()
                .find(|row| row.session.owner.account_id == *account)
                .unwrap()
                .session
                .clone()
        })
    };
    let a = session(&a_id);
    let b = session(&b_id);
    until(
        ui,
        "начальные сводки получены в обоих входах",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            ui.read(|app| {
                let view = client.read(app);
                view.tested_mail_summary(&a) == Some((2, true))
                    && view.tested_mail_summary(&b) == Some((7, true))
            })
        },
    );
    assert!(ui.debug_bounds("workspace-mail-unread").is_some());
    // Почта ещё закрыта, но её фоновая сводка уже определяет системный индикатор.
    ui.read(|app| {
        use crate::platform::dock_badge::BadgeState;

        let view = client.read(app);
        assert_eq!(view.section, TopBarSection::Chats);
        assert_eq!(
            view.dock_badge.as_ref().unwrap().state(),
            BadgeState::Count(2)
        );
    });
    open_mail(ui);
    until(ui, "у A открыта папка", |ui| {
        ui.debug_bounds(FIRST_ROW).is_some()
    });

    let initial_b = fixture.b_reads.load(Ordering::SeqCst);
    fixture.b_count.store(9, Ordering::SeqCst);
    fixture.fail_b.store(true, Ordering::SeqCst);
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            for _ in 0..3 {
                client.handle_runtime(
                    RuntimeEvent::Sync(SyncUpdate {
                        context: b.owner.clone(),
                        generation: b.generation,
                        change: SyncChange::MailChanged(MailChange {
                            resource: MailResource::Message,
                            id: Uuid::from_u128(NEXT),
                            kind: MailChangeKind::Created,
                            folder_id: INBOX.parse().ok(),
                            mailbox_id: None,
                        }),
                    }),
                    cx,
                );
            }
        })
    });
    until(
        ui,
        "B обновился после одного временного сбоя",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            ui.read(|app| client.read(app).tested_mail_summary(&b) == Some((9, true)))
        },
    );
    assert_eq!(fixture.b_reads.load(Ordering::SeqCst), initial_b + 2);
    assert!(ui.read(|app| client.read(app).shell.selected() == Some(&a)));
    assert!(with_page(ui, &client, |page| page.session() == &a));

    fixture.a_count.store(4, Ordering::SeqCst);
    fixture.b_count.store(10, Ordering::SeqCst);
    fixture.fail_directory.store(true, Ordering::SeqCst);
    ui.update(|_, app| {
        client.update(app, |client, cx| {
            client.handle_runtime(RuntimeEvent::SyncLagged, cx)
        })
    });
    until(
        ui,
        "после разрыва оба счётчика перечитаны",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            ui.read(|app| {
                let view = client.read(app);
                view.tested_mail_summary(&a) == Some((4, true))
                    && view.tested_mail_summary(&b) == Some((10, true))
            })
        },
    );
    until(
        ui,
        "открытая папка A обновилась после 503 на полном снимке",
        |ui| {
            clock.advance_clock(Duration::from_millis(120));
            with_page(ui, &client, |page| {
                page.tested_folder_unread(INBOX.parse().unwrap()) == Some(4)
            })
        },
    );
    assert!(with_page(ui, &client, |page| page.session() == &a));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
