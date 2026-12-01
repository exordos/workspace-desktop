//! Рисует входы в подключение, состояние ящика и выбор адреса для нового письма.

use gpui::{App, Div, Stateful, div, prelude::*, px};

use crate::gpui_client::ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label, popup};

use super::sender::mailbox_checking;
use super::*;

impl LiveMail {
    /// Показывает одну форму поверх открытого почтового раздела.
    pub(in crate::gpui_client::mail::live) fn mailbox_form_overlay(
        &self,
    ) -> Option<Entity<MailboxForm>> {
        self.connections
            .form
            .as_ref()
            .map(|form| form.entity.clone())
    }

    /// Ведёт в ту же форму с нужной подписью и визуальным весом для места показа.
    pub(in crate::gpui_client::mail::live) fn connect_mailbox_button(
        &self,
        empty: bool,
        another: bool,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (selector, title) = if empty {
            (
                "mail-connect-mailbox-empty",
                "mail.mailboxForm.connectTitle",
            )
        } else if another {
            (
                "mail-connect-mailbox-add",
                "mail.mailboxForm.connectAnother",
            )
        } else {
            (
                "mail-connect-mailbox-sidebar",
                "mail.mailboxForm.connectTitle",
            )
        };
        let mut button = Button::new(selector, self.language.tr(title));
        button.icon = Some(Icon::Add);
        button.appearance = if empty {
            ButtonAppearance::Primary
        } else {
            ButtonAppearance::Ghost
        };
        let view = cx.weak_entity();
        button
            .render(
                palette,
                Some(&self.connections.connect_focus),
                move |_, app| {
                    let _ = view.update(app, |page, cx| page.open_connect_form(false, cx));
                },
            )
            .h(px(if empty { 48. } else { 42. }))
            .when(!empty, |button| button.w_full())
            .when(empty, |button| button.px(px(20.)))
            .flex_none()
            .debug_selector(move || selector.into())
    }

    /// Показывает статус и раскрывает действия конкретного ящика у его строки.
    pub(in crate::gpui_client::mail::live) fn mailbox_controls(
        &self,
        mailbox: &Mailbox,
        group: &Group,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = mailbox.id;
        let focus = &group.settings_focus;
        let title = self.language.tr("mail.connections.menu");
        let status_selector = format!("mail-mailbox-status-{id}");
        let mut block = div().flex().flex_col().gap_1().px(px(12.));
        let mut status = div().flex().items_center().justify_between().gap_2().child(
            label(
                palette,
                TextRole::Caption,
                self.language.tr(mailbox_status(mailbox)),
            )
            .text_color(palette.text_secondary)
            .debug_selector(move || status_selector.clone().into()),
        );
        if mailbox.provider == "imap_smtp" {
            let selector = format!("mail-mailbox-menu-{id}");
            let mut menu = Button::new(gpui::SharedString::from(selector.clone()), "");
            menu.icon = Some(Icon::More);
            menu.appearance = ButtonAppearance::Ghost;
            let view = cx.weak_entity();
            status = status.child(
                menu.render(palette, Some(focus), move |_, app| {
                    let _ = view.update(app, |page, cx| {
                        page.connections.menu = (page.connections.menu != Some(id)).then_some(id);
                        cx.notify();
                    });
                })
                .size(px(26.))
                .tooltip(move |_, cx| popup::tooltip(palette, title.into(), cx))
                .debug_selector(move || selector.clone().into()),
            );
        }
        block = block.child(status);
        if mailbox_checking(mailbox) {
            let selector = format!("mail-mailbox-check-{id}");
            let mut check = Button::new(
                gpui::SharedString::from(selector.clone()),
                self.language.tr("mail.mailboxForm.checkStatus"),
            );
            check.appearance = ButtonAppearance::Ghost;
            let view = cx.weak_entity();
            block = block.child(
                check
                    .render(palette, Some(&group.status_focus), move |_, app| {
                        let _ = view.update(app, |page, cx| page.refresh_folder_snapshot(true, cx));
                    })
                    .justify_start()
                    .debug_selector(move || selector.clone().into()),
            );
        }
        if self.connections.menu == Some(id) && mailbox.provider == "imap_smtp" {
            let focus = focus.clone();
            let return_focus = focus.clone();
            let view = cx.weak_entity();
            let password = mailbox_password_key(mailbox);
            block = block.child(self.mailbox_option(
                "mail-mailbox-password-action",
                password,
                &self.connections.menu_focus[0],
                palette,
                move |_, app| {
                    let focus = return_focus.clone();
                    let _ = view.update(app, |page, cx| {
                        page.open_mailbox_action(FormTarget::Password(id), focus, cx)
                    });
                },
            ));
            if !mailbox.disabled {
                let view = cx.weak_entity();
                block = block.child(self.mailbox_option(
                    "mail-mailbox-disable-action",
                    "mail.mailboxForm.disableTitle",
                    &self.connections.menu_focus[1],
                    palette,
                    move |_, app| {
                        let focus = focus.clone();
                        let _ = view.update(app, |page, cx| {
                            page.open_mailbox_action(FormTarget::Disable(id), focus, cx)
                        });
                    },
                ));
            }
        }
        block
    }

