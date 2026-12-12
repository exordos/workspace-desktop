//! Даёт стабильные сообщения для стенда баблов. Сначала идут компактные и длинные строки,
//! затем rich text, цитаты, пересылки и реакции; метки отображаются навигацией стенда.

use uuid::Uuid;
use workspace_core::storage::{
    DeliveryStatus, HistoryMessage, HistoryMetadata, HistoryScope, HistoryTime, MessageBody,
    MessageReaction, OutboxEntry, PreparedSend, PreparedSendBody,
};

const INCOMING: Uuid = Uuid::from_u128(901);
const OWN: Uuid = Uuid::from_u128(900);

/// Показывает адрес каждого случая, чтобы stand мог переходить к нему по ID.
pub(super) const CASE_IDS: &[(&str, u128)] = &[
    ("text-short-in", 0x10000000_0000_4000_8000_000000000100),
    ("text-short-out", 0x10000000_0000_4000_8000_000000000101),
    (
        "text-long-soft-wrap",
        0x10000000_0000_4000_8000_000000000102,
    ),
    ("text-hard-breaks", 0x10000000_0000_4000_8000_000000000103),
    ("text-rich", 0x10000000_0000_4000_8000_000000000104),
    ("text-long-url", 0x10000000_0000_4000_8000_000000000105),
    ("text-code-block", 0x10000000_0000_4000_8000_000000000106),
    ("quote-tail", 0x10000000_0000_4000_8000_000000000107),
    ("forward-tail", 0x10000000_0000_4000_8000_000000000108),
    (
        "reactions-footer-narrow",
        0x10000000_0000_4000_8000_000000000109,
    ),
    ("reactions-many", 0x10000000_0000_4000_8000_00000000010a),
    ("image-only", 0x10000000_0000_4000_8000_00000000010b),
    ("image-caption", 0x10000000_0000_4000_8000_00000000010c),
    ("image-file-mix", 0x10000000_0000_4000_8000_00000000010d),
    ("video-caption", 0x10000000_0000_4000_8000_00000000010e),
    ("image-album", 0x10000000_0000_4000_8000_00000000010f),
    ("text-atomic-latin", 0x10000000_0000_4000_8000_000000000110),
    (
        "text-atomic-cyrillic",
        0x10000000_0000_4000_8000_000000000111,
    ),
    ("text-atomic-cjk", 0x10000000_0000_4000_8000_000000000112),
    (
        "text-atomic-emoji-zwj",
        0x10000000_0000_4000_8000_000000000113,
    ),
    ("group-in-first", 0x10000000_0000_4000_8000_000000000114),
    ("group-in-middle", 0x10000000_0000_4000_8000_000000000115),
    ("group-in-last", 0x10000000_0000_4000_8000_000000000116),
    ("text-one-out-none", 0x10000000_0000_4000_8000_00000000011a),
    ("text-one-in-none", 0x10000000_0000_4000_8000_000000000117),
    ("text-one-out-one", 0x10000000_0000_4000_8000_00000000011b),
    ("text-one-in-one", 0x10000000_0000_4000_8000_000000000118),
    ("text-one-out-many", 0x10000000_0000_4000_8000_00000000011c),
    ("text-one-in-many", 0x10000000_0000_4000_8000_000000000119),
    ("text-two-out-none", 0x10000000_0000_4000_8000_000000000120),
    ("text-two-in-none", 0x10000000_0000_4000_8000_00000000011d),
    ("text-two-out-one", 0x10000000_0000_4000_8000_000000000121),
    ("text-two-in-one", 0x10000000_0000_4000_8000_00000000011e),
    ("text-two-out-many", 0x10000000_0000_4000_8000_000000000122),
    ("text-two-in-many", 0x10000000_0000_4000_8000_00000000011f),
    ("text-many-out-none", 0x10000000_0000_4000_8000_000000000126),
    ("text-many-in-none", 0x10000000_0000_4000_8000_000000000123),
    ("text-many-out-one", 0x10000000_0000_4000_8000_000000000127),
    ("text-many-in-one", 0x10000000_0000_4000_8000_000000000124),
    ("text-many-out-many", 0x10000000_0000_4000_8000_000000000128),
    ("text-many-in-many", 0x10000000_0000_4000_8000_000000000125),
    (
        "image-file-reactions",
        0x10000000_0000_4000_8000_000000000129,
    ),
    (
        "quote-image-file-reactions",
        0x10000000_0000_4000_8000_00000000012a,
    ),
    ("quote-without-tail", 0x10000000_0000_4000_8000_00000000012b),
    (
        "quote-unavailable-source",
        0x10000000_0000_4000_8000_00000000012c,
    ),
    ("file-only", 0x10000000_0000_4000_8000_00000000012d),
    ("author-change", 0x10000000_0000_4000_8000_00000000012e),
    ("day-change", 0x10000000_0000_4000_8000_00000000012f),
    ("outbox-waiting", 0x10000000_0000_4000_8000_000000000130),
    ("outbox-unknown", 0x10000000_0000_4000_8000_000000000131),
    ("outbox-rejected", 0x10000000_0000_4000_8000_000000000132),
    (
        "call-public-invitation",
        0x10000000_0000_4000_8000_000000000133,
    ),
    (
        "sticker-unavailable",
        0x10000000_0000_4000_8000_000000000134,
    ),
    ("audio-file", 0x10000000_0000_4000_8000_000000000135),
    (
        "image-only-reactions",
        0x10000000_0000_4000_8000_000000000136,
    ),
    (
        "image-album-reactions",
        0x10000000_0000_4000_8000_000000000137,
    ),
    (
        "quote-only-reactions",
        0x10000000_0000_4000_8000_000000000138,
    ),
    (
        "image-caption-reactions",
        0x10000000_0000_4000_8000_000000000139,
    ),
];

