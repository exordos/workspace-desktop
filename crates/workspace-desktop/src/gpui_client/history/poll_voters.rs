//! Показывает список голосовавших и хранит запрос только до смены выбранного результата.

use std::rc::Rc;

use futures::{StreamExt, stream};
use gpui::{
    Context, FocusHandle, Render, SharedString, Task, WeakEntity, Window, div, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::messenger::message_actions::{
    MessageTarget, PollOption, PollVotersError, PollVotersQuery, poll_option_voters,
};
use workspace_core::storage::MessageBody;

use super::{Conversation, message_poll, people::reference_name};
use crate::gpui_client::{
    contracts::ConversationAddress,
    preferences::{Language, Preferences},
    right_panel::RightPanel,
    runtime::RuntimeClient,
    ui::{Avatar, Button, ButtonAppearance, Icon, Palette, SURFACE_RADIUS, TextRole, label},
};

/// Вариант, для которого сервер открыл список участников.
#[derive(Clone, PartialEq, Eq)]
struct Choice {
    option: PollOption,                    // UUID вопроса и ответа.
    question: SharedString,                // Текст вопроса для сводки.
    answer: SharedString,                  // Текст ответа.
    deadline_only: bool,                   // Сервер ещё не подтвердил, что срок истёк.
    count: u64,                            // Число голосов из снимка.
    preview: Vec<Uuid>,                    // Первые участники в серверном порядке.
    snapshot: message_poll::VoterSnapshot, // Ревизия, которой принадлежат превью и страницы.
}

/// Данные списка и активная задача одного экземпляра диалога.
pub(super) struct VotersDialog {
    conversation: WeakEntity<Conversation>, // Сбрасывает превью при отказе сервера.
    region: FocusHandle, // Сохраняет Escape и Tab, когда кнопка загрузки исчезает.
    host: WeakEntity<RightPanel>, // Общий оверлей и возврат фокуса.
    address: ConversationAddress, // Разговор, владелец и поколение входа.
    target: MessageTarget, // Адрес сообщения с опросом.
    runtime: RuntimeClient, // Клиент адресных запросов.
    locale: Language,    // Язык активного аккаунта.
    overview: bool,      // Показывать переключатель вариантов.
    choices: Vec<Choice>, // Варианты с доступными списками.
    selected: PollOption, // Текущий вопрос и вариант.
    current: Option<Choice>, // Снимок, которому принадлежат видимые строки.
    names: Vec<(Uuid, Option<String>)>, // Публичные подписи в серверном порядке.
    marker: Option<Uuid>, // Курсор для следующей страницы.
    first: bool,         // Превью отсутствует и нужна первая страница.
    failed: bool,        // Текущую страницу можно запросить повторно.
    running: Option<(Uuid, Task<()>)>, // Активная задача и её идентификатор.
}

impl Conversation {
    /// Собирает список вариантов только из текущего доступного окна.
    fn voter_choices(&self, id: Uuid) -> Vec<Choice> {
        if !self.avatars_visible || !self.poll_inspection_available() {
            return Vec::new();
        }
        let Some(row) = self.poll_message(id) else {
            return Vec::new();
        };
        if row.metadata.native_source != Some(true) {
            return Vec::new();
        }
        let MessageBody::Poll(payload) = &row.body else {
            return Vec::new();
        };
        let snapshot = message_poll::voter_snapshot(payload);
        let mut choices = Vec::new();
        for question in payload
            .get("questions")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(question_id) = question
                .get("uuid")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| id.parse().ok())
            else {
                continue;
            };
            if message_poll::voters_denied(&self.message_polls.denied, id, question_id, snapshot) {
                continue;
            }
            let Some(text) = question.get("text").and_then(serde_json::Value::as_str) else {
                continue;
            };
            for answer in question
                .get("options")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(option_id) = answer
                    .get("uuid")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| id.parse().ok())
                else {
                    continue;
                };
                let Some(answer) = answer.get("text").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let option = PollOption {
                    question_id,
                    option_id,
                };
                if let Some(result) = poll_option_voters(payload, option) {
                    choices.push(Choice {
                        option,
                        question: text.to_owned().into(),
                        answer: answer.to_owned().into(),
                        deadline_only: result.deadline_only,
                        count: result.count,
                        preview: result.preview,
                        snapshot,
                    });
                }
            }
        }
        choices
    }

    /// Открывает один вариант или сводку с переключателем вопросов и вариантов.
    pub(super) fn open_poll_voters(
        &mut self,
        id: Uuid,
        option: Option<PollOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices = self.voter_choices(id);
        let selected = match option {
            Some(option) => choices.iter().find(|choice| choice.option == option),
            None => choices.iter().find(|choice| choice.count > 0),
        };
        let (Some(selected), Some(panel), Some(runtime), Some(row)) = (
            selected,
            &self.details,
            &self.avatar_runtime,
            self.poll_message(id),
        ) else {
            return;
        };
        let selected = selected.option;
        let host = panel.modal_host();
        let runtime = runtime.clone();
        let address = self.address.clone();
        let target = MessageTarget {
            scope: address.route.scope,
            topic_id: row.topic_id,
            message_id: id,
        };
        let locale = Preferences::read_for(cx, &address.route.owner).language;
        let conversation = cx.entity().downgrade();
        let active = host.update(cx, |host, cx| {
            let weak_host = cx.entity().downgrade();
            let mut active = None;
            host.open_conversation_modal(
                &self.address,
                self.history_focus.clone(),
                window,
                cx,
                |region, cx| {
                    let dialog = cx.new(|cx| {
                        let mut view = VotersDialog {
                            conversation,
                            region,
                            host: weak_host,
                            address,
                            target,
                            runtime,
                            locale,
                            overview: option.is_none(),
                            choices,
                            selected,
                            current: None,
                            names: Vec::new(),
                            marker: None,
                            first: false,
                            failed: false,
                            running: None,
                        };
                        view.use_selection(cx);
                        view
                    });
                    active = Some(dialog.downgrade());
                    dialog
                },
            );
            active
        });
        if active.is_some() {
            self.poll_voters_dialog = active;
        }
    }

    /// Убирает доступ и отменяет запрос сразу после смены окна или скрытия разговора.
    pub(super) fn invalidate_poll_voters(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.poll_voters_dialog.take() {
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.choices.clear();
                dialog.use_selection(cx);
            });
        }
    }

    /// Сверяет открытый вариант с новым серверным снимком, включая его видимость.
    pub(super) fn reconcile_poll_voters(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self
            .poll_voters_dialog
            .as_ref()
            .and_then(WeakEntity::upgrade)
        else {
            self.poll_voters_dialog = None;
            return;
        };
        let id = dialog.read(cx).target.message_id;
        let choices = self.voter_choices(id);
        dialog.update(cx, |dialog, cx| {
            dialog.choices = choices;
            dialog.use_selection(cx);
            cx.notify();
        });
    }
}

