//! Показывает серверный редактор и собирает его поля для сохранения или отправки.

use gpui::{App, Div, Stateful};
use workspace_core::mail::{DraftBody, DraftFields};

use super::*;

/// Состояние действий и последняя подтверждённая информация о черновике.
#[derive(Clone, Copy)]
pub(in crate::gpui_client::mail) struct ComposeState {
    pub editable: bool,               // Можно менять содержимое и сохранить его.
    pub stored: bool,                 // Черновик существует на сервере.
    pub checking_delivery: bool,      // Доступна кнопка чтения итогов отправки.
    pub reload_draft: bool,           // Доступно чтение новой версии черновика.
    pub status: Option<&'static str>, // Ключ подписи результата или ожидания.
}

/// Отправитель и связь открытого редактора с исходным письмом.
pub(super) struct Presentation {
    sender: String,                  // Почтовый адрес из выбранного ящика.
    can_send: bool,                  // Ящик может принять письмо для SMTP.
    reply_to_id: Option<uuid::Uuid>, // Связь Workspace для ответа.
    original_body: DraftBody,        // Сохраняем неизменённый HTML загруженного черновика.
    original_text: String,           // При редактировании текста прежний HTML устаревает.
    state: ComposeState,             // Подтверждение или ожидание на рабочей странице.
}

impl MailCompose {
    /// Показывает поля нового или серверного черновика в общем диалоге.
    pub(in crate::gpui_client::mail) fn open_live(
        &mut self,
        mode: ComposeMode,
        fields: DraftFields,
        sender: String,
        can_send: bool,
        state: ComposeState,
        cx: &mut Context<Self>,
    ) {
        let language = self.language;
        self.open(mode, language, cx);
        self.recipients = [
            fields.to_addresses,
            fields.cc_addresses,
            fields.bcc_addresses,
        ];
        self.expanded = !self.recipients[1].is_empty() || !self.recipients[2].is_empty();
        for (input, group) in self.inputs.iter().zip(&mut self.recipients) {
            if let Some(position) = group.iter().position(|address| !valid_address(address)) {
                let pending = group.remove(position);
                input.update(cx, |input, cx| input.set_text(&pending, cx));
            }
        }
        self.subject
            .update(cx, |input, cx| input.set_text(&fields.subject, cx));
        let text = fields.body.editable_text().into_owned();
        self.body
            .update(cx, |editor, cx| editor.show_reply(&text, cx));
        self.attachment_urns = fields.attachment_urns;
        self.live = Some(Presentation {
            sender,
            can_send,
            reply_to_id: fields.reply_to_id,
            original_body: fields.body,
            original_text: text,
            state,
        });
        self.set_live_state(state, cx);
    }

    /// Обновляет язык открытых полей без сброса ввода и курсора.
    pub(in crate::gpui_client::mail) fn set_live_language(
        &mut self,
        language: Language,
        cx: &mut Context<Self>,
    ) {
        if self.language != language {
            self.language = language;
            for input in &self.inputs {
                input.update(cx, |input, cx| {
                    input.set_placeholder(language.tr("mail.compose.recipientPlaceholder"), cx)
                });
            }
            self.subject.update(cx, |input, cx| {
                input.set_placeholder(language.tr("mail.compose.subjectPlaceholder"), cx)
            });
            cx.notify();
        }
    }