/// Собирает историю стенда в стабильном порядке с ID, пригодными для поиска в UI.
pub(super) fn messages() -> Vec<HistoryMessage> {
    let scope = HistoryScope {
        stream_id: Uuid::from_u128(0x10000000_0000_4000_8000_000000000005),
        topic_id: Some(Uuid::from_u128(2002)),
    };
    CASE_IDS
        .iter()
        .filter(|(case, _)| !case.starts_with("outbox-"))
        .map(|(case, raw_id)| {
            let case = *case;
            let id = Uuid::from_u128(*raw_id);
            let (mut author, body) = case_body(case);
            // Каждое независимое входящее испытание получает свой авторский UUID; три
            // group-in-* специально сохраняют одного автора для проверки формы группы.
            if author != OWN && !case.starts_with("group-in-") {
                author = Uuid::from_u128(*raw_id + 0x1000);
            }
            let reactions = match case {
                "reactions-footer-narrow" => vec![MessageReaction {
                    emoji: "👍".into(),
                    count: 12,
                    users: None,
                    is_own: true,
                }],
                "reactions-many"
                | "image-file-reactions"
                | "quote-image-file-reactions"
                | "image-only-reactions"
                | "image-album-reactions"
                | "quote-only-reactions"
                | "image-caption-reactions"
                | "text-one-in-many"
                | "text-one-out-many"
                | "text-two-in-many"
                | "text-two-out-many"
                | "text-many-in-many"
                | "text-many-out-many" => ["👍", "😂", "😮", "😢", "👏", "🔥", "🎉", "🚀"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, emoji)| MessageReaction {
                        emoji: emoji.into(),
                        count: (index + 2) as u32,
                        users: None,
                        is_own: index == 0,
                    })
                    .collect(),
                "text-one-in-one" | "text-one-out-one" | "text-two-in-one" | "text-two-out-one"
                | "text-many-in-one" | "text-many-out-one" => {
                    vec![MessageReaction {
                        emoji: "👍".into(),
                        count: 1,
                        users: None,
                        is_own: false,
                    }]
                }
                _ => Vec::new(),
            };
            HistoryMessage {
                id,
                stream_id: scope.stream_id,
                topic_id: scope.topic_id.expect("стенд задаёт тему"),
                body: MessageBody::Markdown(body),
                metadata: HistoryMetadata {
                    author_id: Some(author),
                    created_at: HistoryTime::parse(if case == "day-change" {
                        "2026-12-13T00:01:00Z"
                    } else {
                        "2026-12-12T10:00:00Z"
                    })
                    .expect("время fixture задано корректно"),
                    updated_at: (case == "reactions-footer-narrow")
                        .then(|| HistoryTime::parse("2026-12-12T10:05:00Z"))
                        .flatten(),
                    native_source: Some(true),
                },
                reactions,
                starred: None,
                read: Some(true),
            }
        })
        .collect()
}

/// Собирает реальные строки очереди с тремя исходами доставки для viewport.
pub(super) fn outbox() -> Vec<OutboxEntry> {
    let statuses = [
        ("outbox-waiting", DeliveryStatus::Waiting),
        ("outbox-unknown", DeliveryStatus::Unknown),
        ("outbox-rejected", DeliveryStatus::Rejected(Some(503))),
    ];
    statuses
        .into_iter()
        .map(|(case, status)| {
            let id = Uuid::from_u128(
                CASE_IDS
                    .iter()
                    .find_map(|(name, id)| (*name == case).then_some(*id))
                    .expect("outbox ID объявлен в навигации стенда"),
            );
            OutboxEntry {
                snapshot: PreparedSend {
                    canonical_id: Uuid::from_u128(id.as_u128() + 0x1000),
                    public_id: id,
                    stream_id: Uuid::from_u128(0x10000000_0000_4000_8000_000000000005),
                    topic_id: Uuid::from_u128(2002),
                    body: PreparedSendBody::Markdown(format!(
                        "{}: исходящее сообщение со статусом в очереди.",
                        case.strip_prefix("outbox-").unwrap_or(case)
                    )),
                },
                status,
            }
        })
        .collect()
}