impl VotersDialog {
    /// Меняет снимок, отменяет старую задачу и начинает загрузку недостающего начала.
    fn use_selection(&mut self, cx: &mut Context<Self>) {
        let choice = self
            .choices
            .iter()
            .find(|choice| choice.option == self.selected)
            .cloned();
        if self.current == choice {
            return;
        }
        self.running = None;
        self.names.clear();
        self.first = false;
        self.marker = None;
        self.failed = false;
        self.current = choice;
        if let Some(choice) = &self.current {
            self.names = choice.preview.iter().map(|&id| (id, None)).collect();
            self.first = choice.count > 0 && choice.preview.is_empty();
            self.marker = ((choice.preview.len() as u64) < choice.count)
                .then(|| choice.preview.last().copied())
                .flatten();
            self.request(self.first, cx);
        }
        cx.notify();
    }

    /// Запрашивает одну страницу или только подписи, если сервер уже прислал все UUID.
    fn request(&mut self, page: bool, cx: &mut Context<Self>) {
        if self.current.is_none() || self.running.is_some() || (!page && self.names.is_empty()) {
            return;
        }
        let snapshot = self.current.clone();
        let operation = Uuid::new_v4();
        let address = self.address.clone();
        let runtime = self.runtime.clone();
        let target = self.target;
        let query = PollVotersQuery {
            option: self.selected,
            page_marker: self.marker,
            limit: None,
        };
        let known: Vec<_> = self
            .names
            .iter()
            .filter_map(|(id, name)| name.is_none().then_some(*id))
            .collect();
        self.failed = false;
        if page {
            log::debug!(
                "gpui_history op_id={operation} event=poll_voters_started message_id={} question_id={} option_id={}",
                target.message_id,
                query.option.question_id,
                query.option.option_id
            );
        }
        let task = cx.spawn(async move |entity, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let owner = &address.route.owner;
                    let generation = address.generation;
                    let messenger = &services.messenger;
                    let sync = &services.sync;
                    let result = if page {
                        Some(
                            messenger
                                .poll_voters(sync, owner, generation, target, query)
                                .await?,
                        )
                    } else {
                        None
                    };
                    let voters = result
                        .as_ref()
                        .map_or(&[][..], |result| result.voter_ids.as_slice());
                    let mut unresolved = known;
                    for &id in voters {
                        if !unresolved.contains(&id) {
                            unresolved.push(id);
                        }
                    }
                    let names = stream::iter(unresolved)
                        .map(|id| async move {
                            let name = reference_name(messenger, sync, owner, generation, id).await;
                            (id, name)
                        })
                        .buffered(4)
                        .collect::<Vec<_>>()
                        .await;
                    Ok::<_, PollVotersError>((result, names))
                })
                .await;
            if page {
                let success = matches!(&reply.value, Ok(Ok(_)));
                log::debug!("gpui_history op_id={operation} event=poll_voters_completed message_id={} success={success}", target.message_id);
            }
            let _ = entity.update(cx, |view, cx| {
                if view.address != reply.address
                    || view.running.as_ref().map(|(id, _)| *id) != Some(operation)
                    || !view
                        .host
                        .upgrade()
                        .is_some_and(|host| host.read(cx).modal_has_entity(cx.entity_id()))
                {
                    return;
                }
                view.running.take();
                match reply.value {
                    Ok(Ok((result, names))) => {
                        if let Some(result) = result {
                            view.first = false;
                            view.marker = result
                                .next_page_marker
                                .filter(|value| Some(*value) != query.page_marker);
                            for id in result.voter_ids {
                                if !view.names.iter().any(|entry| entry.0 == id) {
                                    view.names.push((id, None));
                                }
                            }
                        }
                        for (id, name) in names {
                            if let Some(entry) = view.names.iter_mut().find(|entry| entry.0 == id) {
                                entry.1 = name;
                            }
                        }
                    }
                    Ok(Err(PollVotersError::Forbidden))
                        if snapshot.as_ref().is_some_and(|choice| choice.deadline_only) =>
                    {
                        // Сервер может достичь срока позже клиента. Повтор начинает чтение с нуля.
                        view.names.clear();
                        view.marker = None;
                        view.first = true;
                        view.failed = true;
                    }
                    Ok(Err(error @ (PollVotersError::Unavailable
                        | PollVotersError::Auth(_)
                        | PollVotersError::Forbidden))) => {
                        let question = (matches!(error, PollVotersError::Forbidden)
                            && snapshot.as_ref().is_some_and(|choice| choice.snapshot.after_vote_open))
                            .then_some(query.option.question_id);
                        view.choices.retain(|choice| {
                            question.is_some_and(|question| choice.option.question_id != question)
                        });
                        view.use_selection(cx);
                        let conversation = view.conversation.clone();
                        let address = view.address.clone();
                        let id = view.target.message_id;
                        cx.defer(move |app| {
                            let _ = conversation.update(app, |view, cx| {
                                if view.address == address
                                    && let Some(snapshot) = snapshot
                                    && view.voter_choices(id).contains(&snapshot)
                                {
                                    Rc::make_mut(&mut view.message_polls.denied).insert((id, question), snapshot.snapshot);
                                    view.viewport.invalidate_row_height(id);
                                    view.reconcile_poll_voters(cx);
                                    cx.notify();
                                }
                            });
                        });
                    }
                    _ => view.failed = true,
                }
                cx.notify();
            });
        });
        self.running = Some((operation, task));
        cx.notify();
    }

    /// Закрывает своё окно через общий модальный слой.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.running = None;
        let id = cx.entity_id();
        let _ = self.host.update(cx, |host, cx| {
            if host.modal_has_entity(id) {
                host.close_modal(window, cx);
            }
        });
    }
}

