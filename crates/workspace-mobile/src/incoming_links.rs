//! Разрешает входящую ссылку iOS для подтверждённого проекта.
//! Правила адреса принадлежат парсеру ссылок Messenger в общем ядре.

use workspace_core::{
    auth::Auth,
    context::{OwnerContext, SessionGeneration},
    messenger::references::parse_workspace_conversation_link,
};

use crate::session::SessionError;

/// Точные ключи темы для поиска в подтверждённом каталоге мобильной оболочки.
#[derive(uniffi::Record, Debug, PartialEq, Eq)]
pub struct MobileWorkspaceTopicLink {
    pub stream_id: String, // UUID канала.
    pub topic_id: String,  // UUID темы в этом канале.
}

/// Проверяет срок жизни входа и разбирает только системные ссылки на темы.
pub(crate) fn resolve_workspace_topic_link(
    auth: &Auth,
    owner: &OwnerContext,
    generation: SessionGeneration,
    url: &str,
) -> Result<Option<MobileWorkspaceTopicLink>, SessionError> {
    Ok(auth.with_confirmed_generation(owner, generation, || {
        let (scheme, _) = url.split_once(':')?;
        if !scheme.eq_ignore_ascii_case("ew") {
            return None;
        }
        let (stream_id, topic_id) = parse_workspace_conversation_link(url, owner)?;
        Some(MobileWorkspaceTopicLink {
            stream_id: stream_id.to_string(),
            topic_id: topic_id?.to_string(),
        })
    })?)
}

#[cfg(test)]
mod tests {
    use crate::{
        MobileAuth,
        session::tests::{auth, sign_in},
    };

    use super::*;

    const STREAM: &str = "00000000-0000-0000-0000-000000000001";
    const TOPIC: &str = "00000000-0000-0000-0000-000000000002";

    /// Возвращает точную тему только для адреса выбранного проекта.
    #[test]
    fn resolves_only_exact_custom_topic_links() {
        let auth = auth();
        let owner = sign_in(&auth, "member");
        let generation = auth.snapshot()[0].generation.0;
        let mobile = MobileAuth::with_auth(auth);
        let path = format!("/org/demo.example/project/project/stream/{STREAM}");
        let url = format!("ew://open{path}/topic/{TOPIC}");
        let resolve = |url: String| {
            mobile.resolve_workspace_topic_link(owner.clone().into(), generation, url)
        };

        assert_eq!(
            resolve(url.clone()).unwrap(),
            Some(MobileWorkspaceTopicLink {
                stream_id: STREAM.into(),
                topic_id: TOPIC.into(),
            }),
        );
        for invalid in [
            "ew://open".into(),
            format!("ew://open{path}"),
            format!("ew://open{path}/topic/invalid"),
            format!("ew://open{path}/topic/{TOPIC}/extra"),
            format!("https://demo.example{path}/topic/{TOPIC}"),
            url.replace("demo.example", "foreign.example"),
            url.replace("/project/project", "/project/foreign"),
            url.replace("ew://open", "ew://user@open"),
        ] {
            assert_eq!(resolve(invalid).unwrap(), None);
        }
    }

    /// Отклоняет подмену владельца, устаревшее поколение и выход.
    #[test]
    fn requires_confirmed_owner_and_generation() {
        let auth = auth();
        let owner = sign_in(&auth, "member");
        let generation = auth.snapshot()[0].generation.0;
        let mobile = MobileAuth::with_auth(auth.clone());
        let url =
            format!("ew://open/org/demo.example/project/project/stream/{STREAM}/topic/{TOPIC}");
        let resolve = |owner: OwnerContext, generation| {
            mobile.resolve_workspace_topic_link(owner.into(), generation, url.clone())
        };

        let mut forged = owner.clone();
        forged.user_id = "another-user".into();
        assert_eq!(
            resolve(forged, generation),
            Err(SessionError::SessionUnavailable)
        );
        assert_eq!(
            resolve(owner.clone(), generation + 1),
            Err(SessionError::SessionUnavailable)
        );

        auth.logout(&owner.account_id).unwrap();
        assert_eq!(
            resolve(owner.clone(), generation),
            Err(SessionError::SessionUnavailable)
        );
        mobile.close();
        assert_eq!(resolve(owner, generation), Err(SessionError::Closed));
    }
}
