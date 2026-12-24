//! Выбирает состояние системного индикатора из текущих входов и их счётчиков.
//! Ниже описаны приоритет источников и проверки переключения, фоновых входов и старых данных.

use workspace_core::auth::SessionStatus;

use super::{AccountSession, AccountSnapshot};
use crate::platform::dock_badge::BadgeState;

/// Выбирает число для выбранного входа или признак непрочитанного в другой организации.
pub(super) fn badge_state(
    active: Option<&AccountSession>,
    accounts: &[AccountSnapshot],
    mail_unread: impl Fn(&AccountSession) -> Option<u64>,
    calendar_unread: impl Fn(&AccountSession) -> Option<u64>,
) -> BadgeState {
    let Some(active) = active else {
        return BadgeState::Hidden;
    };
    let mut current_accounts = accounts
        .iter()
        .filter(|account| account.status == SessionStatus::Active);
    let unread_count = |account: &AccountSnapshot| {
        let session = &account.session;
        positive(account.unread.map(u64::from))
            .or_else(|| positive(mail_unread(session)))
            .or_else(|| positive(calendar_unread(session)))
    };

    // Снимок и сводки должны принадлежать тому же входу, включая номер поколения.
    if let Some(count) = current_accounts
        .clone()
        .find(|account| account.session == *active)
        .and_then(&unread_count)
    {
        return BadgeState::Count(count);
    }

    if current_accounts.any(|account| {
        let owner = &account.session.owner;
        (owner.server != active.owner.server
            || owner.organization_id != active.owner.organization_id)
            && unread_count(account).is_some()
    }) {
        return BadgeState::Dot;
    }
    BadgeState::Hidden
}

/// Пропускает известный ноль и значение, которого пока нет.
fn positive(count: Option<u64>) -> Option<u64> {
    count.filter(|count| *count > 0)
}

#[cfg(test)]
mod tests {
    use workspace_core::context::{AccountId, OwnerContext, SessionGeneration};

    use super::*;

    /// Готовит действующий вход с заданным счётчиком мессенджера.
    fn account(name: &str, organization: &str, unread: Option<u32>) -> AccountSnapshot {
        AccountSnapshot {
            session: AccountSession {
                owner: OwnerContext {
                    account_id: AccountId(name.to_owned()),
                    server: "https://workspace.test".to_owned(),
                    organization_id: organization.to_owned(),
                    project_id: format!("project-{name}"),
                    user_id: format!("user-{name}"),
                },
                generation: SessionGeneration(2),
            },
            login: None,
            status: SessionStatus::Active,
            unread,
        }
    }

    /// Проверяет приоритет источников при неизвестном значении и после обнуления.
    #[test]
    fn first_positive_count_wins() {
        let cases = [
            (Some(7), Some(3), Some(9), BadgeState::Count(7)),
            (Some(0), Some(3), Some(9), BadgeState::Count(3)),
            (None, Some(u64::MAX), None, BadgeState::Count(u64::MAX)),
            (Some(0), Some(0), Some(9), BadgeState::Count(9)),
            (None, None, Some(0), BadgeState::Hidden),
            (Some(0), None, None, BadgeState::Hidden),
        ];
        for (messenger, mail, calendar, expected) in cases {
            let active = account("a", "org-a", messenger);
            assert_eq!(
                badge_state(
                    Some(&active.session),
                    std::slice::from_ref(&active),
                    |_| mail,
                    |_| calendar,
                ),
                expected,
                "мессенджер {messenger:?}, почта {mail:?}, календарь {calendar:?}",
            );
        }
    }

