//! Проверяет переход из карточки участника в личку через обычные HTTPS и GPUI.
//! Сервер управляет ответами поиска и создания, чтобы проверить повтор и уход с карточки.

use super::*;
use crate::gpui_client::conversation::ContactPanel;
use gpui::{ScrollDelta, ScrollWheelEvent, point};

const MEMBER: &str = "details-member-10000000-0000-4000-8000-000000000002";
const WRITE: &str = "details-peer-message";
const WRITE_ERROR: &str = "channel-member-contact-direct-failed";

/// Хранит состояние лички и позволяет удержать только нужный ответ.
#[derive(Default)]
pub(super) struct Fixture {
    exists: AtomicBool,        // У аккаунта уже есть личный стрим.
    reject_lookup: AtomicBool, // Следующий поиск ответит ошибкой.
    lookups: AtomicUsize,      // Поиски строго по паре участников.
    posts: AtomicUsize,        // Команды создания лички.
    hold_lookup: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает один ответ поиска.
    hold_create: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает один ответ создания.
}

impl Fixture {
    /// Перехватывает список стримов, создание и чтение лички.
    pub(super) fn handles(&self, request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        path == STREAMS || path.strip_prefix(STREAMS) == Some(STREAM)
    }

    /// Отвечает на каталог, поиск по паре и создание личного стрима.
    pub(super) async fn response(
        &self,
        request: Request<Incoming>,
        user: &str,
        peer: &str,
    ) -> Response<Full<Bytes>> {
        if request.uri().path() != STREAMS {
            assert_eq!(request.method(), Method::GET);
            return if self.exists.load(Ordering::SeqCst) {
                json_response(StatusCode::OK, new_chats::direct_row(user, peer))
            } else {
                json_response(StatusCode::NOT_FOUND, Value::Null)
            };
        }
        if request.method() == Method::POST {
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(user, USER);
            assert_eq!(body["direct_user_uuid"], PEER);
            assert_eq!(body["source_name"], "native");
            assert!(body.get("uuid").is_none());
            self.posts.fetch_add(1, Ordering::SeqCst);
            let gate = self.hold_create.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            self.exists.store(true, Ordering::SeqCst);
            return json_response(StatusCode::CREATED, new_chats::direct_row(user, peer));
        }

        assert_eq!(request.method(), Method::GET);
        let mut rows = Vec::new();
        if let Some(target) = query_value(&request, "direct_user_uuid") {
            assert_eq!((user, target), (USER, PEER));
            assert_eq!(query_value(&request, "source_name"), Some("native"));
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let gate = self.hold_lookup.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            if self.reject_lookup.swap(false, Ordering::SeqCst) {
                return json_response(StatusCode::BAD_REQUEST, json!({}));
            }
        } else {
            rows.push(topic_channel(user, false));
        }
        if self.exists.load(Ordering::SeqCst) {
            rows.push(new_chats::direct_row(user, peer));
        }
        json_response(StatusCode::OK, json!(rows))
    }
}

/// Открывает клиент с сохранённым входом и видимой строкой канала.
fn start<'a>(
    cx: &'a mut TestAppContext,
    profile: &tempfile::TempDir,
    server: &Server,
    second_account: bool,
) -> (
    Entity<Client>,
    &'a mut VisualTestContext,
    RuntimeClient,
    AccountId,
) {
    cx.update(bind_keys);
    let a = saved_account(server, USER, Uuid::nil());
    let b = saved_account(server, PEER, PEER.parse().unwrap());
    if second_account {
        JsonAccountStore::open(profile.path())
            .unwrap()
            .save(&b)
            .unwrap();
    }
    let options = Options {
        active: Some(a.context.account_id.clone()),
        ..Options::default()
    };
    let (runtime, events) = start_runtime(profile.path(), a);
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(options, runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    let accounts = if second_account { 2 } else { 1 };
    until(
        ui,
        "действующий вход и строка канала",
        |ui| {
            server.state.ready.load(Ordering::SeqCst) >= accounts
                && ui.debug_bounds(CHANNEL_ROW).is_some()
        },
    );
    (client, ui, runtime, b.context.account_id)
}

/// Запускает локальный сервер с каналом и двумя участниками.
fn server(fixture: Fixture) -> Server {
    Server::serve(Received {
        topic: Some(TopicAcceptance::default()),
        details: Some(DetailsFixture {
            membership: Some(ChannelMembership::default()),
            ..DetailsFixture::default()
        }),
        member_direct: Some(fixture),
        ..Received::default()
    })
}

/// Открывает тему и сведения канала, откуда доступна карточка участника.
fn open_channel(client: &Entity<Client>, ui: &mut VisualTestContext) -> ConversationAddress {
    click(ui, CHANNEL_CHEVRON);
    until(ui, "видна тема канала", |ui| {
        ui.debug_bounds(CHANNEL_TOPIC_ROW).is_some()
    });
    click(ui, CHANNEL_TOPIC_ROW);
    let address = topic_ready(client, ui, "открыта тема канала");
    click(ui, DETAILS_TRIGGER);
    address
}

/// Прокручивает сведения к участнику и открывает его карточку.
fn open_member(client: &Entity<Client>, ui: &mut VisualTestContext) -> Entity<ContactPanel> {
    until(
        ui,
        "строка другого участника загружена",
        |ui| ui.debug_bounds(MEMBER).is_some(),
    );
    let panel = ui.debug_bounds(DETAILS_PANEL).unwrap();
    let member = ui.debug_bounds(MEMBER).unwrap();
    let position = panel.center();
    if !panel.contains(&member.center()) {
        ui.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), position.y - member.center().y)),
            ..Default::default()
        });
        ui.run_until_parked();
    }
    click(ui, MEMBER);
    until(
        ui,
        "карточка предлагает написать участнику",
        |ui| {
            ui.read(|app| {
                active_contact(client, app)
                    .is_some_and(|view| view.read(app).tested_profile(app).is_some())
            }) && ui.debug_bounds(WRITE).is_some()
        },
    );
    ui.read(|app| active_contact(client, app).unwrap())
}

