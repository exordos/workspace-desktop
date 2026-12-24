//! Проверяет чтение мобильной почты через Core и локальный HTTPS с изолированным профилем.

use std::{future::Future, time::Duration};

use rustls::{
    ServerConfig,
    crypto::ring,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{
    MobileAuth,
    login::OwnerContext as MobileOwner,
    session::tests::{auth_for_server, sign_in},
};

use super::*;

const CA: &[u8] = include_bytes!("../../../../tests/fixtures/tls/ca.pem");
const CERT: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost.pem");
const KEY: &[u8] = include_bytes!("../../../../tests/fixtures/tls/localhost-key.pem");
const MAILBOX: &str = "00000000-0000-0000-0000-000000000001";
const FOLDER: &str = "00000000-0000-0000-0000-000000000002";
const FIRST: &str = "00000000-0000-0000-0000-000000000003";
const SECOND: &str = "00000000-0000-0000-0000-000000000004";
const OTHER: &str = "00000000-0000-0000-0000-000000000005";
const DIRECTORY: &str = r#"[{"uuid":"00000000-0000-0000-0000-000000000001","project_id":"project","provider":"imap_smtp","status":"active","disabled":false,"capabilities":["mail"]}]"#;
const FOLDERS: &str = r#"[
    {"uuid":"00000000-0000-0000-0000-000000000005","project_id":"project","name":"Workspace","kind":"inbox","unread_count":0},
    {"uuid":"00000000-0000-0000-0000-000000000002","project_id":"project","external_account_uuid":"00000000-0000-0000-0000-000000000001","name":"Incoming","kind":"inbox","unread_count":1}
]"#;

/// Даёт тесту точку остановки между HTTP-запросом и ответом.
struct Api {
    listener: TcpListener, // Один порт на тест.
    tls: TlsAcceptor,      // TLS с сертификатом из фикстур Core.
}

type Socket = TlsStream<tokio::net::TcpStream>;

impl Api {
    /// Создаёт HTTPS-сервер, два отдельных аккаунта и мобильный профиль.
    async fn start() -> (Self, MobileAuth, MobileOwner, u64, MobileOwner, u64) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("https://{}", listener.local_addr().unwrap());
        let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(CERT).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap();
        let auth = auth_for_server(Some(server));
        let alice = sign_in(&auth, "alice");
        let boris = sign_in(&auth, "boris");
        let snapshots = auth.snapshot();
        let generation = |owner: &OwnerContext| {
            snapshots
                .iter()
                .find(|row| &row.context == owner)
                .unwrap()
                .generation
                .0
        };
        let alice_generation = generation(&alice);
        let boris_generation = generation(&boris);
        let mobile =
            MobileAuth::with_mail_ca(auth, CertificateDer::from_pem_slice(CA).unwrap().to_vec());
        (
            Self {
                listener,
                tls: TlsAcceptor::from(Arc::new(tls)),
            },
            mobile,
            alice.into(),
            alice_generation,
            boris.into(),
            boris_generation,
        )
    }

    /// Проверяет, что клиент использовал только GET, нужный URL и токен первого аккаунта.
    async fn request(&self, path: &str, query: &[&str]) -> Socket {
        let (stream, _) = step("подключение к почте", self.listener.accept())
            .await
            .unwrap();
        let stream = step("TLS почты", self.tls.accept(stream)).await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        step("строка HTTP", reader.read_line(&mut line))
            .await
            .unwrap();
        let mut parts = line.split_whitespace();
        assert_eq!(parts.next(), Some("GET"));
        let target = parts.next().unwrap();
        let (actual_path, actual_query) = target.split_once('?').unwrap_or((target, ""));
        assert_eq!(actual_path, format!("/api/workspace/v1/{path}"));
        let actual_query: Vec<_> = actual_query
            .split('&')
            .filter(|part| !part.is_empty())
            .collect();
        assert_eq!(actual_query, query);
        let mut authorized = false;
        loop {
            line.clear();
            let size = step("заголовки HTTP", reader.read_line(&mut line))
                .await
                .unwrap();
            if size == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("authorization")
            {
                authorized = value.trim() == "Bearer access-alice";
            }
        }
        assert!(authorized, "запрос пошёл от другого владельца");
        reader.into_inner()
    }

    /// Отвечает одним JSON-объектом, массивом или кодом ошибки.
    async fn respond(mut stream: Socket, status: &str, body: &str, marker: Option<&str>) {
        let marker = marker
            .map(|id| format!("X-Pagination-Marker: {id}\r\n"))
            .unwrap_or_default();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{marker}Connection: close\r\n\r\n{body}",
            body.len(),
        );
        step("ответ почты", stream.write_all(response.as_bytes()))
            .await
            .unwrap();
    }

    /// Возвращает каталог и первую страницу выбранного внешнего ящика.
    async fn first_page(&self, rows: &str, marker: Option<&str>) {
        let accounts = self.request("external_accounts/", &[]).await;
        Self::respond(accounts, "200 OK", DIRECTORY, None).await;
        let folders = self.request("mail/folders/", &[]).await;
        Self::respond(folders, "200 OK", FOLDERS, None).await;
        let list = self
            .request(
                "mail/messages/",
                &[&format!("folder_uuid={FOLDER}"), "page_limit=50"],
            )
            .await;
        Self::respond(list, "200 OK", rows, marker).await;
    }
}

