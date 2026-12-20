//! Проверяет переход в личку из состава канала и из сообщения с @упоминанием.
//! Сервер управляет каталогом, поиском и созданием, чтобы проверить выбор лички, повтор и уход.

use super::*;
use crate::gpui_client::conversation::ContactPanel;
use gpui::{ScrollDelta, ScrollWheelEvent, point};

const MEMBER: &str = "details-member-10000000-0000-4000-8000-000000000002";
pub(super) const WRITE: &str = "details-peer-message";
const INLINE_MENTION: &str = "history-inline-00000000-0000-0000-0000-000000000054-0";
const WRITE_ERROR: &str = "channel-member-contact-direct-failed";
const CREATED_NATIVE_STREAM: &str = "10000000-0000-4000-8000-000000000057";

/// Хранит состояние лички и позволяет удержать только нужный ответ.
#[derive(Default)]
pub(super) struct Fixture {
    pub(super) exists: AtomicBool,   // У аккаунта уже есть личный стрим.
    imported: bool,                  // Существующая личка пришла из Zulip.
    lookup_only: bool,               // Личка ещё не появилась в каталоге, но доступна через поиск.
    reject_lookup: AtomicBool,       // Следующий поиск ответит ошибкой.
    pub(super) lookups: AtomicUsize, // Поиски строго по паре участников.
    pub(super) posts: AtomicUsize,   // Команды создания лички.
    hold_lookup: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает один ответ поиска.
    hold_create: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает один ответ создания.
    pub(super) protected_mention: bool, // Канал требует защищённые сообщения.
    mention_user: Option<&'static str>, // UUID в упоминании, если оно есть в сообщении.
    wrong_mention_profile: bool,     // Возвращает чужой UUID в профиле упомянутого.
}

impl Fixture {
    /// Настраивает защищённую тему и удерживает ответ сервера на создание лички.
    pub(super) fn with_protected_mention(gate: oneshot::Receiver<()>) -> Self {
        Self {
            protected_mention: true,
            hold_create: Mutex::new(Some(gate)),
            ..Self::default()
        }
    }

    /// Возвращает канал, используя точное поколение ключа для защищённого упоминания.
    pub(super) fn channel_row(&self, user: &str) -> Value {
        let mut row = topic_channel(user, self.protected_mention);
        if self.protected_mention {
            row["current_encryption_key_uuid"] = json!(encryption::KEY);
        }
        row
    }

    /// Подставляет упоминание как весь текст сообщения, чтобы нажать на его начало.
    pub(super) fn mention_text(&self) -> Option<String> {
        self.mention_user
            .map(|id| format!("[Коллега](urn:user:{id})"))
    }

    /// Возвращает темы канала и начальную тему лички, если она есть в каталоге.
    pub(super) fn catalog_topics(&self, user: &str) -> Option<Value> {
        self.mention_user.map(|_| {
            let topic = channel_topic(user, TopicGate::Open);
            let mut general = topic.clone();
            general["uuid"] = json!(CHANNEL_DEFAULT);
            general["name"] = json!("Общая");
            general["is_default"] = json!(true);
            let mut rows = vec![topic, general];
            if self.exists.load(Ordering::SeqCst) && !self.lookup_only {
                rows.push(json!({
                    "uuid": TOPIC, "stream_uuid": STREAM, "project_id": PROJECT,
                    "user_uuid": user, "name": "Общая", "is_default": true,
                }));
            }
            json!(rows)
        })
    }

    /// Имитирует неверный UUID в отдельном ответе каталога на запрос карточки.
    pub(super) fn profile_override(&self, path: &str) -> Option<Value> {
        (self.wrong_mention_profile && path.strip_prefix("/api/workspace/v1/users/") == Some(PEER))
            .then(|| ChannelMembership::profile(INVITEE))
    }

    /// Перехватывает каталог стримов, создание и чтение лички с её начальной темой.
    pub(super) fn handles(&self, request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        path == STREAMS
            || path.strip_prefix(STREAMS) == Some(STREAM)
            || path.strip_prefix(TOPICS) == Some(TOPIC)
    }

