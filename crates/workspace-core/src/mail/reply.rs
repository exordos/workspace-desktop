//! Готовит редактируемые поля для ответа, ответа всем и пересылки прочитанного письма.

use std::collections::HashSet;

use super::{DraftBody, DraftFields, MessageDetails};

/// Действие, для которого нужно заполнить новый черновик из открытого письма.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyMode {
    Reply,    // Ответ отправителю.
    ReplyAll, // Ответ отправителю, адресатам и открытой копии.
    Forward,  // Пересылка с пустыми адресатами.
}

/// Собирает адресатов, тему, ссылку на исходное письмо и обычную текстовую цитату.
pub fn reply_fields(
    source: &MessageDetails,
    mailbox_address: Option<&str>,
    mode: ReplyMode,
) -> DraftFields {
    let mut fields = DraftFields {
        subject: with_prefix(
            &source.summary.subject,
            if mode == ReplyMode::Forward {
                "Fwd:"
            } else {
                "Re:"
            },
        ),
        body: DraftBody {
            text: quote(&source.body),
            html: None,
        },
        ..DraftFields::default()
    };
    if mode == ReplyMode::Forward {
        return fields;
    }

    let mut used = HashSet::new();
    if let Some(address) = mailbox_address {
        used.insert(address.trim().to_ascii_lowercase());
    }
    add_recipient(
        &source.summary.from_address,
        &mut fields.to_addresses,
        &mut used,
    );
    if mode == ReplyMode::ReplyAll {
        for address in &source.summary.to_addresses {
            add_recipient(address, &mut fields.to_addresses, &mut used);
        }
        for address in &source.cc_addresses {
            add_recipient(address, &mut fields.cc_addresses, &mut used);
        }
    }
    fields.reply_to_id = Some(source.summary.id);
    fields
}

/// Добавляет каждый видимый адрес только в первую подходящую группу адресатов.
fn add_recipient(address: &str, recipients: &mut Vec<String>, used: &mut HashSet<String>) {
    let address = address.trim();
    if !address.is_empty()
        && !address.contains(['\r', '\n', '\0'])
        && used.insert(address.to_ascii_lowercase())
    {
        recipients.push(address.to_owned());
    }
}

/// Добавляет почтовый префикс один раз независимо от его регистра.
fn with_prefix(subject: &str, prefix: &str) -> String {
    let subject = subject.trim();
    if subject
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        return subject.to_owned();
    }
    if subject.is_empty() {
        return prefix.to_owned();
    }
    format!("{prefix} {subject}")
}

/// Оставляет место для ответа и отделяет строки исходного письма знаком цитаты.
fn quote(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let mut quote = String::from("\n\n");
    for line in body.lines() {
        if !line.is_empty() {
            quote.push_str("> ");
            quote.push_str(line);
        } else {
            quote.push('>');
        }
        quote.push('\n');
    }
    quote
}
