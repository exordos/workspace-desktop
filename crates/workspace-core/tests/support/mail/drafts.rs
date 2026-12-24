//! Проверяет судьбу серверного черновика и один запрос отправки по локальному HTTPS.

use super::*;
use workspace_core::auth::IamError;
use workspace_core::mail::{DraftBody, DraftFields, ReplyMode, reply_fields};

const DRAFT: Uuid = Uuid::from_u128(80);
const OTHER_DRAFT: Uuid = Uuid::from_u128(81);
const DRAFTS: Uuid = Uuid::from_u128(82);
const FROM: &str = "mail@example.org";

/// Возвращает поля типичного незаконченного письма.
fn fields() -> DraftFields {
    DraftFields {
        to_addresses: vec!["to@example.org".into()],
        cc_addresses: vec!["cc@example.org".into()],
        bcc_addresses: vec!["hidden@example.org".into()],
        subject: "Черновик".into(),
        body: DraftBody {
            text: "Обычный текст".into(),
            html: Some("<p>Форматирование</p>".into()),
        },
        attachment_urns: vec!["urn:file:fixture".into()],
        reply_to_id: Some(FIRST),
    }
}

/// Записывает поля ровно в формате тела POST или PUT.
fn payload(fields: &DraftFields) -> Value {
    let mut parts = vec![json!({"kind": "text", "content": fields.body.text})];
    if let Some(html) = &fields.body.html {
        parts.push(json!({"kind": "html", "content": html}));
    }
    json!({
        "to_addresses": fields.to_addresses, "cc_addresses": fields.cc_addresses,
        "bcc_addresses": fields.bcc_addresses, "subject": fields.subject,
        "payload": {"kind": "multipart", "parts": parts},
        "attachment_urns": fields.attachment_urns, "reply_to_uuid": fields.reply_to_id
    })
}

/// Возвращает полную серверную запись указанного черновика.
fn stored(id: Uuid, fields: &DraftFields) -> Value {
    let mut row = message(id, Some(ACCOUNT), json!([]));
    row.as_object_mut()
        .unwrap()
        .extend(payload(fields).as_object().unwrap().clone());
    row["folder_uuid"] = json!(DRAFTS);
    row["from_address"] = json!(FROM);
    row["draft"] = json!(true);
    row["delivery_status"] = json!("draft");
    row["updated_at"] = json!("2026-11-27T18:50:00.000000Z");
    row
}

/// Возвращает физическую папку черновиков подключённого ящика.
fn folder() -> Value {
    json!({
        "uuid": DRAFTS, "project_id": "project", "external_account_uuid": ACCOUNT,
        "name": "Черновики", "kind": "drafts", "unread_count": 0
    })
}

/// Возвращает почтовое подключение, которым сервер разрешает пользоваться.
fn mailbox(status: &str) -> Value {
    json!({
        "uuid": ACCOUNT, "project_id": "project", "provider": "imap_smtp",
        "settings": {"email": FROM}, "status": status,
        "disabled": false, "capabilities": ["mail"]
    })
}

/// Представляет исходящее письмо с UUID исходного черновика.
fn outgoing(status: &str) -> Value {
    let mut row = stored(DRAFT, &fields());
    row["draft"] = json!(false);
    row["delivery_status"] = json!(status);
    row
}

/// Подтверждает принадлежность исходного письма тому же ящику, что черновик ответа.
fn reply_source_step() -> Step {
    Step::get(
        A,
        format!("mail/messages/{FIRST}"),
        message(FIRST, Some(ACCOUNT), json!([])),
    )
}

