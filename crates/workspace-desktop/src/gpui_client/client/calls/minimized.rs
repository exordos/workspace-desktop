//! Показывает свёрнутый звонок внизу рабочего списка и возвращает к комнате.

use std::collections::HashSet;

use gpui::{Context, Div, FontWeight, Pixels, div, prelude::*, px, rgb};
use uuid::Uuid;
use workspace_core::auth::SessionStatus;

use super::{CallView, Client};
use crate::gpui_client::{
    preferences::Preferences,
    ui::{Avatar, Button, ButtonAppearance, Icon, Palette, ThemeMode, activate_click, popup},
};

/// Извлекает UUID человека из подтверждённого формата идентификатора LiveKit.
fn participant_user(identity: &str) -> Option<Uuid> {
    let parts: Vec<_> = identity.split(':').collect();
    if !(parts.len() == 2 || parts.len() == 3) {
        return None;
    }
    let user = Uuid::parse_str(parts[0]).ok()?;
    let device = Uuid::parse_str(parts[1]).ok()?;
    if user.is_nil()
        || device.is_nil()
        || (parts.len() == 3
            && !Uuid::parse_str(parts[2]).is_ok_and(|generation| !generation.is_nil()))
    {
        return None;
    }
    Some(user)
}

/// Возвращает первые буквы имени для аватара без фотографии.
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|part| part.chars().next())
        .take(2)
        .collect()
}

impl Client {
    /// Возвращает звонок только для выбранного действующего входа.
    fn visible_minimized_call(&self) -> Option<&CallView> {
        let session = self.shell.selected()?;
        let call = self.call.as_ref()?;
        (self.selected_session_status() == Some(SessionStatus::Active)
            && call.belongs_to(session)
            && call.minimized
            && !call.stopping)
            .then_some(call)
    }

    /// Подписывает карточку на фотографии показанных участников текущего входа.
    pub(in crate::gpui_client::client) fn refresh_call_avatars(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.visible_minimized_call() else {
            self.call_avatars.clear();
            return;
        };
        let Some(session) = self.shell.selected().cloned() else {
            self.call_avatars.clear();
            return;
        };
        let mut users = Vec::new();
        if call.started.is_some() {
            users.extend(session.user_uuid());
        }
        users.extend(
            call.participants
                .borrow()
                .keys()
                .filter_map(|id| participant_user(id)),
        );
        let mut seen = HashSet::new();
        users.retain(|id| seen.insert(*id));
        users.truncate(3);
        self.call_avatars
            .refresh(users, &self.runtime, &session, cx);
    }