    /// Объясняет ожидание, разрешает выбрать адрес и показывает доступное восстановление.
    pub(in crate::gpui_client::mail::live) fn render_sender_choice(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let intent = self.connections.compose?;
        let mut panel = div().flex().flex_col().gap_1();
        match intent {
            ComposeMailbox::Connect => return None,
            ComposeMailbox::Choose(preferred) => {
                panel = panel.child(self.sender_choices(preferred, palette, cx))
            }
            ComposeMailbox::Await(_) => {
                let view = cx.weak_entity();
                panel = panel
                    .child(self.mailbox_note("mail.connections.checking", palette))
                    .child(self.mailbox_option(
                        "mail-sender-check",
                        "mail.mailboxForm.checkStatus",
                        &self.connections.sender_focus,
                        palette,
                        move |_, app| {
                            let _ =
                                view.update(app, |page, cx| page.refresh_folder_snapshot(true, cx));
                        },
                    ));
            }
            ComposeMailbox::Prepare { .. } => {
                panel = panel.child(self.mailbox_note("mail.connections.preparingDrafts", palette))
            }
            ComposeMailbox::Retry(id) => {
                let view = cx.weak_entity();
                panel = panel
                    .child(self.mailbox_note("mail.connections.prepareDraftsFailed", palette))
                    .child(self.mailbox_option(
                        "mail-sender-retry",
                        "mail.reader.retry",
                        &self.connections.sender_focus,
                        palette,
                        move |_, app| {
                            let _ = view.update(app, |page, cx| page.use_compose_mailbox(id, cx));
                        },
                    ));
            }
        }
        let view = cx.weak_entity();
        let restore = self.connections.compose_focus.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(panel)
                .child(self.mailbox_option(
                    "mail-sender-cancel",
                    "mail.inbox.cancel",
                    &self.connections.sender_cancel_focus,
                    palette,
                    move |window, app| {
                        let _ = view.update(app, |page, cx| {
                            page.cancel_mailbox_navigation();
                            window.focus(&restore);
                            cx.notify();
                        });
                    },
                )),
        )
    }

    /// Показывает действие восстановления и адреса других ящиков в рамках этого входа.
    fn sender_choices(
        &self,
        preferred: Option<Uuid>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut list = div()
            .id("mail-sender-addresses")
            .max_h(px(180.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if let Some(mailbox) = preferred.and_then(|id| self.connected_mailbox(id)) {
            list = list.child(self.mailbox_note(mailbox_status(mailbox), palette));
            if mailbox.provider == "imap_smtp" {
                let id = mailbox.id;
                let focus = self.connections.sender_focus.clone();
                let view = cx.weak_entity();
                list = list.child(self.mailbox_option(
                    "mail-sender-reconnect",
                    mailbox_password_key(mailbox),
                    &self.connections.sender_focus,
                    palette,
                    move |_, app| {
                        let focus = focus.clone();
                        let _ = view.update(app, |page, cx| {
                            page.open_mailbox_action(FormTarget::Password(id), focus, cx)
                        });
                    },
                ));
            }
        }
        let mut entries = self
            .groups
            .iter()
            .filter_map(|group| match &group.source {
                GroupSource::External(mailbox) if Some(mailbox.id) != preferred => mailbox
                    .address
                    .as_ref()
                    .map(|address| (group, mailbox, address)),
                _ => None,
            })
            .peekable();
        if entries.peek().is_some() {
            list = list.child(self.mailbox_note("mail.connections.chooseSender", palette));
        }
        for (index, (group, mailbox, address)) in entries.enumerate() {
            let id = mailbox.id;
            let selector = format!("mail-sender-{id}");
            let focus = if preferred.is_none() && index == 0 {
                &self.connections.sender_focus
            } else {
                &group.sender_focus
            };
            let mut button =
                Button::new(gpui::SharedString::from(selector.clone()), address.clone());
            button.appearance = ButtonAppearance::Ghost;
            let view = cx.weak_entity();
            list = list.child(
                button
                    .render(palette, Some(focus), move |_, app| {
                        let _ = view.update(app, |page, cx| page.use_compose_mailbox(id, cx));
                    })
                    .w_full()
                    .justify_start()
                    .debug_selector(move || selector.clone().into()),
            );
        }
        list
    }

    /// Рисует небольшое действие состояния или пункта меню.
    fn mailbox_option(
        &self,
        id: &'static str,
        key: &'static str,
        focus: &FocusHandle,
        palette: Palette,
        activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let mut button = Button::new(id, self.language.tr(key));
        button.appearance = ButtonAppearance::Ghost;
        button
            .render(palette, Some(focus), activate)
            .w_full()
            .justify_start()
            .debug_selector(move || id.into())
    }

    /// Показывает короткую подпись текущего этапа подключения или подготовки письма.
    fn mailbox_note(&self, key: &'static str, palette: Palette) -> Div {
        label(palette, TextRole::Caption, self.language.tr(key)).text_color(palette.text_secondary)
    }
}

/// Выбирает статус, который подтверждён сервером для указанного ящика.
fn mailbox_status(mailbox: &Mailbox) -> &'static str {
    if mailbox.disabled {
        return "mail.page.mailboxDisabled";
    }
    match mailbox.status {
        MailboxStatus::New | MailboxStatus::Syncing => "mail.connections.checking",
        MailboxStatus::Active => "mail.page.mailboxActive",
        MailboxStatus::Error => "mail.connections.connectionError",
        MailboxStatus::Unknown => "mail.page.mailboxUnknown",
    }
}

/// Объясняет, что для отключённого ящика новый пароль возобновит синхронизацию.
fn mailbox_password_key(mailbox: &Mailbox) -> &'static str {
    if mailbox.disabled {
        "mail.mailboxForm.reconnect"
    } else {
        "mail.mailboxForm.passwordTitle"
    }
}