/// Проверяет серверную пагинацию, сохранение, сверку и безопасное удаление.
#[tokio::test]
async fn stores_paginates_and_deletes_server_drafts_by_fixed_uuid() {
    let initial = fields();
    let mut changed = initial.clone();
    changed.subject = "Уточнённая тема".into();
    changed.body.html = None;
    changed.reply_to_id = None;
    let mut create = payload(&initial);
    create["uuid"] = json!(DRAFT);
    create["folder_uuid"] = json!(DRAFTS);
    let before = stored(DRAFT, &initial);
    let after = stored(DRAFT, &changed);
    let detail = format!("mail/drafts/{DRAFT}");
    let folder_path = format!("mail/folders/{DRAFTS}");
    let sent_path = format!("mail/messages/{DRAFT}");
    let query = format!("mail/drafts/?external_account_uuid={ACCOUNT}&page_limit=1");
    let server = Server::start(vec![
        Step::get(A, &folder_path, folder()),
        Step::get(A, &detail, Value::Null).status(404),
        Step::post(A, "mail/drafts/", Some(create), before.clone())
            .status(201)
            .lost(),
        Step::get(A, &detail, before.clone()),
        Step::get(A, &folder_path, folder()),
        Step::get(A, &detail, before.clone()),
        Step::get(A, &query, json!([before.clone()])).marker(DRAFT),
        Step::get(
            A,
            format!("{query}&page_marker={DRAFT}"),
            json!([stored(OTHER_DRAFT, &initial)]),
        ),
        Step::get(B, &detail, Value::Null).status(404),
        Step::get(A, &detail, before),
        Step {
            method: "PUT",
            payload: Some(payload(&changed)),
            ..Step::get(A, &detail, after.clone())
        }
        .lost(),
        Step::get(A, &detail, after.clone()),
        Step::get(A, &detail, after.clone()),
        Step::get(A, &detail, after.clone()),
        Step::get(A, &detail, after),
        Step {
            method: "DELETE",
            ..Step::get(A, &detail, Value::Null)
        }
        .status(204)
        .lost(),
        Step::get(A, &detail, Value::Null).status(404),
        Step::get(A, &sent_path, Value::Null).status(404),
        Step::get(A, &detail, Value::Null).status(404),
        Step::get(A, &sent_path, outgoing("sent")),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let (other, other_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);

    let created = client
        .create_draft(&owner, generation, DRAFT, DRAFTS, &initial)
        .await
        .unwrap();
    assert_eq!(created.fields, initial);
    assert_eq!(created.mailbox_id, Some(ACCOUNT));
    assert_eq!(created.from_address, FROM);
    assert_eq!(
        client
            .create_draft(&owner, generation, DRAFT, DRAFTS, &initial)
            .await
            .unwrap(),
        created
    );
    let scope = MessageScope::Mailbox(ACCOUNT);
    let limit = NonZeroU32::MIN;
    let first = client
        .list_drafts(&owner, generation, scope, limit, None)
        .await
        .unwrap();
    assert_eq!(first.drafts, [created]);
    assert_eq!(
        client
            .list_drafts(&other, other_generation, scope, limit, first.next.as_ref())
            .await,
        Err(MailError::InvalidPageMarker)
    );
    let next = client
        .list_drafts(&owner, generation, scope, limit, first.next.as_ref())
        .await
        .unwrap();
    assert_eq!(next.drafts[0].id, OTHER_DRAFT);
    assert!(next.next.is_none());
    assert_eq!(
        client.get_draft(&other, other_generation, DRAFT).await,
        Err(MailError::NotFound)
    );
    let updated = client
        .update_draft(&owner, generation, DRAFT, &initial, &changed)
        .await
        .unwrap();
    assert_eq!(updated.fields, changed);
    let mut stale = changed.clone();
    stale.body.html = Some("<p>Другая редакция</p>".into());
    assert_eq!(
        client
            .delete_draft_guarded(&owner, generation, DRAFT, ACCOUNT, &stale)
            .await,
        Err(MailError::Conflict)
    );
    assert_eq!(
        client
            .delete_draft_guarded(&owner, generation, DRAFT, OTHER_DRAFT, &changed)
            .await,
        Err(MailError::Conflict)
    );
    client
        .delete_draft_guarded(&owner, generation, DRAFT, ACCOUNT, &changed)
        .await
        .unwrap();
    assert_eq!(
        client.delete_draft(&owner, generation, DRAFT).await,
        Err(MailError::Conflict)
    );
    server.verify().await;
}

/// Проверяет неопределённый ответ, восстановление очереди, результат SMTP и отказ другому владельцу.
#[tokio::test]
async fn reconciles_send_without_another_post_and_exposes_delivery_status() {
    let draft = format!("mail/drafts/{DRAFT}");
    let send = format!("{draft}/actions/send/invoke");
    let mail = format!("mail/messages/{DRAFT}");
    let account = format!("external_accounts/{ACCOUNT}");
    let saved = stored(DRAFT, &fields());
    let server = Server::start(vec![
        Step::get(A, &draft, saved.clone()),
        Step::get(A, &account, mailbox("syncing")),
        Step::get(A, &draft, saved.clone()),
        Step::get(A, &account, mailbox("active")),
        reply_source_step(),
        Step::post(A, &send, None, Value::Null).status(503),
        Step::get(A, &mail, Value::Null).status(404),
        Step::get(A, &draft, saved),
        Step::get(A, &draft, Value::Null).status(404),
        Step::get(A, &mail, outgoing("queued")),
        Step::get(A, &draft, Value::Null).status(404),
        Step::get(A, &mail, outgoing("failed")),
        Step::get(B, &draft, Value::Null).status(404),
        Step::get(B, &mail, Value::Null).status(404),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let (other, other_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .send_draft(&owner, generation, DRAFT, &fields())
            .await,
        Err(MailError::Validation)
    );
    assert_eq!(
        client
            .send_draft(&owner, generation, DRAFT, &fields())
            .await,
        Err(MailError::UnknownWrite)
    );
    for status in [DeliveryStatus::Queued, DeliveryStatus::Failed] {
        let same = client
            .send_draft(&owner, generation, DRAFT, &fields())
            .await
            .unwrap();
        assert_eq!(same.summary.id, DRAFT);
        assert_eq!(same.summary.delivery_status, status);
    }
    assert_eq!(
        client
            .send_draft(&other, other_generation, DRAFT, &fields())
            .await,
        Err(MailError::NotFound)
    );
    server.verify().await;
}

/// Проверяет, что изменённые на другой стороне адресаты не уходят по старому подтверждению.
#[tokio::test]
async fn refuses_to_send_a_revision_changed_by_another_client() {
    let shown = fields();
    let mut newer = shown.clone();
    newer.to_addresses = vec!["different@example.org".into()];
    let path = format!("mail/drafts/{DRAFT}");
    let server = Server::start(vec![
        Step::get(A, &path, stored(DRAFT, &shown)),
        Step::get(A, &path, stored(DRAFT, &newer)),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let displayed = client.get_draft(&owner, generation, DRAFT).await.unwrap();
    assert_eq!(displayed.fields, shown);
    assert_eq!(
        client
            .send_draft(&owner, generation, DRAFT, &displayed.fields)
            .await,
        Err(MailError::Conflict)
    );
    server.verify().await;
}

/// Проверяет остановку устаревшей правки и подтверждение уже сохранённой целевой версии.
#[tokio::test]
async fn refuses_to_overwrite_a_different_saved_revision() {
    let opened = fields();
    let mut remote = opened.clone();
    remote.body.text = "До записи изменилось тело".into();
    let mut local = opened.clone();
    local.subject = "Новая тема".into();
    let path = format!("mail/drafts/{DRAFT}");
    let server = Server::start(vec![
        Step::get(A, &path, stored(DRAFT, &remote)),
        Step::get(A, &path, stored(DRAFT, &local)),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    assert_eq!(
        client
            .update_draft(&owner, generation, DRAFT, &opened, &local)
            .await,
        Err(MailError::Conflict)
    );
    let confirmed = client
        .update_draft(&owner, generation, DRAFT, &opened, &local)
        .await
        .unwrap();
    assert_eq!(confirmed.fields, local);
    server.verify().await;
}

/// Проверяет, что подтверждение очереди остаётся у старого входа и читается новой сессией отдельно.
#[tokio::test]
async fn discards_queued_confirmation_after_relogin() {
    let draft = format!("mail/drafts/{DRAFT}");
    let (accepted, ready) = oneshot::channel();
    let (resume, delayed) = oneshot::channel();
    let mut post = Step::post(
        A,
        format!("{draft}/actions/send/invoke"),
        None,
        outgoing("queued"),
    );
    post.pause = Some((accepted, delayed));
    let server = Server::start(vec![
        Step::get(A, &draft, stored(DRAFT, &fields())),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
        reply_source_step(),
        post,
        Step::get(A, &draft, Value::Null).status(404),
        Step::get(A, format!("mail/messages/{DRAFT}"), outgoing("sent")),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let pending = {
        let client = client.clone();
        let owner = owner.clone();
        tokio::spawn(async move {
            client
                .send_draft(&owner, generation, DRAFT, &fields())
                .await
        })
    };
    timeout(TIMEOUT, ready).await.unwrap().unwrap();
    assert_eq!(
        client
            .send_draft(&owner, generation, DRAFT, &fields())
            .await,
        Err(MailError::Busy)
    );
    fixture.auth.logout_generation(&owner, generation).unwrap();
    let (reopened, next) = server.login(&fixture, A);
    resume.send(()).unwrap();
    assert_eq!(
        pending.await.unwrap(),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    assert_eq!(
        client
            .send_draft(&reopened, next, DRAFT, &fields())
            .await
            .unwrap()
            .summary
            .delivery_status,
        DeliveryStatus::Sent
    );
    server.verify().await;
}

/// Проверяет адресатов ответа и безопасное преобразование форматированного черновика.
#[tokio::test]
async fn prepares_replies_without_hidden_or_duplicate_recipients() {
    let mut row = message(
        FIRST,
        Some(ACCOUNT),
        json!([{"kind": "text", "content": "Цитата"}]),
    );
    row["to_addresses"] = json!([
        "MAIL@EXAMPLE.ORG",
        "SENDER@example.org",
        "second@example.org"
    ]);
    row["cc_addresses"] = json!(["Second@example.org", "visible@example.org"]);
    row["bcc_addresses"] = json!(["hidden@example.org"]);
    row["subject"] = json!("re: Предыдущее письмо");
    let server = Server::start(vec![Step::get(A, format!("mail/messages/{FIRST}"), row)]).await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let source = server
        .client(&fixture)
        .get_message(&owner, generation, FIRST)
        .await
        .unwrap();
    let reply = reply_fields(&source, Some(FROM), ReplyMode::Reply);
    assert_eq!(reply.to_addresses, ["sender@example.org"]);
    assert!(reply.cc_addresses.is_empty());
    assert_eq!(reply.subject, "re: Предыдущее письмо");
    let all = reply_fields(&source, Some(FROM), ReplyMode::ReplyAll);
    assert_eq!(
        all.to_addresses,
        ["sender@example.org", "second@example.org"]
    );
    assert_eq!(all.cc_addresses, ["visible@example.org"]);
    assert!(all.bcc_addresses.is_empty());
    assert_eq!(all.reply_to_id, Some(FIRST));
    assert_eq!(all.body.text, "\n\n> Цитата\n");
    let forward = reply_fields(&source, Some(FROM), ReplyMode::Forward);
    assert!(forward.to_addresses.is_empty());
    assert_eq!(forward.reply_to_id, None);
    let formatted = DraftBody::from_markdown(
        "**Текст** [ссылка](javascript:alert%281%29) <script>bad()</script>",
    );
    assert!(formatted.text.contains("Текст"));
    let html = formatted.html.unwrap();
    assert!(html.contains("<strong>Текст</strong>"));
    assert!(!html.contains("href=\"javascript:"));
    assert!(!html.contains("<script>"));
    server.verify().await;
}

/// Проверяет повтор после отказа и сохранение резерва при неизвестном результате.
#[tokio::test]
async fn guarded_send_releases_only_on_explicit_rejection() {
    for status in [403, 429, 404, 409, 503] {
        let draft = format!("mail/drafts/{DRAFT}");
        let mut steps = vec![
            Step::get(A, &draft, stored(DRAFT, &fields())),
            Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
            reply_source_step(),
            Step::post(A, format!("{draft}/actions/send/invoke"), None, Value::Null).status(status),
        ];
        if matches!(status, 404 | 409 | 503) {
            steps.push(Step::get(A, format!("mail/messages/{DRAFT}"), Value::Null).status(404));
            steps.push(Step::get(A, &draft, stored(DRAFT, &fields())));
        }
        if status == 429 {
            steps.push(Step::get(A, &draft, stored(DRAFT, &fields())));
            steps.push(Step::get(
                A,
                format!("external_accounts/{ACCOUNT}"),
                mailbox("active"),
            ));
            steps.push(reply_source_step());
            steps.push(Step::post(
                A,
                format!("{draft}/actions/send/invoke"),
                None,
                outgoing("queued"),
            ));
        }
        if status == 503 {
            steps.push(Step::get(
                A,
                format!("mail/messages/{DRAFT}"),
                outgoing("queued"),
            ));
        }
        let server = Server::start(steps).await;
        let fixture = Fixture::new(|_, _| unreachable!());
        let (owner, generation) = server.login(&fixture, A);
        let client = server.client(&fixture);
        let directory = tempfile::tempdir().unwrap();
        let storage =
            workspace_core::storage::Storage::open(directory.path().join("mail.sqlite3")).unwrap();
        assert!(
            client
                .send_draft_guarded(&owner, generation, DRAFT, &fields(), &storage, ACCOUNT)
                .await
                .is_err()
        );
        assert_eq!(
            storage.mail_send_pending(&owner, ACCOUNT, DRAFT).unwrap(),
            matches!(status, 404 | 409 | 503)
        );
        if matches!(status, 429 | 503) {
            let sent = client
                .send_draft_guarded(&owner, generation, DRAFT, &fields(), &storage, ACCOUNT)
                .await
                .unwrap();
            assert_eq!(sent.summary.delivery_status, DeliveryStatus::Queued);
            assert!(!storage.mail_send_pending(&owner, ACCOUNT, DRAFT).unwrap());
        }
        server.verify().await;
    }
}

/// Оставляет черновик доступным, когда IAM отказал после чтения полей и до первого POST.
#[tokio::test]
async fn expired_token_before_dispatch_does_not_reserve_draft() {
    let fields = fields();
    let draft = format!("mail/drafts/{DRAFT}");
    let (arrived, checked) = oneshot::channel();
    let (resume, released) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(A, &draft, stored(DRAFT, &fields)),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
        reply_source_step().pause(arrived, released),
    ])
    .await;
    let fixture = Fixture::new(|_, _| Err(IamError::ReauthenticationRequired));
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let storage = workspace_core::storage::Storage::in_memory().unwrap();
    let (result, ()) = tokio::join!(
        timeout(
            TIMEOUT,
            client.send_draft_guarded(&owner, generation, DRAFT, &fields, &storage, ACCOUNT)
        ),
        async {
            timeout(TIMEOUT, checked).await.unwrap().unwrap();
            fixture.clock.advance(121);
            resume.send(()).unwrap();
        },
    );
    assert_eq!(
        result.unwrap(),
        Err(MailError::Auth(AuthError::ReauthenticationRequired))
    );
    assert!(!storage.mail_send_pending(&owner, ACCOUNT, DRAFT).unwrap());
    server.verify().await;
}

/// Освобождает отвергнутый POST после смены входа и отдаёт черновик новому поколению.
#[tokio::test]
async fn explicit_rejection_clears_its_reservation_after_relogin() {
    let draft = format!("mail/drafts/{DRAFT}");
    let (arrived, posted) = oneshot::channel();
    let (resume, released) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(A, &draft, stored(DRAFT, &fields())),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
        reply_source_step(),
        Step::post(A, format!("{draft}/actions/send/invoke"), None, Value::Null)
            .status(403)
            .pause(arrived, released),
        Step::get(A, &draft, stored(DRAFT, &fields())),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let storage = workspace_core::storage::Storage::in_memory().unwrap();
    let fields = fields();
    let (result, (next_owner, next_generation)) = tokio::join!(
        timeout(
            TIMEOUT,
            client.send_draft_guarded(&owner, generation, DRAFT, &fields, &storage, ACCOUNT)
        ),
        async {
            timeout(TIMEOUT, posted).await.unwrap().unwrap();
            assert!(storage.mail_send_pending(&owner, ACCOUNT, DRAFT).unwrap());
            fixture.auth.logout_generation(&owner, generation).unwrap();
            let next = server.login(&fixture, A);
            resume.send(()).unwrap();
            next
        },
    );
    assert_eq!(
        result.unwrap(),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    assert!(
        !storage
            .mail_send_pending(&next_owner, ACCOUNT, DRAFT)
            .unwrap()
    );
    assert_eq!(
        client
            .get_draft(&next_owner, next_generation, DRAFT)
            .await
            .unwrap()
            .fields,
        fields
    );
    server.verify().await;
}

/// Читает ящик и его черновик при отключённой отправке и при недоступных настройках.
#[tokio::test]
async fn lists_draft_mailboxes_without_send_capability() {
    let server = Server::start(vec![
        Step::get(A, "mail/folders/", json!([folder()])),
        Step::get(A, "external_accounts/", json!([mailbox("syncing")])),
        Step::get(
            A,
            format!("mail/drafts/?external_account_uuid={ACCOUNT}&page_limit=1"),
            json!([stored(DRAFT, &fields())]),
        ),
        Step::get(
            A,
            format!("external_accounts/{ACCOUNT}"),
            mailbox("syncing"),
        ),
        Step::get(A, "mail/folders/", json!([folder()])),
        Step::get(A, "external_accounts/", Value::Null).status(403),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), Value::Null).status(403),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let rows = client
        .list_draft_mailboxes(&owner, generation)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].mailbox_id, ACCOUNT);
    assert_eq!(rows[0].drafts_folder_id, DRAFTS);
    assert_eq!(rows[0].address.as_deref(), Some(FROM));
    assert!(!rows[0].can_send);
    let drafts = client
        .list_drafts(
            &owner,
            generation,
            MessageScope::Mailbox(ACCOUNT),
            NonZeroU32::new(1).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(drafts.drafts[0].id, DRAFT);
    assert!(
        !client
            .can_send_from_draft(&owner, generation, ACCOUNT)
            .await
            .unwrap()
    );
    let rows = client
        .list_draft_mailboxes(&owner, generation)
        .await
        .unwrap();
    assert_eq!(rows[0].mailbox_id, ACCOUNT);
    assert_eq!(rows[0].title, "Черновики");
    assert!(!rows[0].can_send);
    assert!(rows[0].address.is_none());
    assert!(
        !client
            .can_send_from_draft(&owner, generation, ACCOUNT)
            .await
            .unwrap()
    );
    server.verify().await;
}

/// Прерывает процесс после POST и подтверждает его исход через прежний UUID и новый вход.
#[tokio::test]
async fn restores_guarded_send_after_closing_client_and_reopening_storage() {
    let draft = format!("mail/drafts/{DRAFT}");
    let mail = format!("mail/messages/{DRAFT}");
    let (arrived, posted) = oneshot::channel();
    let (resume, released) = oneshot::channel();
    let server = Server::start(vec![
        Step::get(A, &draft, stored(DRAFT, &fields())),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
        reply_source_step(),
        Step::post(A, format!("{draft}/actions/send/invoke"), None, Value::Null)
            .lost()
            .pause(arrived, released),
        Step::get(A, &mail, Value::Null).status(404),
        Step::get(A, &mail, outgoing("failed")),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mail.sqlite3");
    let task = {
        let client = server.client(&fixture);
        let storage = workspace_core::storage::Storage::open(&path).unwrap();
        let owner = owner.clone();
        tokio::spawn(async move {
            client
                .send_draft_guarded(&owner, generation, DRAFT, &fields(), &storage, ACCOUNT)
                .await
        })
    };
    timeout(TIMEOUT, posted).await.unwrap().unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    resume.send(()).unwrap();
    fixture.auth.logout_generation(&owner, generation).unwrap();
    let (owner, current) = server.login(&fixture, A);
    let (other, other_generation) = server.login(&fixture, B);
    let client = server.client(&fixture);
    let storage = workspace_core::storage::Storage::open(&path).unwrap();
    assert_eq!(
        client.list_pending_sends(&owner, generation, &storage),
        Err(MailError::Auth(AuthError::SessionUnavailable))
    );
    assert!(
        client
            .list_pending_sends(&other, other_generation, &storage)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        client
            .list_pending_sends(&owner, current, &storage)
            .unwrap(),
        [workspace_core::mail::PendingMailSend {
            mailbox_id: ACCOUNT,
            draft_id: DRAFT
        }]
    );
    assert_eq!(
        client
            .check_guarded_send(&owner, current, &storage, ACCOUNT, DRAFT)
            .await,
        Err(MailError::UnknownWrite)
    );
    assert!(storage.mail_send_pending(&owner, ACCOUNT, DRAFT).unwrap());
    assert_eq!(
        client
            .check_guarded_send(&owner, current, &storage, ACCOUNT, DRAFT)
            .await,
        Ok(DeliveryStatus::Failed)
    );
    assert!(
        client
            .list_pending_sends(&owner, current, &storage)
            .unwrap()
            .is_empty()
    );
    server.verify().await;
}

/// Отклоняет подготовку и отправку ответа с другого ящика, сохраняя возможность переслать письмо.
#[tokio::test]
async fn replies_require_source_mailbox_but_forward_allows_another_sender() {
    let source = message(FIRST, Some(DISABLED), json!([]));
    let source_path = format!("mail/messages/{FIRST}");
    let server = Server::start(vec![
        Step::get(A, &source_path, source.clone()),
        Step::get(A, "external_accounts/", json!([mailbox("active")])),
        Step::get(A, format!("mail/drafts/{DRAFT}"), stored(DRAFT, &fields())),
        Step::get(A, format!("external_accounts/{ACCOUNT}"), mailbox("active")),
        Step::get(A, &source_path, source),
    ])
    .await;
    let fixture = Fixture::new(|_, _| unreachable!());
    let (owner, generation) = server.login(&fixture, A);
    let client = server.client(&fixture);
    let source = client.get_message(&owner, generation, FIRST).await.unwrap();
    for mode in [ReplyMode::Reply, ReplyMode::ReplyAll] {
        assert_eq!(
            client
                .prepare_reply(&owner, generation, &source, ACCOUNT, mode)
                .await,
            Err(MailError::Forbidden)
        );
    }
    let forward = client
        .prepare_reply(&owner, generation, &source, ACCOUNT, ReplyMode::Forward)
        .await
        .unwrap();
    assert!(forward.reply_to_id.is_none());
    assert_eq!(
        client
            .send_draft(&owner, generation, DRAFT, &fields())
            .await,
        Err(MailError::Forbidden)
    );
    server.verify().await;
}
