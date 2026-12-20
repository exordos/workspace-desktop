//! Разбирает ограниченные системные ссылки `ew://` в типизированные цели.
//! Сначала проверяются URL-границы, затем допустимый маршрут и UUID каналов.

use uuid::Uuid;

use super::contracts::DeepLinkTarget;

/// Разбирает только прямые ссылки на канал или тему; query и fragment не меняют цель.
pub(super) fn parse(value: &str) -> Option<DeepLinkTarget> {
    if value
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
        || value.contains('\\')
        || ["%2f", "%5c", "%00", "%0a", "%0d"]
            .iter()
            .any(|encoded| value.to_ascii_lowercase().contains(encoded))
    {
        return None;
    }
    let path = value.strip_prefix("ew://open/")?;
    let path_end = path.find(['?', '#']).unwrap_or(path.len());
    let path = &path[..path_end];
    let parts = path.split('/').collect::<Vec<_>>();
    if !parts.iter().all(|part| valid_segment(part)) {
        return None;
    }
    let (organization_id, project_id, stream_id, topic_id) = match parts.as_slice() {
        ["org", organization, "project", project, "stream", stream] => {
            (organization, project, stream, None)
        }
        [
            "org",
            organization,
            "project",
            project,
            "stream",
            stream,
            "topic",
            topic,
        ] => (organization, project, stream, Some(*topic)),
        _ => return None,
    };
    Some(DeepLinkTarget {
        organization_id: (*organization_id).to_owned(),
        project_id: (*project_id).to_owned(),
        stream_id: parse_uuid(stream_id)?,
        topic_id: match topic_id {
            Some(topic) => Some(parse_uuid(topic)?),
            None => None,
        },
    })
}

/// Оставляет в сегментах только явные ASCII-идентификаторы без URL-разделителей.
fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Принимает только UUID в стандартной записи из 36 символов.
fn parse_uuid(value: &str) -> Option<Uuid> {
    (value.len() == 36)
        .then(|| Uuid::parse_str(value).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Распознаёт обе разрешённые формы маршрута.
    #[test]
    fn parses_stream_and_topic_links() {
        let stream =
            parse("ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001")
                .unwrap();
        assert_eq!(stream.organization_id, "acme");
        assert_eq!(stream.project_id, "main");
        assert_eq!(stream.stream_id, Uuid::from_u128(1));
        assert_eq!(stream.topic_id, None);
        assert!(parse("ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001?source=external#latest").is_some());

        let topic = parse("ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001/topic/00000000-0000-0000-0000-000000000002").unwrap();
        assert_eq!(topic.topic_id, Some(Uuid::from_u128(2)));
    }

    /// Отклоняет неподдерживаемые URL-формы до передачи цели оболочке.
    #[test]
    fn rejects_malformed_or_unsupported_links() {
        for value in [
            "https://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001",
            "ew://other/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001",
            "ew://user@open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001",
            "ew://open:42/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001",
            "ew://open/org/acme/project/main/stream/not-a-uuid",
            "ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001/extra",
            "ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001/topic/not-a-uuid",
            "ew://open/org/acme/project/main/stream/00000000-0000-0000-0000-000000000001%2fextra",
            "ew://open/org/acme/project/main%2fother/stream/00000000-0000-0000-0000-000000000001",
            "ew://open/org//project/main/stream/00000000-0000-0000-0000-000000000001",
        ] {
            assert!(parse(value).is_none(), "unexpectedly accepted {value}");
        }
    }
}