    /// Возвращает существующую личку с её исходным провайдером.
    fn existing_row(&self, user: &str, peer: &str) -> Value {
        let mut row = new_chats::direct_row(user, peer);
        if self.imported {
            row["source_name"] = json!("zulip");
        }
        row
    }

    /// Отвечает на каталог, поиск по паре, создание лички и чтение начальной темы.
    pub(super) async fn response(
        &self,
        request: Request<Incoming>,
        user: &str,
        peer: &str,
    ) -> Response<Full<Bytes>> {
        let path = request.uri().path();
        if path.strip_prefix(TOPICS) == Some(TOPIC) {
            assert_eq!(request.method(), Method::GET);
            return json_response(
                StatusCode::OK,
                json!({
                    "uuid": TOPIC, "stream_uuid": STREAM, "project_id": PROJECT,
                    "user_uuid": user, "notification_mode": "default", "is_done": false,
                }),
            );
        }
        if path != STREAMS {
            assert_eq!(request.method(), Method::GET);
            return if self.exists.load(Ordering::SeqCst) {
                json_response(StatusCode::OK, self.existing_row(user, peer))
            } else {
                json_response(StatusCode::NOT_FOUND, Value::Null)
            };
        }
        if request.method() == Method::POST {
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(user, USER);
            assert_eq!(body["direct_user_uuid"], PEER);
            assert!(body.get("source_name").is_none());
            assert!(body.get("uuid").is_none());
            self.posts.fetch_add(1, Ordering::SeqCst);
            let gate = self.hold_create.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            self.exists.store(true, Ordering::SeqCst);
            let mut row = new_chats::direct_row(user, peer);
            if self.imported {
                // Ошибочное создание нативной лички привело бы к другому разговору.
                row["uuid"] = json!(CREATED_NATIVE_STREAM);
            }
            return json_response(StatusCode::CREATED, row);
        }

        assert_eq!(request.method(), Method::GET);
        let mut rows = Vec::new();
        let target = query_value(&request, "direct_user_uuid");
        if let Some(target) = target {
            assert_eq!((user, target), (USER, PEER));
            assert_eq!(query_value(&request, "source_name"), None);
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let gate = self.hold_lookup.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            if self.reject_lookup.swap(false, Ordering::SeqCst) {
                return json_response(StatusCode::BAD_REQUEST, json!({}));
            }
        } else {
            rows.push(self.channel_row(user));
        }
        let include_direct = if target.is_some() {
            !self.imported
        } else {
            !self.lookup_only
        };
        if include_direct && self.exists.load(Ordering::SeqCst) {
            rows.push(self.existing_row(user, peer));
        }
        json_response(StatusCode::OK, json!(rows))
    }
}

/// Открывает клиент с сохранённым входом и видимой строкой канала.
pub(super) fn start<'a>(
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