/// Ставит тайм-аут на ожидание конкретного шага.
async fn step<T>(name: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("не дождались шага «{name}»"))
}

/// Возвращает строку списка или карточку той же структуры из API.
fn message(id: &str, folder: &str, mailbox: &str) -> String {
    format!(
        r#"{{"uuid":"{id}","project_id":"project","folder_uuid":"{folder}","external_account_uuid":"{mailbox}","created_at":"2026-02-01T10:00:00Z","from_address":"test@example.com","to_addresses":["alice@example.com"],"cc_addresses":["team@example.com"],"bcc_addresses":["private@example.com"],"subject":"Test","read":false,"starred":false,"draft":false,"delivery_status":"received","attachment_urns":[],"payload":{{"kind":"multipart","parts":[{{"kind":"html","content":"<p>Hello &amp; welcome</p><img src=\"https://example.invalid/pixel\"><script>ignore()</script>"}}]}}}}"#
    )
}

/// Раскрывает доступную страницу без потери ошибки в случае сбоя каталога.
fn selected(result: Result<MobileMailInbox, MobileMailError>) -> MobileMailPage {
    match result.unwrap() {
        MobileMailInbox::Page { page } => page,
        MobileMailInbox::Unconfigured => panic!("нужна настроенная папка"),
    }
}

/// CID почты в области исходящего ящика привязывается к физической папке первого чтения.
#[tokio::test]
async fn inline_raster_in_outbox_binds_the_first_confirmed_folder() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let (page, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
        api.first_page(&format!("[{}]", message(FIRST, FOLDER, MAILBOX)), None)
            .await
    });
    let page = selected(page);
    let reference = Arc::new(MobileMailMessageRef {
        scope: InboxScope {
            folder: Uuid::nil(),
            ..page.rows[0].message.scope.clone()
        },
        id: FIRST.parse().unwrap(),
    });
    let urn = format!("urn:file:{SECOND}");
    let raster_message = |folder| {
        let mut row: serde_json::Value =
            serde_json::from_str(&message(FIRST, folder, MAILBOX)).unwrap();
        row["delivery_status"] = serde_json::json!("queued");
        row["attachment_urns"] = serde_json::json!([&urn]);
        row["payload"] = serde_json::json!({
            "kind":"multipart",
            "parts":[{"kind":"html","content":"<img src=\"cid:logo\">"}],
            "inline_images":{"logo":&urn}
        });
        row.to_string()
    };
    for folder_after_download in [FOLDER, OTHER] {
        let (raster, ()) = tokio::join!(
            mobile.load_mail_inline_image(
                owner.clone(),
                generation,
                reference.clone(),
                urn.clone()
            ),
            async {
                for _ in 0..2 {
                    let row = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
                    Api::respond(row, "200 OK", &raster_message(FOLDER), None).await;
                }
                let metadata = api.request(&format!("messenger/files/{SECOND}"), &[]).await;
                let file = serde_json::json!({
                    "uuid":SECOND, "project_id":"project", "user_uuid":"alice", "name":"logo.gif",
                    "content_type":"image/gif", "size_bytes":13,
                    "hash":"766d7285e7f674d243a2d443ca34c252b356c0e412c5eb2a3ca8487eba17eff8"
                });
                Api::respond(metadata, "200 OK", &file.to_string(), None).await;
                let bytes = api
                    .request(&format!("messenger/files/{SECOND}/actions/download"), &[])
                    .await;
                Api::respond(bytes, "200 OK", "GIF89aFixture", None).await;
                let row = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
                Api::respond(row, "200 OK", &raster_message(folder_after_download), None).await;
            }
        );
        if folder_after_download == FOLDER {
            assert_eq!(raster.unwrap(), b"GIF89aFixture");
        } else {
            assert_eq!(raster, Err(MobileMailError::Denied));
        }
    }
}

