//! Проверяет срок показа тоста на управляемых часах GPUI.

use std::time::Duration;

use gpui::{AppContext, Entity, TestAppContext};

use super::{Toast, ToastHost, ToastPosition};

/// Показывает тост через общий хост и даёт таймеру запуститься.
fn show_toast(host: &Entity<ToastHost>, cx: &mut TestAppContext, toast: Toast) {
    cx.update(|app| host.update(app, |host, cx| host.show(toast, cx)));
    cx.run_until_parked();
}

/// Читает текст активного тоста или None после его закрытия.
fn active_message(host: &Entity<ToastHost>, cx: &TestAppContext) -> Option<String> {
    cx.read(|app| {
        host.read(app)
            .visible
            .first()
            .map(|entry| entry.toast.message.to_string())
    })
}

/// Старый срок не закрывает заменённый тост, а новый истекает в свой срок.
#[gpui::test]
fn replacement_toast_keeps_its_own_timeout(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let host = cx.update(|app| app.new(ToastHost::new));

    show_toast(
        &host,
        cx,
        Toast::new("Старое сообщение", ToastPosition::TopLeft)
            .with_duration(Duration::from_millis(100))
            .with_key(super::NotificationKey::Example(1)),
    );
    assert_eq!(
        active_message(&host, cx).as_deref(),
        Some("Старое сообщение")
    );

    clock.advance_clock(Duration::from_millis(50));
    show_toast(
        &host,
        cx,
        Toast::new("Новое сообщение", ToastPosition::BottomRight)
            .with_duration(Duration::from_millis(100))
            .with_key(super::NotificationKey::Example(1)),
    );

    clock.advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(
        active_message(&host, cx).as_deref(),
        Some("Новое сообщение")
    );
    clock.advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(active_message(&host, cx), None);
}

/// Очередь ограничена, а снятие ключа не закрывает соседнюю карточку.
#[gpui::test]
fn queue_and_keyed_dismissal(cx: &mut TestAppContext) {
    let host = cx.update(|app| app.new(ToastHost::new));
    for key in 0..7 {
        show_toast(
            &host,
            cx,
            Toast::new(format!("Сообщение {key}"), ToastPosition::BottomRight)
                .with_key(super::NotificationKey::Example(key)),
        );
    }
    cx.read(|app| {
        let state = host.read(app);
        assert_eq!(state.visible.len(), 2);
        assert_eq!(state.pending.len(), 4);
        assert_eq!(
            state.pending.front().unwrap().toast.key,
            Some(super::NotificationKey::Example(3))
        );
    });
    cx.update(|app| {
        host.update(app, |host, cx| {
            host.dismiss_key(super::NotificationKey::Example(0), cx)
        })
    });
    cx.read(|app| {
        let state = host.read(app);
        assert_eq!(state.visible.len(), 2);
        assert_eq!(
            state.visible[0].toast.key,
            Some(super::NotificationKey::Example(1))
        );
        assert_eq!(
            state.visible[1].toast.key,
            Some(super::NotificationKey::Example(3))
        );
    });
}

/// Наблюдает за изменениями баннера так же, как оболочка окна.
struct BannerObserver {
    changes: usize,                    // Число уведомлений от хоста.
    _subscription: gpui::Subscription, // Подписка живёт вместе с наблюдателем.
}

#[gpui::test]
fn banner_notifies_observer_on_show_and_dismiss(cx: &mut TestAppContext) {
    let host = cx.update(|app| app.new(ToastHost::new));
    let observer = cx.update(|app| {
        app.new(|cx: &mut gpui::Context<BannerObserver>| {
            let subscription = cx.observe(&host, |observer, _, cx| {
                observer.changes += 1;
                cx.notify();
            });
            BannerObserver {
                changes: 0,
                _subscription: subscription,
            }
        })
    });
    cx.update(|app| {
        host.update(app, |host, cx| {
            host.notify(
                super::NotificationSpec::Banner {
                    key: super::NotificationKey::Example(1),
                    message: "Нет связи".into(),
                    tone: super::NotificationTone::Warning,
                },
                cx,
            );
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.read(|app| observer.read(app).changes), 1);
    cx.update(|app| {
        host.update(app, |host, cx| {
            host.dismiss_key(super::NotificationKey::Example(1), cx)
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.read(|app| observer.read(app).changes), 2);
    assert!(cx.read(|app| {
        host.read(app)
            .banner(crate::gpui_client::ui::Palette::for_mode(
                crate::gpui_client::ui::ThemeMode::Light,
            ))
            .is_none()
    }));
}

/// Создаёт отдельный тестовый вход одного аккаунта.
fn session(generation: u64) -> crate::gpui_client::contracts::AccountSession {
    use workspace_core::context::{AccountId, OwnerContext, SessionGeneration};
    crate::gpui_client::contracts::AccountSession {
        owner: OwnerContext {
            account_id: AccountId("account".into()),
            server: "https://workspace.test".into(),
            organization_id: "organization".into(),
            project_id: "project".into(),
            user_id: "user".into(),
        },
        generation: SessionGeneration(generation),
    }
}

/// При смене входа удаляет его видимые и ожидающие карточки, сохраняя окно.
#[gpui::test]
fn switching_session_removes_only_owned_toasts(cx: &mut TestAppContext) {
    let host = cx.update(|app| app.new(ToastHost::new));
    let first = session(1);
    show_toast(
        &host,
        cx,
        Toast::new("Вход", ToastPosition::TopLeft).for_session(first.clone()),
    );
    show_toast(&host, cx, Toast::new("Окно", ToastPosition::BottomRight));
    show_toast(
        &host,
        cx,
        Toast::new("Очередь", ToastPosition::TopLeft).for_session(first),
    );
    let next = session(2);
    cx.update(|app| host.update(app, |host, cx| host.retain_session(Some(&next), cx)));
    cx.read(|app| {
        let host = host.read(app);
        assert_eq!(host.visible.len(), 1);
        assert_eq!(host.visible[0].toast.message.as_ref(), "Окно");
        assert!(host.pending.is_empty());
    });
}

/// Временная карточка исчезает из очереди через десять секунд.
#[gpui::test]
fn waiting_toast_expires_without_displacing_visible_cards(cx: &mut TestAppContext) {
    let host = cx.update(|app| app.new(ToastHost::new));
    show_toast(
        &host,
        cx,
        Toast::new("Постоянный", ToastPosition::TopLeft).persistent(),
    );
    show_toast(
        &host,
        cx,
        Toast::new("Долго", ToastPosition::TopLeft).with_duration(Duration::from_secs(30)),
    );
    show_toast(&host, cx, Toast::new("Ожидает", ToastPosition::BottomRight));
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    cx.read(|app| {
        let host = host.read(app);
        assert_eq!(host.visible.len(), 2);
        assert!(host.pending.is_empty());
    });
}