/// Открывает тему, а для карточки участника ещё и сведения канала.
fn open_channel(
    client: &Entity<Client>,
    ui: &mut VisualTestContext,
    entry: Entry,
) -> ConversationAddress {
    click(ui, CHANNEL_CHEVRON);
    until(ui, "видна тема канала", |ui| {
        ui.debug_bounds(CHANNEL_TOPIC_ROW).is_some()
    });
    click(ui, CHANNEL_TOPIC_ROW);
    let address = topic_ready(client, ui, "открыта тема канала");
    if matches!(entry, Entry::Member) {
        click(ui, DETAILS_TRIGGER);
    }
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

/// Нажимает на первые символы @упоминания, левее времени сообщения.
fn click_mention(ui: &mut VisualTestContext) {
    until(
        ui,
        "упоминание видно в истории",
        |ui| ui.debug_bounds(INLINE_MENTION).is_some(),
    );
    let text = ui.debug_bounds(INLINE_MENTION).unwrap();
    ui.simulate_click(
        point(text.left() + px(8.), text.center().y),
        Modifiers::none(),
    );
}

/// Получает живую карточку с вершины панели.
pub(super) fn active_contact(
    client: &Entity<Client>,
    app: &gpui::App,
) -> Option<Entity<ContactPanel>> {
    client.read(app).right_panel.read(app).tested_active_view()
}

/// Проверяет, что открыт обычный чат с редактором темы по умолчанию и чистым стеком.
pub(super) fn direct_ready(client: &Entity<Client>, ui: &mut VisualTestContext) {
    direct_ready_with_scope(client, ui, None);
}

/// Проверяет выбранный стрим, область истории и тему редактора.
fn direct_ready_with_scope(
    client: &Entity<Client>,
    ui: &mut VisualTestContext,
    topic_scope: Option<Uuid>,
) {
    let stream = Uuid::parse_str(STREAM).unwrap();
    let topic = Uuid::parse_str(TOPIC).unwrap();
    until(
        ui,
        "открыта личка с ожидаемой областью истории",
        |ui| {
            ui.read(|app| {
                client
                    .read(app)
                    .shell
                    .conversation()
                    .is_some_and(|address| {
                        address.route.scope.stream_id == stream
                            && address.route.scope.topic_id == topic_scope
                            && address.route.entry == ChatEntry::Latest
                    })
            })
        },
    );
    until(
        ui,
        "редактор готов в начальной теме лички",
        |ui| {
            ui.read(|app| {
                let client = client.read(app);
                client.right_panel.read(app).is_empty()
                    && client.conversation.as_ref().is_some_and(|view| {
                        view.read(app).tested_composer().is_some_and(|composer| {
                            composer.read(app).tested_send_state(app) == (Some(topic), false)
                        })
                    })
            }) && ui.debug_bounds("workspace-composer-editor").is_some()
        },
    );
}

/// Определяет, где пользователь открывает карточку.
#[derive(Clone, Copy)]
enum Entry {
    Member,  // Из списка состава канала.
    Mention, // Из @упоминания, которое отрисовано в сообщении.
}

impl Entry {
    /// Добавляет упоминание собеседника только для сценария с сообщением.
    fn configure(self, mut fixture: Fixture) -> Fixture {
        if matches!(self, Self::Mention) {
            fixture.mention_user = Some(PEER);
        }
        fixture
    }

    /// Нажимает на участника или @упоминание и ждёт загрузки действия «Написать».
    fn open(self, client: &Entity<Client>, ui: &mut VisualTestContext) -> Entity<ContactPanel> {
        if matches!(self, Self::Member) {
            return open_member(client, ui);
        }
        click_mention(ui);
        until(
            ui,
            "упоминание открыло карточку с кнопкой «Написать»",
            |ui| {
                ui.read(|app| {
                    active_contact(client, app)
                        .is_some_and(|view| view.read(app).tested_profile(app).is_some())
                }) && ui.debug_bounds(WRITE).is_some()
            },
        );
        ui.read(|app| active_contact(client, app).unwrap())
    }
}

/// Существующая личка открывается без создания нового стрима.
#[gpui::test]
fn member_direct_opens_existing_without_post(cx: &mut TestAppContext) {
    opens_existing_without_post(cx, Entry::Member, false);
}

/// Карточка из сообщения открывает существующую личку и редактор темы по умолчанию.
#[gpui::test]
fn mention_direct_opens_existing_without_post(cx: &mut TestAppContext) {
    opens_existing_without_post(cx, Entry::Mention, false);
}

/// Подтверждает переход из сообщения в импортированную личку и редактор её начальной темы.
#[gpui::test]
fn mention_direct_opens_existing_zulip_without_post(cx: &mut TestAppContext) {
    opens_existing_without_post(cx, Entry::Mention, true);
}

/// Проверяет открытие существующей лички без создания из выбранной точки входа.
fn opens_existing_without_post(cx: &mut TestAppContext, entry: Entry, imported: bool) {
    let server = server(entry.configure(Fixture {
        exists: AtomicBool::new(true),
        imported,
        ..Fixture::default()
    }));
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _) = start(cx, &profile, &server, false);
    open_channel(&client, ui, entry);
    entry.open(&client, ui);
    click(ui, WRITE);
    let catalogue_hit = matches!(entry, Entry::Mention);
    let topic_scope = catalogue_hit.then(|| Uuid::parse_str(TOPIC).unwrap());
    if imported {
        until(
            ui,
            "открыта история импортированной лички",
            |ui| {
                ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .conversation()
                        .is_some_and(|address| {
                            address.route.scope.stream_id == Uuid::parse_str(STREAM).unwrap()
                                && address.route.scope.topic_id == topic_scope
                                && address.route.entry == ChatEntry::Latest
                        })
                })
            },
        );
    } else {
        direct_ready_with_scope(&client, ui, topic_scope);
    }
    assert_eq!(
        fixture.lookups.load(Ordering::SeqCst),
        usize::from(!catalogue_hit)
    );
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Ошибка оставляет ту же карточку, затем повтор создаёт личку один раз.
#[gpui::test]
fn member_direct_retries_and_ignores_duplicate_click(cx: &mut TestAppContext) {
    retries_and_ignores_duplicate_click(cx, Entry::Member);
}