/// Проверяет, что продолжение использует исходный маркер, а тело остаётся обычным текстом.
#[tokio::test]
async fn reads_pages_and_plain_detail_using_get() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let (first, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
        api.first_page(
            &format!("[{}]", message(FIRST, FOLDER, MAILBOX)),
            Some(FIRST),
        )
        .await
    },);
    let first = selected(first);
    assert_eq!(first.rows[0].id, FIRST);
    assert_eq!(first.rows[0].preview, "Hello & welcome");
    assert!(!first.rows[0].read);

    let (second, ()) = tokio::join!(
        mobile.load_more_mail(owner.clone(), generation, first.next.unwrap()),
        async {
            let stream = api
                .request(
                    "mail/messages/",
                    &[
                        &format!("folder_uuid={FOLDER}"),
                        "page_limit=50",
                        &format!("page_marker={FIRST}"),
                    ],
                )
                .await;
            Api::respond(
                stream,
                "200 OK",
                &format!("[{}]", message(SECOND, FOLDER, MAILBOX)),
                None,
            )
            .await;
        }
    );
    let second = second.unwrap();
    assert_eq!(second.rows[0].id, SECOND);
    assert!(second.next.is_none());

    let (detail, ()) = tokio::join!(
        mobile.load_mail_message(owner, generation, second.rows[0].message.clone()),
        async {
            let stream = api.request(&format!("mail/messages/{SECOND}"), &[]).await;
            Api::respond(stream, "200 OK", &message(SECOND, FOLDER, MAILBOX), None).await;
        }
    );
    let detail = detail.unwrap();
    assert_eq!(detail.body, "Hello & welcome");
    assert_eq!(detail.to_addresses, ["alice@example.com"]);
    assert_eq!(detail.cc_addresses, ["team@example.com"]);
    assert!(!detail.row.read);
}

/// Сохраняет строки третьей страницы и завершает список при цепочке A → B → A.
#[tokio::test]
async fn stops_on_repeated_marker_from_earlier_page() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let (first, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
        api.first_page(
            &format!("[{}]", message(FIRST, FOLDER, MAILBOX)),
            Some(FIRST),
        )
        .await
    });
    let mut page = selected(first);

    for (request_marker, next_marker, rows) in [
        (FIRST, SECOND, vec![SECOND]),
        (SECOND, FIRST, vec![OTHER, FIRST]),
    ] {
        let body = rows
            .iter()
            .map(|id| message(id, FOLDER, MAILBOX))
            .collect::<Vec<_>>()
            .join(",");
        let (next_page, ()) = tokio::join!(
            mobile.load_more_mail(owner.clone(), generation, page.next.unwrap()),
            async {
                let stream = api
                    .request(
                        "mail/messages/",
                        &[
                            &format!("folder_uuid={FOLDER}"),
                            "page_limit=50",
                            &format!("page_marker={request_marker}"),
                        ],
                    )
                    .await;
                Api::respond(stream, "200 OK", &format!("[{body}]"), Some(next_marker)).await;
            }
        );
        page = next_page.unwrap();
        let actual: Vec<_> = page.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(actual, rows);
    }
    assert!(page.next.is_none());
}

