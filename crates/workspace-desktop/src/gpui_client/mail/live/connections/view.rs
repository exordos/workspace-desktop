//! Показывает точку входа подключения и состояние внешнего ящика.

use gpui::{Div, Stateful, div, prelude::*, px};
use workspace_core::mail::MailboxStatus;

use crate::gpui_client::ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label};

use super::*;

impl LiveMail {
    /// Возвращает открытую форму для модального слоя экрана.
    pub(in crate::gpui_client::mail::live) fn mailbox_form_overlay(
        &self,
    ) -> Option<Entity<MailboxForm>> {
        self.connections
            .form
            .as_ref()
            .map(|form| form.entity.clone())
    }

    /// Рисует кнопку подключения, в том числе в пустом почтовом состоянии.
    pub(in crate::gpui_client::mail::live) fn connect_mailbox_button(
        &self,
        empty: bool,
        another: bool,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selector = if empty {
            "mail-connect-mailbox-empty"
        } else {
            "mail-connect-mailbox-sidebar"
        };
        let title = if another {
            "mail.mailboxForm.connectAnother"
        } else {
            "mail.mailboxForm.connectTitle"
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
                    let _ = view.update(app, |page, cx| page.open_connect_form(cx));
                },
            )
            .when(empty, |button| button.px(px(20.)))
            .when(!empty, |button| button.w_full())
            .debug_selector(move || selector.into())
    }

    /// Показывает состояние синхронизации, полученное от сервера.
    pub(in crate::gpui_client::mail::live) fn mailbox_controls(
        &self,
        mailbox: &Mailbox,
        _group: &Group,
        palette: Palette,
        _cx: &mut Context<Self>,
    ) -> Div {
        let key = if mailbox.disabled {
            "mail.page.mailboxDisabled"
        } else {
            match mailbox.status {
                MailboxStatus::New => "mail.page.mailboxNew",
                MailboxStatus::Syncing => "mail.page.mailboxSyncing",
                MailboxStatus::Active => "mail.page.mailboxActive",
                MailboxStatus::Error => "mail.page.mailboxError",
                MailboxStatus::Unknown => "mail.page.mailboxUnknown",
            }
        };
        let selector = format!("mail-mailbox-status-{}", mailbox.id);
        div().px(px(12.)).child(
            label(palette, TextRole::Caption, self.language.tr(key))
                .text_color(palette.text_secondary)
                .debug_selector(move || selector.clone().into()),
        )
    }
}