/// При отсутствии лички карточка из @упоминания позволяет повторить запрос после ошибки.
#[gpui::test]
fn mention_direct_retries_and_ignores_duplicate_click(cx: &mut TestAppContext) {
    retries_and_ignores_duplicate_click(cx, Entry::Mention);
}

/// Удерживает отправленный POST и проверяет, что повторный клик не создаёт вторую личку.
fn retries_and_ignores_duplicate_click(cx: &mut TestAppContext, entry: Entry) {
    let (release, gate) = oneshot::channel();
    let server = server(entry.configure(Fixture {
        reject_lookup: AtomicBool::new(true),
        hold_create: Mutex::new(Some(gate)),
        ..Fixture::default()
    }));
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _) = start(cx, &profile, &server, false);
    let source = open_channel(&client, ui, entry);
    let contact = entry.open(&client, ui);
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
    Close,   // Пользователь закрывает карточку кнопкой на правой панели.
    Replace, // Пользователь возвращается к составу и снова открывает того же человека.
    Chat,    // Пользователь выходит из канала через строку другого разговора.
    Section, // Пользователь переходит из чатов в календарь.
    Account, // Пользователь выбирает другой аккаунт.
}

/// Выпускает удержанный ответ после ухода и ждёт его обработки самой карточкой.
fn ignores_late_result(cx: &mut TestAppContext, entry: Entry, leave: Leave) {
    let (release, gate) = oneshot::channel();
    let switches_account = matches!(leave, Leave::Account);
    // При смене аккаунта сервер уже получил POST и всё равно может создать стрим.
    let (hold_lookup, hold_create) = if switches_account {
        (None, Some(gate))
    } else {
        (Some(gate), None)
    };
    let server = server(entry.configure(Fixture {
        exists: AtomicBool::new(!switches_account),
        // Упомянутая личка ещё не видна в каталоге, чтобы дождаться сетевого ответа.
        lookup_only: matches!(entry, Entry::Mention) && !switches_account,
        hold_lookup: Mutex::new(hold_lookup),
        hold_create: Mutex::new(hold_create),
        ..Fixture::default()
    }));
    let fixture = server.state.member_direct.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, next_account) = start(cx, &profile, &server, switches_account);
    let source = open_channel(&client, ui, entry);
    let contact = entry.open(&client, ui);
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
        Leave::Close => {
            click(ui, "conversation-details-close");
            until(ui, "карточка закрыта", |ui| {
                ui.read(|app| active_contact(&client, app).is_none())
            });
        }
        Leave::Replace => {
            click(ui, "profile-back");
            until(ui, "возврат к составу канала", |ui| {
                ui.read(|app| active_contact(&client, app).is_none())
            });
            let new_contact = entry.open(&client, ui);
            assert_ne!(contact, new_contact);
            visible_contact = Some(new_contact);
        }
        Leave::Chat => {
            // Из темы с упоминанием уходим в общую тему, чтобы отличить её от целевой лички.
            let (row, stream, topic) = match entry {
                Entry::Member => (CHAT_ROW, STREAM, None),
                Entry::Mention => (CHANNEL_ROW, CHANNEL, Some(CHANNEL_DEFAULT)),
            };
            let stream = Uuid::parse_str(stream).unwrap();
            let topic = topic.map(|topic| Uuid::parse_str(topic).unwrap());
            until(
                ui,
                "доступен переход в другой разговор",
                |ui| ui.debug_bounds(row).is_some(),
            );
            if matches!(entry, Entry::Member) {
                click(ui, row);
            } else {
                let header = ui.debug_bounds(row).unwrap();
                ui.simulate_click(
                    point(header.left() + px(70.), header.top() + px(13.)),
                    Modifiers::none(),
                );
            }
            until(ui, "выбран другой разговор", |ui| {
                ui.read(|app| {
                    client
                        .read(app)
                        .shell
                        .conversation()
                        .is_some_and(|address| {
                            address.route.scope.stream_id == stream
                                && (matches!(entry, Entry::Member)
                                    || address.route.scope.topic_id == topic)
                        })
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
            Leave::Cover | Leave::Uncover | Leave::Close | Leave::Replace | Leave::Section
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
    ignores_late_result(cx, Entry::Member, Leave::Cover);
}

/// Возвращённая карточка ждёт новое действие, даже если прошлый запрос ещё шёл при возврате.
#[gpui::test]
fn member_direct_uncovered_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Member, Leave::Uncover);
}

/// Повторно открытая карточка того же участника не наследует прежний ответ.
#[gpui::test]
fn member_direct_replaced_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Member, Leave::Replace);
}