/// Получает живую карточку с вершины панели.
fn active_contact(client: &Entity<Client>, app: &gpui::App) -> Option<Entity<ContactPanel>> {
    client.read(app).right_panel.read(app).tested_active_view()
}

/// Проверяет, что открыт обычный чат с редактором темы по умолчанию и чистым стеком.
fn direct_ready(client: &Entity<Client>, ui: &mut VisualTestContext) {
    let stream = Uuid::parse_str(STREAM).unwrap();
    let topic = Uuid::parse_str(TOPIC).unwrap();
    until(
        ui,
        "открылась личка и редактор начальной темы",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                client.shell.conversation().is_some_and(|address| {
                    address.route.scope.stream_id == stream
                        && address.route.scope.topic_id.is_none()
                }) && client.right_panel.read(app).is_empty()
                    && client.conversation.as_ref().is_some_and(|view| {
                        view.read(app).tested_composer().is_some_and(|composer| {
                            composer.read(app).tested_send_state(app) == (Some(topic), false)
                        })
                    })
            }) && ui.debug_bounds("workspace-composer-editor").is_some()
        },
    );
}

/// Существующая личка открывается без создания нового стрима.
#[gpui::test]
fn member_direct_opens_existing_without_post(cx: &mut TestAppContext) {
    let server = server(Fixture {
        exists: AtomicBool::new(true),
        ..Fixture::default()
    });
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _) = start(cx, &profile, &server, false);
    open_channel(&client, ui);
    open_member(&client, ui);
    click(ui, WRITE);
    direct_ready(&client, ui);
    assert_eq!(fixture.lookups.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Ошибка оставляет ту же карточку, затем повтор создаёт личку один раз.
#[gpui::test]
fn member_direct_retries_and_ignores_duplicate_click(cx: &mut TestAppContext) {
    let (release, gate) = oneshot::channel();
    let server = server(Fixture {
        reject_lookup: AtomicBool::new(true),
        hold_create: Mutex::new(Some(gate)),
        ..Fixture::default()
    });
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _) = start(cx, &profile, &server, false);
    let source = open_channel(&client, ui);
    let contact = open_member(&client, ui);
    click(ui, WRITE);
    until(
        ui,
        "ошибка поиска показана в карточке",
        |ui| ui.debug_bounds(WRITE_ERROR).is_some(),
    );
    assert_eq!(
        ui.read(|app| active_contact(&client, app)),
        Some(contact.clone())
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);

    click(ui, WRITE);
    until(
        ui,
        "сервер удерживает подтверждение создания",
        |_| fixture.posts.load(Ordering::SeqCst) == 1,
    );
    click(ui, WRITE);
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(client.read(app).shell.conversation(), Some(&source));
        assert_eq!(active_contact(&client, app), Some(contact.clone()));
        assert!(contact.read(app).tested_direct_pending());
    });
    release.send(()).unwrap();
    direct_ready(&client, ui);
    assert_eq!(fixture.lookups.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Действие пользователя, после которого прежняя карточка больше не владеет переходом.
enum Leave {
    Cover,   // Профиль аккаунта закрывает всё ещё живую карточку участника.
    Uncover, // Пользователь возвращается к той же карточке до ответа.
    Replace, // Пользователь возвращается к составу и снова открывает того же человека.
    Chat,    // Пользователь выходит из канала через строку другого разговора.
    Section, // Пользователь переходит из чатов в календарь.
    Account, // Пользователь выбирает другой аккаунт.
}

/// Выпускает удержанный ответ после ухода и ждёт его обработки самой карточкой.
fn ignores_late_result(cx: &mut TestAppContext, leave: Leave) {
    let (release, gate) = oneshot::channel();
    let switches_account = matches!(leave, Leave::Account);
    // При смене аккаунта сервер уже получил POST и всё равно может создать стрим.
    let (hold_lookup, hold_create) = if switches_account {
        (None, Some(gate))
    } else {
        (Some(gate), None)
    };
    let server = server(Fixture {
        exists: AtomicBool::new(!switches_account),
        hold_lookup: Mutex::new(hold_lookup),
        hold_create: Mutex::new(hold_create),
        ..Fixture::default()
    });
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, next_account) = start(cx, &profile, &server, switches_account);
    let source = open_channel(&client, ui);
    let contact = open_member(&client, ui);
    click(ui, WRITE);
    until(
        ui,
        "сервер удерживает ответ карточки участника",
        |_| {
            if switches_account {
                fixture.posts.load(Ordering::SeqCst) == 1
            } else {
                fixture.lookups.load(Ordering::SeqCst) == 1
            }
        },
    );

    let mut visible_contact = None;
    match leave {
        Leave::Cover | Leave::Uncover => {
            click(ui, "workspace-profile-trigger");
            until(
                ui,
                "профиль аккаунта перекрыл карточку участника",
                |ui| {
                    ui.read(|app| active_contact(&client, app).is_none())
                        && ui.debug_bounds("profile-root-page").is_some()
                },
            );
            if matches!(leave, Leave::Uncover) {
                click(ui, "profile-close");
                assert_eq!(
                    ui.read(|app| active_contact(&client, app)),
                    Some(contact.clone())
                );
                visible_contact = Some(contact.clone());
            }
        }
        Leave::Replace => {
            click(ui, "profile-back");
            until(ui, "возврат к составу канала", |ui| {
                ui.read(|app| active_contact(&client, app).is_none())
            });
            let new_contact = open_member(&client, ui);
            assert_ne!(contact, new_contact);
            visible_contact = Some(new_contact);
        }
        Leave::Chat => {
            let stream = Uuid::parse_str(STREAM).unwrap();
            click(ui, CHAT_ROW);
            until(ui, "выбран другой разговор", |ui| {
                ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .conversation()
                        .is_some_and(|address| address.route.scope.stream_id == stream)
                })
            });
        }
        Leave::Section => {
            click(ui, "workspace-top-bar-calendar");
            until(ui, "открыт календарь", |ui| {
                ui.read(|app| client.read(app).section == TopBarSection::Calendar)
            });
        }
        Leave::Account => {
            click_account_button(&client, ui, &next_account);
            until(ui, "выбран другой аккаунт", |ui| {
                ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .selected()
                        .is_some_and(|session| session.owner.account_id == next_account)
                })
            });
        }
    }
    let destination = ui.read(|app| client.read(app).shell.conversation().cloned());
    assert_eq!(
        destination.as_ref() == Some(&source),
        matches!(
            leave,
            Leave::Cover | Leave::Uncover | Leave::Replace | Leave::Section
        )
    );
    release.send(()).unwrap();
    until(
        ui,
        "прежняя карточка получила поздний ответ",
        |ui| ui.read(|app| !contact.read(app).tested_direct_pending()),
    );
    ui.read(|app| {
        let shell = &client.read(app).shell;
        assert_eq!(shell.conversation(), destination.as_ref());
        assert_eq!(active_contact(&client, app), visible_contact);
        if switches_account {
            assert_eq!(shell.selected().unwrap().owner.account_id, next_account);
        }
        if matches!(leave, Leave::Section) {
            assert_eq!(client.read(app).section, TopBarSection::Calendar);
        }
    });
    if matches!(leave, Leave::Cover) {
        click(ui, "profile-close");
        assert_eq!(ui.read(|app| active_contact(&client, app)), Some(contact));
        click(ui, WRITE);
        direct_ready(&client, ui);
        assert_eq!(fixture.lookups.load(Ordering::SeqCst), 2);
    }
    assert!(fixture.exists.load(Ordering::SeqCst));
    assert_eq!(
        fixture.posts.load(Ordering::SeqCst),
        usize::from(switches_account)
    );
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Скрытая карточка освобождает кнопку и после возврата принимает новый клик.
#[gpui::test]
fn member_direct_hidden_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Cover);
}

/// Возвращённая карточка ждёт новое действие, даже если прошлый запрос ещё шёл при возврате.
#[gpui::test]
fn member_direct_uncovered_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Uncover);
}

/// Повторно открытая карточка того же участника не наследует прежний ответ.
#[gpui::test]
fn member_direct_replaced_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Replace);
}

/// Поздний ответ не сбрасывает разговор, который выбрали после ухода из канала.
#[gpui::test]
fn member_direct_leaving_channel_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Chat);
}

/// Ответ не меняет разговор и раздел, если пользователь уже смотрит календарь.
#[gpui::test]
fn member_direct_switching_section_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Section);
}

/// Поздний ответ не открывает личку в другом аккаунте.
#[gpui::test]
fn member_direct_switching_account_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Leave::Account);
}
