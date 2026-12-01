//! Рисует вход в рабочий редактор, серверную коллекцию и модальный слой.

use gpui::{App, Div, Stateful, div, prelude::*};

use crate::gpui_client::ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label};

use super::*;

impl LiveMail {
    /// Показывает отдельный вход в серверные черновики рядом с физическими папками.
    pub(in crate::gpui_client::mail::live) fn draft_commands(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let write = cx.weak_entity();
        let list = write.clone();
        let mut button = Button::new("mail-compose", self.language.tr("mail.inbox.compose"));
        button.icon = Some(Icon::Add);
        button.appearance = ButtonAppearance::Primary;
        let mut commands = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                button
                    .render(palette, Some(self.compose_focus()), move |_, app| {
                        let _ = write.update(app, |page, cx| page.new_draft(cx));
                    })
                    .debug_selector(|| "mail-compose".into()),
            )
            .child(command(
                "mail-server-drafts",
                self.language.tr("mail.page.workspaceDrafts"),
                palette,
                move |_, app| {
                    let _ = list.update(app, |page, cx| page.open_drafts(cx));
                },
            ));
        commands = commands.children(self.render_sender_choice(palette, cx));
        if let Some(problem) = self.drafts.problem {
            commands = commands.child(
                label(palette, TextRole::Caption, self.language.tr(problem))
                    .text_color(palette.danger)
                    .debug_selector(|| "mail-draft-problem".into()),
            );
        }
        commands
    }

    /// Выводит редактируемые черновики выбранного ящика с пагинацией.
    pub(in crate::gpui_client::mail::live) fn drafts_panel(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let list = self.drafts.list.as_ref()?;
        let view = cx.weak_entity();
        let mut panel = div()
            .id("mail-draft-list")
            .debug_selector(|| "mail-draft-list".into())
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(label(
                palette,
                TextRole::Heading,
                self.language.tr("mail.page.workspaceDrafts"),
            ));
        let mut rows = div()
            .id("mail-draft-list-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1();
        for draft in &list.rows {
            let id = draft.id;
            let selector = format!("mail-draft-{id}");
            let editor = cx.weak_entity();
            let subject = if draft.fields.subject.is_empty() {
                self.language.tr("mail.page.noSubject").to_owned()
            } else {
                draft.fields.subject.clone()
            };
            let action = Button::new(gpui::SharedString::from(selector.clone()), subject);
            rows = rows.child(
                action
                    .render(palette, None, move |_, app| {
                        let _ = editor.update(app, |page, cx| page.open_draft(id, cx));
                    })
                    .w_full()
                    .justify_start()
                    .debug_selector(move || selector.clone().into()),
            );
        }
        let count = list.rows.len();
        rows = match list.load {
            Load::Loading => rows.child(label(
                palette,
                TextRole::Caption,
                self.language.tr("mail.page.loadingMessages"),
            )),
            Load::Ready if count == 0 => rows.child(
                label(
                    palette,
                    TextRole::Body,
                    self.language.tr("mail.page.noDrafts"),
                )
                .debug_selector(|| "mail-draft-list-empty".into()),
            ),
            Load::Ready if list.next.is_some() => rows.child(command(
                "mail-draft-more",
                self.language.tr("mail.page.more"),
                palette,
                move |_, app| {
                    let _ = view.update(app, |page, cx| page.load_drafts(true, cx));
                },
            )),
            Load::Failed(problem) => {
                let more = list.more;
                rows.child(label(
                    palette,
                    TextRole::Body,
                    self.language.tr(problem.key()),
                ))
                .child(command(
                    "mail-draft-list-retry",
                    self.language.tr("mail.reader.retry"),
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.load_drafts(more, cx));
                    },
                ))
            }
            Load::Ready => rows,
        };
        panel = panel.child(rows);
        Some(div().size_full().child(panel))
    }

    /// Размещает общий редактор над списком или у нижнего края после сворачивания.
    pub(in crate::gpui_client::mail::live) fn editor_overlay(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.drafts.editor.read(cx).is_visible() {
            return None;
        }
        if !self.drafts.modal {
            return Some(
                div()
                    .absolute()
                    .bottom(px(12.))
                    .right(px(12.))
                    .child(self.drafts.editor.clone()),
            );
        }
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.))
            .bg(gpui::black().opacity(0.28))
            .occlude();
        if self.drafts.confirm_delete {
            let cancel = cx.weak_entity();
            let delete = cancel.clone();
            return Some(
                layer.child(
                    div()
                        .p(px(20.))
                        .rounded(px(12.))
                        .bg(palette.surface)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(label(
                            palette,
                            TextRole::Body,
                            self.language.tr("mail.page.confirmDraftDelete"),
                        ))
                        .child(command(
                            "mail-draft-delete-confirm",
                            self.language.tr("mail.compose.remove"),
                            palette,
                            move |_, app| {
                                let _ = delete.update(app, |page, cx| {
                                    page.drafts.confirm_delete = false;
                                    page.submit_draft(Intent::Delete, cx);
                                    cx.notify();
                                });
                            },
                        ))
                        .child(command(
                            "mail-draft-delete-cancel",
                            self.language.tr("mail.inbox.cancel"),
                            palette,
                            move |_, app| {
                                let _ = cancel.update(app, |page, cx| {
                                    page.drafts.confirm_delete = false;
                                    cx.notify();
                                });
                            },
                        )),
                ),
            );
        }
        Some(layer.child(self.drafts.editor.clone()))
    }
}

/// Рисует действие существующим контролом с мышью и клавиатурой.
fn command(
    id: &'static str,
    title: &'static str,
    palette: Palette,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut button = Button::new(id, title);
    button.appearance = ButtonAppearance::Ghost;
    button
        .render(palette, None, activate)
        .debug_selector(move || id.into())
}
