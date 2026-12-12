//! Проверяет, какие обновления значка Windows получит при изменении состояния кнопки.

use super::{BadgeState, TaskbarBadge, TaskbarState};

/// Имитирует успешную отправку текущего запроса и возвращает проверяемый значок.
fn apply_pending(state: &mut TaskbarState) -> TaskbarBadge {
    let badge = state
        .pending()
        .expect("ожидалось обновление значка")
        .clone();
    state.mark_applied(badge.clone());
    badge
}

#[test]
/// До создания кнопки запросы не отправляются, после него нужен только последний значок.
fn button_readiness_releases_only_latest_request() {
    let mut state = TaskbarState::default();
    state.set(BadgeState::Count(7), "7 непрочитанных");
    state.set(BadgeState::Dot, "Непрочитанное в другой организации");
    assert_eq!(state.pending(), None);

    state.button_created();
    assert_eq!(
        apply_pending(&mut state),
        TaskbarBadge {
            state: BadgeState::Dot,
            description: "Непрочитанное в другой организации".into(),
        }
    );
    assert_eq!(state.pending(), None);
}

#[test]
/// Повтор успешно применённого запроса пропускается, смена языка обновляет описание.
fn deduplicates_successful_badge_and_description() {
    let mut state = TaskbarState::default();
    state.button_created();
    state.set(BadgeState::Count(105), "105 непрочитанных");
    apply_pending(&mut state);

    state.set(BadgeState::Count(105), "105 непрочитанных");
    assert_eq!(state.pending(), None);

    state.set(BadgeState::Count(105), "105 unread");
    let badge = apply_pending(&mut state);
    assert_eq!(badge.state, BadgeState::Count(105));
    assert_eq!(badge.description, "105 unread");
}

#[test]
/// При сбое Windows запрос остаётся доступен, пока его не применят успешно.
fn retries_badge_after_failed_update() {
    let mut state = TaskbarState::default();
    state.button_created();
    state.set(BadgeState::Count(8), "8 unread");
    // Ошибка Windows оставляет запрос без отметки об успешной отправке.
    let first_attempt = state.pending().cloned();
    assert!(first_attempt.is_some());
    state.set(BadgeState::Count(8), "8 unread");

    assert_eq!(state.pending().cloned(), first_attempt);
    apply_pending(&mut state);
    assert_eq!(state.pending(), None);
}

#[test]
/// При пересоздании кнопки Explorer ждёт повторной установки последнего значка.
fn explorer_restart_reapplies_unchanged_badge() {
    let mut state = TaskbarState::default();
    state.button_created();
    state.set(BadgeState::Count(12), "12 unread");
    let badge = apply_pending(&mut state);
    assert_eq!(state.pending(), None);

    state.button_created();
    assert_eq!(state.pending(), Some(&badge));
    apply_pending(&mut state);
    assert_eq!(state.pending(), None);
}

#[test]
/// Нулевой счётчик снимает значок и описание, повторное снятие пропускается.
fn clears_badge_and_description_once() {
    let mut state = TaskbarState::default();
    state.button_created();
    state.set(BadgeState::Dot, "Unread in another organization");
    apply_pending(&mut state);

    state.set(BadgeState::Count(0), "0 unread");
    assert_eq!(apply_pending(&mut state), TaskbarBadge::default());
    state.set(BadgeState::Hidden, "Ignored");
    assert_eq!(state.pending(), None);
}

#[test]
/// После отключения кнопки новые запросы ждут её повторного создания.
fn detached_button_drops_readiness_and_keeps_latest_badge() {
    let mut state = TaskbarState::default();
    state.button_created();
    state.set(BadgeState::Count(2), "2 unread");
    apply_pending(&mut state);

    state.button_removed();
    state.set(BadgeState::Dot, "Unread in another organization");
    assert_eq!(state.pending(), None);

    state.button_created();
    assert_eq!(apply_pending(&mut state).state, BadgeState::Dot);
}