/// Поздний ответ не сбрасывает разговор, который выбрали после ухода из канала.
#[gpui::test]
fn member_direct_leaving_channel_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Member, Leave::Chat);
}

/// Ответ не меняет разговор и раздел, если пользователь уже смотрит календарь.
#[gpui::test]
fn member_direct_switching_section_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Member, Leave::Section);
}

/// Поздний ответ не открывает личку в другом аккаунте.
#[gpui::test]
fn member_direct_switching_account_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Member, Leave::Account);
}

/// Закрытие карточки из @упоминания отменяет переход после ответа сервера.
#[gpui::test]
fn mention_direct_closed_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Mention, Leave::Close);
}

/// Возврат к тому же экземпляру карточки не восстанавливает право старого запроса открыть личку.
#[gpui::test]
fn mention_direct_uncovered_card_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Mention, Leave::Uncover);
}

/// После ухода из исходной темы остаётся выбранный пользователем разговор.
#[gpui::test]
fn mention_direct_leaving_channel_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Mention, Leave::Chat);
}

/// Подтверждение создания лички не меняет разговор в другом аккаунте.
#[gpui::test]
fn mention_direct_switching_account_ignores_late_result(cx: &mut TestAppContext) {
    ignores_late_result(cx, Entry::Mention, Leave::Account);
}

/// Карточка собственного @упоминания загружает профиль без кнопки «Написать».
#[gpui::test]
fn mention_direct_hides_write_for_self(cx: &mut TestAppContext) {
    mention_without_write(cx, USER, false, "details-peer-share");
}

/// Серверный профиль с чужим UUID не открывает действие для упомянутого.
#[gpui::test]
fn mention_direct_rejects_mismatched_profile(cx: &mut TestAppContext) {
    mention_without_write(cx, PEER, true, "catalog-contact-profile-unavailable");
}

/// Ждёт ответа профиля и проверяет, что карточка не предлагает открыть личку.
fn mention_without_write(
    cx: &mut TestAppContext,
    user: &'static str,
    wrong_mention_profile: bool,
    completed: &'static str,
) {
    let server = server(Fixture {
        mention_user: Some(user),
        wrong_mention_profile,
        ..Fixture::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (client, ui, runtime, _) = start(cx, &profile, &server, false);
    open_channel(&client, ui, Entry::Mention);
    click_mention(ui);
    until(
        ui,
        "карточка получила результат запроса профиля",
        |ui| ui.debug_bounds(completed).is_some(),
    );
    assert!(ui.debug_bounds(WRITE).is_none());
    let fixture = server.state.member_direct.as_ref().unwrap();
    assert_eq!(fixture.posts.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.lookups.load(Ordering::SeqCst), 0);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}