impl Render for VotersDialog {
    /// Показывает варианты, публичные имена и состояние текущей страницы.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let viewport = window.viewport_size();
        let mut close = Button::new("poll-voters-close", self.locale.tr("common.close"));
        close.icon = Some(Icon::Close);
        close.appearance = ButtonAppearance::Ghost;
        let status = if self.current.is_none() {
            Some("poll_bubble.voters_unavailable")
        } else if self.running.is_some() {
            Some("poll_bubble.voters_loading")
        } else if self.failed {
            Some("poll_bubble.voters_error")
        } else if self.names.is_empty() {
            Some("poll_bubble.voters_empty")
        } else {
            None
        };
        let selector = if self.failed {
            "poll-voters-retry"
        } else {
            "poll-voters-more"
        };
        let mut more = Button::new(
            selector,
            self.locale.tr(if self.failed {
                "poll_bubble.voters_retry"
            } else {
                "poll_bubble.voters_more"
            }),
        );
        more.appearance = ButtonAppearance::Ghost;
        div()
            .id("poll-voters-dialog")
            .debug_selector(|| "poll-voters-dialog".into())
            .w((viewport.width - px(24.)).clamp(px(0.), px(448.)))
            .max_h(viewport.height * 0.8)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(SURFACE_RADIUS)
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .child(label(
                        palette,
                        TextRole::Label,
                        self.locale.tr("poll_bubble.voters"),
                    ))
                    .child(div().debug_selector(|| "poll-voters-close".into()).child(
                        close.render_event(
                            palette,
                            None,
                            cx.listener(|view, _, window, cx| view.close(window, cx)),
                        ),
                    )),
            )
            .child(
                div()
                    .id("poll-voters-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .pb_4()
                    .children(self.overview.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(self.choices.iter().map(|choice| {
                                let option = choice.option;
                                let mut button = Button::new(
                                    SharedString::from(format!(
                                        "poll-voters-choice-{}-{}",
                                        option.question_id, option.option_id
                                    )),
                                    format!("{} · {}", choice.question, choice.answer),
                                );
                                if option == self.selected {
                                    button.appearance = ButtonAppearance::Primary;
                                }
                                div().flex().child(
                                    button
                                        .render_event(
                                            palette,
                                            None,
                                            cx.listener(move |view, _, window, cx| {
                                                window.focus(&view.region);
                                                view.selected = option;
                                                view.use_selection(cx);
                                            }),
                                        )
                                        .debug_selector(move || {
                                            format!("poll-voters-option-{}", option.option_id)
                                        }),
                                )
                            }))
                    }))
                    .children(self.current.as_ref().map(|choice| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label(palette, TextRole::Label, choice.question.clone()))
                            .child(label(palette, TextRole::Label, choice.answer.clone()))
                            .child(label(
                                palette,
                                TextRole::Caption,
                                self.locale
                                    .plural("poll_bubble.participant_count", choice.count),
                            ))
                    }))
                    .children(self.names.iter().map(|(id, name)| {
                        let id = *id;
                        let initials = name
                            .as_deref()
                            .and_then(|name| name.chars().next())
                            .map_or_else(String::new, |initial| initial.to_uppercase().collect());
                        let caption = name.clone().unwrap_or_else(|| {
                            self.locale.tr("desktop.messenger.participant").into()
                        });
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .debug_selector(move || format!("poll-voter-{id}"))
                            .child(Avatar::from_initials(initials).render(palette))
                            .child(label(palette, TextRole::Label, caption))
                    }))
                    .children(status.map(|status| {
                        label(palette, TextRole::Caption, self.locale.tr(status))
                            .when(status == "poll_bubble.voters_unavailable", |row| {
                                row.debug_selector(|| "poll-voters-unavailable".into())
                            })
                    }))
                    .children(
                        (self.running.is_none() && (self.failed || self.marker.is_some())).then(
                            || {
                                div().flex().child(
                                    more.render_event(
                                        palette,
                                        None,
                                        cx.listener(|view, _, window, cx| {
                                            window.focus(&view.region);
                                            view.request(view.first || view.marker.is_some(), cx);
                                        }),
                                    )
                                    .debug_selector(move || selector.into()),
                                )
                            },
                        ),
                    ),
            )
    }
}