/// Даёт содержимое и направление строки по её метке стенда.
fn case_body(case: &str) -> (Uuid, String) {
    let (author, body) = match case {
        "text-short-in" => (INCOMING, "Короткое входящее сообщение.".into()),
        "text-short-out" => (OWN, "Короткое исходящее сообщение.".into()),
        "text-long-soft-wrap" => (
            INCOMING,
            "Длинный текст переносится по доступной ширине строки без жёстких переводов строк. ".repeat(12),
        ),
        "text-hard-breaks" => (
            OWN,
            "Первая строка с явным переносом.\nВторая строка остаётся отдельной.\nТретья строка завершает пример.".into(),
        ),
        "text-rich" => (
            INCOMING,
            "**Жирный текст**, *курсив*, [ссылка](https://example.invalid/path) и `код` в одном абзаце.".into(),
        ),
        "text-long-url" => (
            OWN,
            "https://example.invalid/a/very/long/path/that/keeps/going/without/whitespace/and/should/stay/inside/the/message/bubble?with=query&and=parameters".into(),
        ),
        "text-code-block" => (
            INCOMING,
            "~~~rust\nlet a = \"широкая строка внутри fenced блока\";\nlet b = a.repeat(12);\n~~~".into(),
        ),
        "quote-tail" => (
            OWN,
            format!(
                "[Цитируемое сообщение](urn:quote:{})\n\nТекст после цитаты должен получить время в конце абзаца.",
                Uuid::from_u128(0x10000000_0000_4000_8000_000000000104)
            ),
        ),
        "forward-tail" => (
            INCOMING,
            format!(
                "[Пересланное сообщение](urn:forward:{}?snapshot=U2VjcmV0)\n\nПояснение после пересылки переносится вместе с баблом.",
                Uuid::from_u128(0x10000000_0000_4000_8000_000000000104)
            ),
        ),
        "reactions-footer-narrow" => (
            OWN,
            "Узкий текст с реакциями должен оставить время и статус в нижнем ряду.".into(),
        ),
        "reactions-many" => (
            INCOMING,
            "Много реакций переносятся внизу, не сдвигая текст.".into(),
        ),
        "image-only" => (
            INCOMING,
            "![Пейзаж](urn:image:00000000-0000-4000-8000-000000000201?content_type=image%2Fpng&w=800&h=600)".into(),
        ),
        "image-caption" => (
            OWN,
            "![Портрет](urn:image:00000000-0000-4000-8000-000000000202?content_type=image%2Fpng&w=480&h=960)\n\nПодпись под вертикальным снимком.".into(),
        ),
        "image-file-mix" => (
            INCOMING,
            "![Кадр](urn:image:00000000-0000-4000-8000-000000000203?content_type=image%2Fpng&w=900&h=600)\n\n[План.pdf](urn:file:00000000-0000-4000-8000-000000000204?name=plan.pdf&content_type=application%2Fpdf)".into(),
        ),
        "video-caption" => (
            OWN,
            "[Клип](urn:file:00000000-0000-4000-8000-000000000205?name=clip.mp4&content_type=video%2Fmp4&w=1280&h=720)\n\nПодпись к видео.".into(),
        ),
        "image-album" => (
            INCOMING,
            "![Первый кадр](urn:image:00000000-0000-4000-8000-000000000206?content_type=image%2Fpng&w=800&h=600) ![Второй кадр](urn:image:00000000-0000-4000-8000-000000000207?content_type=image%2Fpng&w=600&h=800) ![Третий кадр](urn:image:00000000-0000-4000-8000-000000000208?content_type=image%2Fpng&w=800&h=600)\n\nПодпись к альбому.".into(),
        ),
        "text-atomic-latin" => (INCOMING, "Supercalifragilisticexpialidocious".into()),
        "text-atomic-cyrillic" => (OWN, "Сверхдлинноесловобезпробелов".into()),
        "text-atomic-cjk" => (INCOMING, "这是没有空格的连续中文文字用于检查换行".into()),
        "text-atomic-emoji-zwj" => (OWN, "👩‍👩‍👧‍👦👩‍🚀🧑‍💻".into()),
        "group-in-first" => (INCOMING, "Первое сообщение группы.".into()),
        "group-in-middle" => (INCOMING, "Второе сообщение группы.".into()),
        "group-in-last" => (INCOMING, "Третье сообщение группы.".into()),
        name if name.starts_with("text-") => matrix_text(name),
        "image-file-reactions" => (
            OWN,
            "![Фото](urn:image:00000000-0000-4000-8000-00000000020a?content_type=image%2Fpng&w=800&h=600)\n\n[Файл.pdf](urn:file:00000000-0000-4000-8000-00000000020b?name=file.pdf&content_type=application%2Fpdf)".into(),
        ),
        "quote-image-file-reactions" => (
            OWN,
            format!(
                "[Автор](urn:quote:{}?text=%D0%96%D0%B8%D1%80%D0%BD%D1%8B%D0%B9%20%D1%82%D0%B5%D0%BA%D1%81%D1%82)\n\n![Фото](urn:image:00000000-0000-4000-8000-00000000020c?content_type=image%2Fpng&w=800&h=600)\n\n[Файл.pdf](urn:file:00000000-0000-4000-8000-00000000020d?name=file.pdf&content_type=application%2Fpdf)\n\nКомментарий после цитаты, фото и файла.",
                Uuid::from_u128(0x10000000_0000_4000_8000_000000000104)
            ),
        ),
        "quote-without-tail" => (
            INCOMING,
            format!(
                "[Автор](urn:quote:{})",
                Uuid::from_u128(0x10000000_0000_4000_8000_000000000104)
            ),
        ),
        "quote-unavailable-source" => (
            INCOMING,
            "[Автор](urn:quote:00000000-0000-4000-8000-00000000ffff)".into(),
        ),
        "file-only" => (
            OWN,
            "[Инструкция.pdf](urn:file:00000000-0000-4000-8000-00000000020e?name=guide.pdf&content_type=application%2Fpdf)".into(),
        ),
        "author-change" => (INCOMING, "Новое сообщение от другого автора.".into()),
        "day-change" => (OWN, "Сообщение после смены дня.".into()),
        "call-public-invitation" => (
            INCOMING,
            "Подключиться: https://meet.jit.si/workspace-fixture-room".into(),
        ),
        "sticker-unavailable" => (
            OWN,
            "![sticker](urn:sticker:00000000-0000-4000-8000-000000000209)".into(),
        ),
        "audio-file" => (
            INCOMING,
            "[Запись.mp3](urn:file:00000000-0000-4000-8000-00000000020f?name=recording.mp3&content_type=audio%2Fmpeg)".into(),
        ),
        "image-only-reactions" => (
            OWN,
            "![Фото](urn:image:00000000-0000-4000-8000-000000000201?content_type=image%2Fpng&w=800&h=600)".into(),
        ),
        "image-album-reactions" => (
            INCOMING,
            "![Первый кадр](urn:image:00000000-0000-4000-8000-000000000206?content_type=image%2Fpng&w=800&h=600) ![Второй кадр](urn:image:00000000-0000-4000-8000-000000000207?content_type=image%2Fpng&w=600&h=800) ![Третий кадр](urn:image:00000000-0000-4000-8000-000000000208?content_type=image%2Fpng&w=800&h=600)\n\nПодпись к альбому с реакциями.".into(),
        ),
        "quote-only-reactions" => (
            OWN,
            format!(
                "[Автор](urn:quote:{}?text=%D0%96%D0%B8%D1%80%D0%BD%D1%8B%D0%B9%20%D1%82%D0%B5%D0%BA%D1%81%D1%82)",
                Uuid::from_u128(0x10000000_0000_4000_8000_000000000104)
            ),
        ),
        "image-caption-reactions" => (
            OWN,
            "![Портрет](urn:image:00000000-0000-4000-8000-000000000202?content_type=image%2Fpng&w=480&h=960)\n\nДлинная подпись к фотографии должна оставаться читаемой, а восемь реакций — занимать отдельные строки без перекрытия времени.".into(),
        ),
        _ => unreachable!("ID fixture должен быть объявлен в CASE_IDS"),
    };
    (author, body)
}

/// Собирает систематический текстовый случай по числу строк и стороне.
fn matrix_text(name: &str) -> (Uuid, String) {
    let own = name.contains("-out-");
    let lines = if name.starts_with("text-one-") {
        1
    } else if name.starts_with("text-two-") {
        2
    } else {
        5
    };
    let body = (0..lines)
        .map(|line| {
            format!(
                "Строка {} содержит достаточно слов для переноса в узком пузыре",
                line + 1
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (if own { OWN } else { INCOMING }, body)
}