    /// Рисует компактную карточку звонка и доступные действия.
    pub(in crate::gpui_client::client) fn minimized_call_card(
        &self,
        _palette: Palette,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let call = self.visible_minimized_call()?;
        let locale = Preferences::read_for(cx, &call.owner).language;
        let dark = Palette::for_mode(ThemeMode::Dark);
        let green = rgb(0x26c038);
        let presentation = call.presentation();
        let title = if let Some(key) = presentation.terminal {
            locale.tr(key).to_string()
        } else {
            call.title.as_deref().map_or_else(
                || locale.tr("call.messageTitle").to_string(),
                |name| locale.tr_with("call.inChannel", &[("name", name)]),
            )
        };
        let elapsed = presentation
            .elapsed
            .map(|seconds| format!("{}:{:02}", seconds / 60, seconds % 60));
        let status = if presentation.terminal.is_some() {
            elapsed.unwrap_or_default()
        } else if *call.reconnecting.borrow() {
            locale.tr("call.reconnecting").to_string()
        } else {
            elapsed.unwrap_or_else(|| locale.tr("call.connecting").to_string())
        };

        let mut people = Vec::new();
        let mut seen = HashSet::new();
        if call.started.is_some() {
            let user = self
                .shell
                .selected()
                .and_then(|session| session.user_uuid());
            if let Some(user) = user {
                seen.insert(user);
            }
            let name = self
                .profile_details
                .as_ref()
                .map(|profile| profile.display_name.as_str())
                .unwrap_or_else(|| locale.tr("call.local"));
            people.push((user, initials(name)));
        }
        for (identity, participant) in call.participants.borrow().iter() {
            let user = participant_user(identity);
            if user.is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            people.push((user, initials(&participant.name)));
            if people.len() == 3 {
                break;
            }
        }
        // При узком каталоге оставляем место для таймера и кнопок.
        let avatar_count = if width >= px(280.) {
            3
        } else if width >= px(250.) {
            2
        } else {
            1
        };
        let avatars =
            div().flex().flex_none().items_center().children(
                people.into_iter().take(avatar_count).enumerate().map(
                    |(index, (user, initials))| {
                        let mut avatar = Avatar::from_initials(initials);
                        avatar.image = user.and_then(|id| self.call_avatars.image(id, cx));
                        div()
                            .when(index > 0, |item| item.ml(px(-8.)))
                            .child(avatar.render_at(dark, px(28.), rgb(0x333333).into()))
                    },
                ),
            );
        let attempt = call.attempt;
        let weak = cx.entity().downgrade();
        let restore = activate_click(
            div()
                .id("call-restore")
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .hover(|style| style.bg(rgb(0x414141)))
                .child(Icon::CallRestore.element(px(32.), green.into())),
            None,
            dark,
            move |_, _, app| {
                let _ = weak.update(app, |client, cx| {
                    if client
                        .call
                        .as_ref()
                        .is_some_and(|call| call.attempt == attempt)
                    {
                        client.open_call_window(cx);
                        cx.notify();
                    }
                });
            },
        )
        .debug_selector(|| "call-restore".into())
        .tooltip(move |_, app| popup::tooltip(dark, locale.tr("call.restore").into(), app));
        let stop = presentation.sharing.then(|| {
            let weak = cx.entity().downgrade();
            let mut button = Button::new("call-stop-share", "");
            button.appearance = ButtonAppearance::Ghost;
            button
                .with_custom_icon(Icon::Stop.element(px(18.), gpui::white()), px(18.))
                .render(dark, None, move |_, app| {
                    let _ = weak.update(app, |client, cx| {
                        if let Some(call) =
                            client.call.as_ref().filter(|call| call.attempt == attempt)
                        {
                            call.stop_sharing();
                            cx.notify();
                        }
                    });
                })
                .debug_selector(|| "call-stop-share".into())
                .tooltip(move |_, app| {
                    popup::tooltip(dark, locale.tr("call.stopShare").into(), app)
                })
        });
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .px(px(8.))
                .pb(px(16.))
                .gap(px(19.))
                .debug_selector(|| "workspace-minimized-call".into())
                .bg(rgb(0x333333))
                .child(div().h(px(1.)).bg(rgb(0x4b4b4b)))
                .child(
                    div()
                        .px(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(17.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(green)
                                .truncate()
                                .overflow_hidden()
                                .child(title),
                        )
                        .child(
                            div()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(if width >= px(280.) { px(20.) } else { px(8.) })
                                        .child(
                                            div()
                                                .flex()
                                                .min_w_0()
                                                .items_center()
                                                .gap(px(4.))
                                                .text_size(px(14.))
                                                .text_color(rgb(0xb3b3b3))
                                                .child(
                                                    Icon::CallExpand
                                                        .element(px(16.), rgb(0xb3b3b3).into()),
                                                )
                                                .child(div().min_w_0().truncate().child(status)),
                                        )
                                        .child(avatars),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .children(stop)
                                        .child(restore),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    //! Проверяет разбор идентификаторов и подписи аватаров карточки.

    use super::{initials, participant_user};

    /// Проверяет, что завершённый звонок сохраняет время и скрывает остановку показа.
    #[test]
    fn terminal_presentation_freezes_time_and_hides_sharing() {
        use super::super::{CallFinish, CallPresentation, ShareState};
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let end = start + Duration::from_secs(47);
        let later = end + Duration::from_secs(30);
        let active = CallPresentation::new(Some(start), None, false, &ShareState::Active, end);
        assert_eq!(active.elapsed, Some(47));
        assert!(active.sharing);
        let ended = CallPresentation::new(
            Some(start),
            Some(CallFinish::Ended(end)),
            false,
            &ShareState::Active,
            later,
        );
        assert_eq!(ended.terminal, Some("call.ended"));
        assert_eq!(ended.elapsed, Some(47));
        assert!(!ended.sharing);
        let failed = CallPresentation::new(
            None,
            Some(CallFinish::Failed(end)),
            false,
            &ShareState::Pending,
            later,
        );
        assert_eq!(failed.terminal, Some("call.disconnected"));
        assert_eq!(failed.elapsed, None);
        assert!(!failed.sharing);
        // Сервер может подтвердить завершение ещё до подключения медиа.
        let already_ended = CallPresentation::new(
            None,
            Some(CallFinish::Ended(end)),
            false,
            &ShareState::Idle,
            later,
        );
        assert_eq!(already_ended.terminal, Some("call.ended"));
        assert_eq!(already_ended.elapsed, None);
    }

    /// Принимает только идентификаторы пользователя с UUID устройства.
    #[test]
    fn parses_only_user_device_identities() {
        let user = "a0000000-0000-0000-0000-000000000001";
        let device = "b0000000-0000-0000-0000-000000000002";
        assert!(participant_user(&format!("{user}:{device}")).is_some());
        let generation = "c0000000-0000-0000-0000-000000000003";
        assert!(participant_user(&format!("{user}:{device}:{generation}")).is_some());
        assert!(participant_user(&format!("{user}:{device}:3")).is_none());
        assert!(participant_user(&format!("{user}:{device}:invalid")).is_none());
        assert!(participant_user("guest:1").is_none());
        assert!(participant_user("member:2").is_none());
    }

    /// Берёт буквы имени и фамилии для компактного аватара.
    #[test]
    fn uses_two_initials() {
        assert_eq!(initials("Анна Иванова Петровна"), "АИ");
        assert_eq!(initials(""), "");
    }
}
