//! Отображает адресные поля, подтверждённые чипы и локальные подсказки.

use super::*;

impl MailCompose {
    /// Рисует один адресный ряд с удаляемыми чипами и подсказкой.
    pub(super) fn recipient_row(
        &self,
        index: usize,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let titles = ["mail.compose.to", "mail.compose.cc", "mail.compose.bcc"];
        let mut row = div().flex().flex_col().gap_1().child(
            label(palette, TextRole::Caption, self.language.tr(titles[index]))
                .line_height(px(16.))
                .text_color(palette.icon),
        );
        let mut chips = div().flex().flex_wrap().gap_2();
        for (position, address) in self.recipients[index].iter().enumerate() {
            let target = cx.entity().downgrade();
            let initial = address
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            chips = chips.child(
                Button::new(("mail-compose-chip", index * 1000 + position), "")
                    .render(palette, None, move |_, app| {
                        let _ = target.update(app, |view, cx| {
                            view.recipients[index].remove(position);
                            cx.notify();
                        });
                    })
                    .h(px(32.))
                    .rounded_full()
                    .pl(px(4.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .bg(palette.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.))
                            .child(initial),
                    )
                    .child(
                        label(palette, TextRole::Caption, address.clone()).text_color(palette.text),
                    )
                    .child(Icon::MailComposeClose.element(px(24.), palette.icon)),
            );
        }
        row = row.child(
            div()
                .id(("mail-compose-recipient-input", index))
                .h(px(40.))
                .w_full()
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(palette.field)
                .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                        if !event.is_held && !view.inputs[index].read(cx).is_composing() {
                            view.commit_address(index, cx);
                        }
                        cx.stop_propagation();
                    }
                }))
                .debug_selector(move || format!("mail-compose-recipient-box-{index}").into())
                .child(self.inputs[index].clone()),
        );
        if !self.recipients[index].is_empty() {
            row = row.child(chips.mt(px(8.)));
        }
        let query = self.inputs[index].read(cx).text().trim().to_lowercase();
        if !query.is_empty() {
            for (position, suggestion) in ["alex@example.com", "maria@example.com"]
                .into_iter()
                .enumerate()
            {
                if suggestion.contains(&query)
                    && !self.recipients[index]
                        .iter()
                        .any(|address| address.eq_ignore_ascii_case(suggestion))
                {
                    let target = cx.entity().downgrade();
                    row = row.child(
                        Button::new(
                            ("mail-compose-suggestion", index * 10 + position),
                            suggestion,
                        )
                        .render(palette, None, move |_, app| {
                            let _ = target.update(app, |view, cx| {
                                view.inputs[index]
                                    .update(cx, |input, cx| input.set_text(suggestion, cx));
                                view.commit_address(index, cx);
                            });
                        }),
                    );
                }
            }
        }
        row.child(div().h(px(1.)).w_full().bg(palette.border).mt(px(7.)))
    }
}