/// Проверяет точную область письма и отбрасывание ответа после закрытия профиля.
#[tokio::test]
async fn rejects_wrong_scope_and_late_detail() {
    let (api, mobile, owner, generation, other_owner, other_generation) = Api::start().await;
    let (first, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
        api.first_page(
            &format!("[{}]", message(FIRST, FOLDER, MAILBOX)),
            Some(FIRST),
        )
        .await
    },);
    let page = selected(first);
    let reference = &page.rows[0].message;
    assert!(matches!(
        mobile
            .load_mail_message(other_owner.clone(), other_generation, reference.clone())
            .await,
        Err(MobileMailError::StaleSession)
    ));
    assert!(matches!(
        mobile
            .load_more_mail(other_owner, other_generation, page.next.unwrap())
            .await,
        Err(MobileMailError::StaleSession)
    ));
    assert!(matches!(
        mobile
            .load_mail_message(owner.clone(), generation + 10, reference.clone())
            .await,
        Err(MobileMailError::StaleSession)
    ));

    for (folder, mailbox) in [(OTHER, MAILBOX), (FOLDER, OTHER)] {
        let (detail, ()) = tokio::join!(
            mobile.load_mail_message(owner.clone(), generation, reference.clone()),
            async {
                let stream = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
                Api::respond(stream, "200 OK", &message(FIRST, folder, mailbox), None).await;
            }
        );
        assert!(matches!(detail, Err(MobileMailError::NotFound)));
    }
    let (detail, ()) = tokio::join!(
        mobile.load_mail_message(owner.clone(), generation, reference.clone()),
        async {
            let stream = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
            Api::respond(stream, "200 OK", &message(SECOND, FOLDER, MAILBOX), None).await;
        }
    );
    assert!(matches!(detail, Err(MobileMailError::Unavailable)));

    let (detail, ()) = tokio::join!(
        mobile.load_mail_message(owner, generation, reference.clone()),
        async {
            let stream = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
            mobile.close();
            Api::respond(stream, "200 OK", &message(FIRST, FOLDER, MAILBOX), None).await;
        }
    );
    assert!(matches!(detail, Err(MobileMailError::StaleSession)));
}

/// Различает пустую папку, отсутствие входящих, отказ в доступе и сбой сервиса.
#[tokio::test]
async fn distinguishes_empty_unconfigured_denied_and_unavailable() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let (empty, ()) = tokio::join!(
        mobile.load_mail_inbox(owner.clone(), generation),
        api.first_page("[]", None),
    );
    let empty = selected(empty);
    assert!(empty.rows.is_empty() && empty.next.is_none());

    let (unconfigured, ()) =
        tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
            let accounts = api.request("external_accounts/", &[]).await;
            Api::respond(accounts, "200 OK", "[]", None).await;
            let folders = api.request("mail/folders/", &[]).await;
            Api::respond(folders, "200 OK", "[]", None).await;
        },);
    assert!(matches!(unconfigured, Ok(MobileMailInbox::Unconfigured)));

    for (status, error) in [
        ("403 Forbidden", MobileMailError::Denied),
        ("503 Service Unavailable", MobileMailError::Unavailable),
    ] {
        let (result, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
            let stream = api.request("external_accounts/", &[]).await;
            Api::respond(stream, status, "{}", None).await;
        },);
        assert_eq!(result.err(), Some(error));
    }
}

/// Недоступный файл не скрывает тело письма и соседнее вложение.
#[tokio::test]
async fn unavailable_attachment_does_not_hide_message() {
    let (api, mobile, owner, generation, _, _) = Api::start().await;
    let (first, ()) = tokio::join!(mobile.load_mail_inbox(owner.clone(), generation), async {
        api.first_page(&format!("[{}]", message(FIRST, FOLDER, MAILBOX)), None)
            .await;
    });
    let row = selected(first).rows.remove(0);
    let missing = "00000000-0000-0000-0000-000000000006";
    let present = "00000000-0000-0000-0000-000000000007";
    let mut detail: serde_json::Value =
        serde_json::from_str(&message(FIRST, FOLDER, MAILBOX)).unwrap();
    detail["attachment_urns"] =
        serde_json::json!([format!("urn:file:{missing}"), format!("urn:file:{present}")]);
    let (result, ()) = tokio::join!(
        mobile.load_mail_message(owner, generation, row.message),
        async {
            let stream = api.request(&format!("mail/messages/{FIRST}"), &[]).await;
            Api::respond(stream, "200 OK", &detail.to_string(), None).await;
            let stream = api
                .request(&format!("messenger/files/{missing}"), &[])
                .await;
            Api::respond(stream, "404 Not Found", "{}", None).await;
            let stream = api
                .request(&format!("messenger/files/{present}"), &[])
                .await;
            let metadata = serde_json::json!({
                "uuid": present, "user_uuid": "alice", "project_id": "project",
                "name": "file.txt", "content_type": "text/plain", "size_bytes": 4,
                "hash": "a".repeat(64)
            });
            Api::respond(stream, "200 OK", &metadata.to_string(), None).await;
        }
    );
    let result = result.unwrap();
    assert_eq!(result.body, "Hello & welcome");
    assert_eq!(result.attachments.len(), 2);
    assert!(!result.attachments[0].available);
    assert!(result.attachments[1].available);
    assert_eq!(result.attachments[1].name, "file.txt");
}