    /// Меняет доступность редактора после команды или сверки отправки.
    pub(in crate::gpui_client::mail) fn set_live_state(
        &mut self,
        state: ComposeState,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            live.state = state;
            for input in self.inputs.iter().chain(std::iter::once(&self.subject)) {
                input.update(cx, |input, cx| input.set_enabled(state.editable, cx));
            }
            cx.notify();
        }
    }

    /// Закрывает редактор только после решения рабочей страницы.
    pub(in crate::gpui_client::mail) fn close_live(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        self.live = None;
        self.attachment_urns.clear();
        self.attachment_cards = Default::default();
        cx.notify();
    }

    /// Выбирает правила закрытия для рабочего окна и галереи.
    pub(super) fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.live.is_some() {
            cx.emit(ComposeEvent::Close);
        } else {
            self.visible = false;
            cx.emit(ComposeEvent::Closed);
        }
        cx.notify();
    }

    /// Проверяет, что адреса и текст ещё можно менять.
    pub(super) fn fields_editable(&self) -> bool {
        self.live.as_ref().is_none_or(|live| live.state.editable)
    }

    /// Сообщает странице о новых полях и обновляет состояние ошибки ввода.
    pub(super) fn edited(&mut self, cx: &mut Context<Self>) {
        if self.visible && self.live.is_some() && self.fields_editable() {
            self.invalid = false;
            cx.emit(ComposeEvent::Edited);
        }
        cx.notify();
    }

    /// Сохраняет ввод как черновик, а перед отправкой проверяет каждый адрес.
    pub(in crate::gpui_client::mail) fn fields(
        &self,
        app: &App,
        sending: bool,
    ) -> Option<DraftFields> {
        let live = self.live.as_ref()?;
        let mut addresses = self.recipients.clone();
        for (input, group) in self.inputs.iter().zip(&mut addresses) {
            let address = input.read(app).text().trim();
            if !address.is_empty() {
                if !group
                    .iter()
                    .any(|current| current.eq_ignore_ascii_case(address))
                {
                    group.push(address.to_owned());
                }
            }
        }
        if sending
            && addresses
                .iter()
                .flatten()
                .any(|address| !valid_address(address))
        {
            return None;
        }
        let [to_addresses, cc_addresses, bcc_addresses] = addresses;
        let text = self.body.read(app).text().to_owned();
        let body = if text == live.original_text {
            live.original_body.clone()
        } else {
            DraftBody { text, html: None }
        };
        Some(DraftFields {
            to_addresses,
            cc_addresses,
            bcc_addresses,
            subject: self.subject.read(app).text().to_owned(),
            body,
            attachment_urns: self.attachment_urns.clone(),
            reply_to_id: live.reply_to_id,
        })
    }

    /// Показывает, что незавершённый ввод или обязательные поля нужно исправить.
    pub(in crate::gpui_client::mail) fn show_invalid(&mut self, cx: &mut Context<Self>) {
        self.invalid = true;
        cx.notify();
    }

    /// Возвращает URN вложений открытого черновика.
    pub(in crate::gpui_client::mail) fn attachment_urns(&self) -> &[String] {
        &self.attachment_urns
    }

    /// Меняет подтверждённые вложения и ставит новую версию черновика на сохранение.
    pub(in crate::gpui_client::mail) fn set_attachment_urns(
        &mut self,
        urns: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.attachment_urns != urns {
            self.attachment_urns = urns;
            self.edited(cx);
        }
    }

    /// Собирает рабочие поля и кнопки существующего диалога почты.
    pub(super) fn live_form(
        &self,
        mut frame: Stateful<Div>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let live = self.live.as_ref().expect("режим серверного редактора");
        let language = self.language;
        let view = cx.weak_entity();
        frame = frame.child(self.recipient_row(0, palette, cx));
        if self.expanded {
            frame = frame
                .child(self.recipient_row(1, palette, cx))
                .child(self.recipient_row(2, palette, cx));
        }
        frame = frame.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(label(
                    palette,
                    TextRole::Caption,
                    language.tr("mail.compose.subject"),
                ))
                .child(div().flex_1().child(self.subject.clone()))
                .child(
                    text_action(
                        "mail-compose-expand-addresses",
                        language.tr(if self.expanded {
                            "mail.compose.hideCopies"
                        } else {
                            "mail.compose.showCopies"
                        }),
                        palette,
                        move |_, app| {
                            let _ = view.update(app, |view, cx| {
                                view.expanded = !view.expanded;
                                cx.notify();
                            });
                        },
                    )
                    .debug_selector(|| "mail-compose-expand-addresses".into()),
                ),
        );
        frame = frame.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(label(
                    palette,
                    TextRole::Caption,
                    language.tr("mail.compose.from"),
                ))
                .child(label(palette, TextRole::Body, live.sender.clone())),
        );
        if live.state.editable {
            frame = frame.child(div().flex_1().min_h(px(80.)).child(self.body.clone()));
        } else {
            frame = frame.child(div().flex_1().min_h(px(80.)).child(label(
                palette,
                TextRole::Body,
                self.body.read(cx).text().to_owned(),
            )));
        }
        frame = frame.child(self.live_attachments(palette, cx));
        if self.invalid {
            frame = frame.child(
                label(
                    palette,
                    TextRole::Label,
                    language.tr("mail.compose.invalid"),
                )
                .text_color(palette.danger),
            );
        }
        if let Some(status) = live.state.status {
            frame = frame.child(
                label(palette, TextRole::Label, language.tr(status)).debug_selector(move || {
                    match status {
                        "mail.page.deliveryQueued" => "mail-delivery-queued".into(),
                        "mail.page.deliverySent" => "mail-delivery-sent".into(),
                        "mail.page.deliveryFailed" => "mail-delivery-failed".into(),
                        _ => "mail-compose-status".into(),
                    }
                }),
            );
        }
        let uploads_done = !self.attachment_upload_busy();
        let mut commands = div().flex().gap_2().flex_wrap();
        if live.state.editable {
            commands = commands
                .child(self.live_button(
                    "mail-compose-send-part",
                    "mail.compose.sendAll",
                    ButtonAppearance::Primary,
                    live.can_send && uploads_done,
                    || ComposeEvent::Send,
                    palette,
                    cx,
                ))
                .child(self.live_button(
                    "mail-compose-add-attachment",
                    "mail.attachments.choose",
                    ButtonAppearance::Ghost,
                    uploads_done,
                    || ComposeEvent::AttachFiles,
                    palette,
                    cx,
                ))
                .child(self.live_button(
                    "mail-compose-save",
                    "mail.page.saveDraft",
                    ButtonAppearance::Ghost,
                    uploads_done,
                    || ComposeEvent::Save,
                    palette,
                    cx,
                ));
            if live.state.stored {
                commands = commands.child(self.live_button(
                    "mail-compose-discard",
                    "mail.compose.remove",
                    ButtonAppearance::Ghost,
                    uploads_done,
                    || ComposeEvent::Delete,
                    palette,
                    cx,
                ));
            }
        }
        if live.state.checking_delivery {
            commands = commands.child(self.live_button(
                "mail-compose-check-delivery",
                "mail.page.checkDelivery",
                ButtonAppearance::Ghost,
                true,
                || ComposeEvent::Delivery,
                palette,
                cx,
            ));
        }
        if live.state.reload_draft {
            commands = commands.child(self.live_button(
                "mail-compose-reload-draft",
                "mail.page.reloadDraft",
                ButtonAppearance::Ghost,
                true,
                || ComposeEvent::ReloadDraft,
                palette,
                cx,
            ));
        }
        frame.child(commands)
    }

    /// Рисует команду редактора, которая не обращается к сети напрямую.
    fn live_button(
        &self,
        id: &'static str,
        key: &'static str,
        appearance: ButtonAppearance,
        enabled: bool,
        event: impl Fn() -> ComposeEvent + 'static,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        let mut button = Button::new(id, self.language.tr(key));
        button.appearance = appearance;
        button.disabled = !enabled;
        button
            .render(palette, None, move |_, app| {
                let _ = view.update(app, |_, cx| cx.emit(event()));
            })
            .debug_selector(move || id.into())
    }
}