    /// Проверяет передачу числа новому владельцу и точку для фоновых источников.
    #[test]
    fn follows_selection_and_reduces_background_unread_to_dot() {
        let a = account("a", "org-a", Some(7));
        let b = account("b", "org-b", None);
        let mut b_with_messenger = b.clone();
        b_with_messenger.unread = Some(8);
        let accounts = [a.clone(), b.clone()];
        let accounts_with_messenger = [a.clone(), b_with_messenger];
        let cases = [
            (
                Some(&a.session),
                accounts.as_slice(),
                Some(4),
                BadgeState::Count(7),
            ),
            (
                Some(&b.session),
                accounts.as_slice(),
                Some(4),
                BadgeState::Count(4),
            ),
            (
                Some(&b.session),
                accounts_with_messenger.as_slice(),
                Some(4),
                BadgeState::Count(8),
            ),
            (Some(&b.session), accounts.as_slice(), None, BadgeState::Dot),
            (
                Some(&b.session),
                std::slice::from_ref(&b),
                None,
                BadgeState::Hidden,
            ),
            (None, accounts.as_slice(), Some(4), BadgeState::Hidden),
        ];
        for (active, accounts, b_mail, expected) in cases {
            assert_eq!(
                badge_state(
                    active,
                    accounts,
                    |session| if *session == b.session { b_mail } else { None },
                    |_| None,
                ),
                expected,
                "выбранный вход {active:?}, почта во втором входе {b_mail:?}",
            );
        }
    }

    /// Сравнивает сервер и организацию и отсеивает входы без доступа.
    #[test]
    fn background_dot_requires_another_live_organization() {
        let a = account("a", "org", Some(0));
        let b = account("b", "org", None);
        let cases = [
            (
                "https://workspace.test",
                "org",
                SessionStatus::Active,
                Some(5),
                BadgeState::Hidden,
            ),
            (
                "https://workspace.test",
                "other",
                SessionStatus::Active,
                Some(5),
                BadgeState::Dot,
            ),
            (
                "https://another.test",
                "org",
                SessionStatus::Active,
                Some(5),
                BadgeState::Dot,
            ),
            (
                "https://another.test",
                "org",
                SessionStatus::Active,
                Some(0),
                BadgeState::Hidden,
            ),
            (
                "https://another.test",
                "org",
                SessionStatus::SigningOut,
                Some(5),
                BadgeState::Hidden,
            ),
            (
                "https://another.test",
                "org",
                SessionStatus::TemporarilyUnavailable,
                Some(5),
                BadgeState::Hidden,
            ),
        ];
        for (server, organization, status, b_mail, expected) in cases {
            let mut background = b.clone();
            background.session.owner.server = server.to_owned();
            background.session.owner.organization_id = organization.to_owned();
            background.status = status;
            assert_eq!(
                badge_state(
                    Some(&a.session),
                    &[a.clone(), background],
                    |session| if session.owner.account_id == b.session.owner.account_id {
                        b_mail
                    } else {
                        None
                    },
                    |_| None,
                ),
                expected,
                "сервер {server}, организация {organization}, состояние {status:?}, почта {b_mail:?}",
            );
        }
    }

    /// Проверяет, что при новом входе поздняя сводка старого входа не видна в индикаторе.
    #[test]
    fn ignores_counts_from_an_old_generation() {
        let a = account("a", "org-a", None);
        let b = account("b", "org-b", None);
        let mut old_a = a.clone();
        old_a.session.generation = SessionGeneration(1);
        old_a.unread = Some(7);
        let mut old_b = b.clone();
        old_b.session.generation = SessionGeneration(1);
        old_b.unread = Some(8);
        let fresh = [a.clone(), b.clone()];
        let old_active = [old_a.clone(), b.clone()];
        let cases = [
            (Some(&a.session), fresh.as_slice()),
            (Some(&old_a.session), fresh.as_slice()),
            (Some(&a.session), old_active.as_slice()),
        ];
        for (active, accounts) in cases {
            assert_eq!(
                badge_state(
                    active,
                    accounts,
                    |session| {
                        if *session == old_a.session || *session == old_b.session {
                            Some(4)
                        } else {
                            None
                        }
                    },
                    |_| None,
                ),
                BadgeState::Hidden,
                "выбранный вход {active:?}, текущие снимки {accounts:?}",
            );
        }
    }
}
