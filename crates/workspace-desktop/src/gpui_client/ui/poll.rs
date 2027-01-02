//! Рисует бабл опроса из готовых данных. Сначала описаны состояния и действия,
//! затем оболочка сообщения, вопросы, результаты и строка добавления ответа.

use std::{borrow::Cow, rc::Rc};

use gpui::{
    App, Div, FontWeight, SharedString, Stateful, Window, div, prelude::*, px, relative,
    transparent_black,
};

use super::animation::Motion;
use super::{
    Avatar, MessageBubble, Palette, activate, checkbox::Checkbox, theme::PANEL_RADIUS,
    with_message_tail,
};
use crate::gpui_client::Language;

mod result_motion;

const POLL_FONT: &str = "Montserrat";
pub(in crate::gpui_client) const MAX_VOTER_AVATARS: usize = 5;
const VOTER_AVATAR_SIZE: f32 = 28.;
const VOTER_AVATAR_OVERLAP: f32 = 8.;

/// Данные для отображения опроса в сообщении.
pub struct PollBubble {
    pub id: SharedString,          // Стабильный ключ опроса в списке сообщений.
    pub anonymous: bool,           // Вариант без показа участников.
    pub multiple_answers: bool,    // Подпись о возможности выбрать несколько ответов.
    pub closed: bool,              // Опрос завершён, в том числе по истечении срока.
    pub read_only: bool,           // Снимок для чтения с отдельной подписью.
    pub can_vote: bool,            // Разрешено ли запускать голосование для этого показа.
    pub participants: Option<u64>, // Видимое общее число участников, включая ноль.
    pub view_votes: bool,          // На сводке доступен переход к списку голосов.
    pub status_date: Option<SharedString>, // Готовая локальная дата срока или завершения.
    pub error: Option<SharedString>, // Ошибка, относящаяся ко всему опросу.
    pub questions: Vec<PollQuestion>, // Вопросы в порядке показа, пустой список — данные недоступны.
}

/// Вопрос с подготовленным состоянием ответов.
pub struct PollQuestion {
    pub id: SharedString,                     // Ключ вопроса внутри опроса.
    pub text: SharedString,                   // Заголовок вопроса.
    pub participants: Option<u64>,            // Видимое число участников этого вопроса.
    pub pending: bool, // Действие для вопроса выполняется, менять выбор нельзя.
    pub error: Option<SharedString>, // Ошибка действия под конкретным вопросом.
    pub correct_answer: Option<SharedString>, // Видимый список правильных ответов через запятую.
    pub reserve_correct_answer: bool, // Оставить место под скрытый ответ викторины.
    pub add_option: Option<PollAddOption>, // Показать строку добавления варианта.
    pub options: Vec<PollOption>, // Варианты в порядке показа.
}

/// Вариант ответа с уже подготовленными данными о выборе и итогах.
pub struct PollOption {
    pub id: SharedString,           // Ключ варианта внутри вопроса.
    pub text: SharedString,         // Текст ответа.
    pub selected: bool,             // Текущий собственный выбор.
    pub correctness: Option<bool>,  // Some(true) — верный, Some(false) — выбранный неверный.
    pub enabled: bool,              // Этому варианту разрешено изменить выбор.
    pub result: Option<PollResult>, // None скрывает числа, полосу и аватары.
    pub view_voters: bool,          // Можно открыть список даже без готовых аватаров.
    pub voters: Vec<Avatar>,        // Видимые аватары участников в порядке показа.
}

/// Числа рядом с ответом и длина полосы результата.
pub struct PollResult {
    pub votes: u64,  // Число голосов за вариант.
    pub percent: u8, // Доля участников вопроса в целых процентах.
}

/// Внешний вид строки добавления варианта.
pub struct PollAddOption {
    pub text: SharedString, // Текущий видимый текст, пустой показывает подсказку.
    pub pending: bool,      // Строка ждёт окончания сохранения.
    pub error: bool,        // Под строкой нужна подпись об ошибке.
}

/// Намерение пользователя, с которым работает вызывающий экран.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PollAction {
    /// Изменить отметку варианта.
    Vote {
        question: SharedString, // Ключ вопроса.
        option: SharedString,   // Ключ варианта.
        selected: bool,         // Какую отметку запросил пользователь.
    },
    /// Открыть список участников по варианту.
    Voters {
        question: SharedString, // Ключ вопроса.
        option: SharedString,   // Ключ варианта.
    },
    Overview, // Открыть сводку голосов.
    /// Перейти к вводу нового варианта.
    AddOption {
        question: SharedString, // Ключ вопроса.
    },
}

type OnAction = Rc<dyn Fn(PollAction, &mut Window, &mut App)>;

/// Параметры, общие для вопросов и вариантов одного бабла.
#[derive(Clone)]
struct PollStyle {
    palette: Palette,    // Тема активного окна.
    language: Language,  // Язык подписей опроса.
    can_vote: bool,      // Бабл открыт для действий с ответами.
    show_voters: bool,   // Видим список участников публичного опроса.
    motion: Motion,      // Разрешено ли движение в этом бабле.
    on_action: OnAction, // Передаёт действие родительскому экрану.
}

impl PollBubble {
    /// Загружает шрифт оригинального бабла при запуске окна компонентов.
    pub fn load_font(app: &App) {
        let font = include_bytes!("../../../assets/fonts/poll/montserrat-regular.ttf");
        if let Err(error) = app.text_system().add_fonts(vec![Cow::Borrowed(font)]) {
            log::warn!("Не удалось загрузить шрифт опросов: {error}");
        }
    }

    /// Собирает бабл шириной до 360 px с общей подписью времени и статусом доставки.
    pub fn render(
        self,
        message: MessageBubble,
        palette: Palette,
        language: Language,
        selected: bool,
        on_action: impl Fn(PollAction, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.render_with_motion(
            message,
            palette,
            language,
            selected,
            Motion::from_preference(false),
            on_action,
        )
    }

    /// Показывает изменения уже видимого опроса с учётом настройки анимаций окна.
    pub fn render_with_motion(
        self,
        message: MessageBubble,
        palette: Palette,
        language: Language,
        selected: bool,
        motion: Motion,
        on_action: impl Fn(PollAction, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.render_grouped(
            message, palette, language, selected, true, motion, on_action,
        )
    }

    /// Показывает опрос с учётом позиции сообщения в группе.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::gpui_client) fn render_grouped(
        self,
        message: MessageBubble,
        palette: Palette,
        language: Language,
        selected: bool,
        ends_group: bool,
        motion: Motion,
        on_action: impl Fn(PollAction, &mut Window, &mut App) + 'static,
    ) -> Div {
        let style = PollStyle {
            palette,
            language,
            can_vote: self.can_vote && !self.closed && !self.read_only,
            show_voters: !self.anonymous && !self.read_only,
            motion,
            on_action: Rc::new(on_action),
        };
        let subtitle = self.subtitle(language);
        let quiz = self.questions.iter().any(|q| q.correct_answer.is_some());
        let metadata = message.metadata(
            Palette {
                message_time: palette.text_muted,
                ..palette
            },
            false,
        );
        // Оставляем место справа на последней строке, как в бабле Electron.
        let reserve = if metadata.is_none() {
            0.
        } else if message.own && message.delivery.is_some() {
            68.
        } else {
            48.
        };
        let has_status = self.status_date.is_some() || self.read_only || self.error.is_some();
        let summary = self.summary(quiz, &style);
        let status = self.status(&style);
        let question_count = self.questions.len();
        let fill = if selected {
            palette.card_selected
        } else {
            palette.surface
        };
        let bubble = div()
            .relative()
            .w(px(360.))
            .max_w(relative(0.88))
            .min_w_0()
            .rounded(PANEL_RADIUS)
            .px(px(12.))
            .py(px(8.))
            .bg(fill)
            .font_family(POLL_FONT)
            .text_size(px(12.))
            .line_height(px(15.))
            .text_color(palette.text)
            .debug_selector(|| "poll-bubble".into())
            .children(message.author_label(palette).map(|author| {
                author
                    .font_family("Helvetica Neue")
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .mb(px(6.))
            }));
        let bubble = if question_count == 0 {
            bubble.child(
                div()
                    .min_w_0()
                    .min_h(px(16.))
                    .pr(px(reserve))
                    .font_family("Helvetica Neue")
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .child(language.tr("poll_bubble.unavailable")),
            )
        } else {
            bubble
                .children(
                    self.questions
                        .into_iter()
                        .enumerate()
                        .map(|(index, question)| {
                            let subtitle = (index == 0).then_some(subtitle.as_str());
                            question.render(index, question_count, subtitle, &style)
                        }),
                )
                .child(summary.when(!has_status && reserve > 0., |line| {
                    line.pr(px(reserve)).min_h(px(16.))
                }))
                .when(has_status, |bubble| {
                    bubble.child(
                        status.when(reserve > 0., |line| line.pr(px(reserve)).min_h(px(16.))),
                    )
                })
        };
        let bubble =
            bubble.children(metadata.map(|time| time.absolute().right(px(12.)).bottom(px(8.))));
        message.align(with_message_tail(bubble, message.own, fill, ends_group).id(self.id))
    }

    /// Показывает вид опроса и режим выбора либо подпись о завершении.
    fn subtitle(&self, language: Language) -> String {
        if self.closed {
            return language.tr("poll_bubble.closed").into();
        }
        let privacy = language.tr(if self.anonymous {
            "poll_bubble.anonymous"
        } else {
            "poll_bubble.public"
        });
        let choice = language.tr(if self.multiple_answers {
            "poll_bubble.multiple"
        } else {
            "poll_bubble.single"
        });
        let mut subtitle = format!("{privacy} · {choice}");
        if self.questions.len() > 1 {
            let count = self.questions.len().to_string();
            subtitle.push_str(" · ");
            subtitle.push_str(&language.tr_with("poll_bubble.questions", &[("count", &count)]));
        }
        subtitle
    }

    /// Показывает итоги на последней строке и открывает сводку там, где она доступна.
    fn summary(&self, quiz: bool, style: &PollStyle) -> Div {
        let line = status_line(style.palette);
        let count = self.participants.map(|count| {
            style
                .language
                .plural("poll_bubble.participant_count", count)
        });
        let waiting = style.language.tr("poll_bubble.results_after_vote");
        if quiz && let Some(count) = count.as_ref() {
            return line.child(format!(
                "{count} · {}",
                style.language.tr("poll_bubble.you_voted")
            ));
        }
        if self.view_votes && style.show_voters {
            let action = style.language.tr("poll_bubble.view_votes");
            let label =
                count.map_or_else(|| action.to_owned(), |count| format!("{count} · {action}"));
            let link = div()
                .id("poll-overview")
                .debug_selector(|| "poll-overview".into())
                .text_color(style.palette.accent)
                .hover(|style| style.underline())
                .child(label);
            return line.child(poll_control(link, true, PollAction::Overview, style));
        }
        line.child(count.unwrap_or_else(|| waiting.to_owned()))
    }

    /// Собирает видимые подписи срока, режима чтения и ошибки опроса.
    fn status(&self, style: &PollStyle) -> Div {
        let date_key = if self.closed {
            "poll_bubble.completed_at"
        } else {
            "poll_bubble.deadline"
        };
        status_line(style.palette)
            .flex()
            .flex_wrap()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .children(
                self.status_date
                    .as_ref()
                    .map(|date| style.language.tr_with(date_key, &[("date", date.as_ref())])),
            )
            .children(
                self.read_only
                    .then(|| style.language.tr("poll_bubble.read_only")),
            )
            .children(self.error.as_ref().map(|error| {
                let id = self.id.clone();
                div()
                    .debug_selector(move || format!("poll-vote-error-{id}"))
                    .min_w_0()
                    .max_w_full()
                    .text_color(style.palette.danger)
                    .child(error.clone())
            }))
    }
}

impl PollQuestion {
    /// Рисует заголовок, независимые варианты ответа и подписи вопроса.
    fn render(
        self,
        index: usize,
        total: usize,
        subtitle: Option<&str>,
        style: &PollStyle,
    ) -> Stateful<Div> {
        let palette = style.palette;
        let can_vote = style.can_vote && !self.pending;
        let options =
            result_motion::AnimatedOptions::new(self.id.clone(), self.options, can_vote, style);
        div()
            .id(self.id.clone())
            .min_w_0()
            .when(index > 0, |question| {
                question
                    .mt(px(12.))
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(palette.border)
            })
            .child(
                div()
                    .font_family("Helvetica Neue")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .line_height(px(17.))
                    .mb(px(6.))
                    .child(self.text),
            )
            .children(subtitle.map(|subtitle| {
                div()
                    .mb(px(6.))
                    .text_color(palette.text_secondary)
                    .child(subtitle.to_owned())
            }))
            .child(options)
            .when(
                self.reserve_correct_answer || self.correct_answer.is_some(),
                |question| {
                    question.child(
                        status_line(palette)
                            .min_h(px(15.))
                            .text_color(palette.presence_online)
                            .children(self.correct_answer.map(|answer| {
                                format!(
                                    "✓ {}",
                                    style.language.tr_with(
                                        "poll_bubble.correct_answer",
                                        &[("options", &answer)]
                                    )
                                )
                            })),
                    )
                },
            )
            .children(
                self.error
                    .map(|error| status_line(palette).text_color(palette.danger).child(error)),
            )
            .children(self.participants.filter(|_| total > 1).map(|count| {
                status_line(palette).child(
                    style
                        .language
                        .tr_with("poll_bubble.participants", &[("count", &count.to_string())]),
                )
            }))
            .children(
                self.add_option
                    .filter(|_| style.can_vote)
                    .map(|add_option| add_option.render(self.id, can_vote, style)),
            )
    }
}

/// Рисует общий список вариантов, выбирая ширину полоски для текущего кадра.
fn answer_options(
    question: &SharedString,
    options: Vec<PollOption>,
    can_vote: bool,
    style: &PollStyle,
    width: impl Fn(&PollOption) -> f32,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .min_w_0()
        .children(options.into_iter().map(|option| {
            let result_width = width(&option);
            option.render(question, can_vote, style, result_width)
        }))
}

impl PollOption {
    /// Превращает видимый процент в долю от доступной ширины.
    fn target_width(&self) -> f32 {
        self.result
            .as_ref()
            .map_or(0., |result| f32::from(result.percent.min(100)) / 100.)
    }

    /// Рисует отметку, текст, числа и полосу, если вопрос показывает результаты.
    fn render(
        self,
        question: &SharedString,
        can_vote: bool,
        style: &PollStyle,
        result_width: f32,
    ) -> Stateful<Div> {
        let palette = style.palette;
        let correct = self.correctness == Some(true);
        let highlighted = correct || (self.selected && self.correctness != Some(false));
        let color = if correct {
            palette.presence_online
        } else if highlighted {
            palette.accent
        } else {
            palette.text
        };
        let can_vote = can_vote && self.enabled;
        // Текст и счётчик переносятся в одном блоке, поэтому длинный ответ
        // не отнимает ширину у отметки и аватаров.
        let text = match &self.result {
            Some(result) => format!(
                "{}\u{2002}{}%\u{a0}·\u{a0}{}",
                self.text, result.percent, result.votes
            )
            .into(),
            None => self.text,
        };
        let option_id = self.id.clone();
        let selection_id = self.id.clone();
        let result_id = self.id.clone();
        let votes = self.result.as_ref().map(|result| result.votes);
        let choice = div()
            .id("poll-choice")
            .flex_1()
            .min_w_0()
            .min_h(px(28.))
            .flex()
            .items_center()
            .gap_x(px(8.))
            .text_color(color)
            .text_size(px(14.))
            .line_height(px(17.))
            .when(can_vote, |choice| choice.hover(|style| style.underline()))
            .child(
                div()
                    .when(self.selected, |mark| {
                        mark.debug_selector(move || format!("poll-selected-{selection_id}"))
                    })
                    .child(Checkbox::circle(
                        "poll-choice-checkbox",
                        self.selected || correct,
                        if correct { color } else { palette.accent },
                        style.motion,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || match votes {
                        Some(votes) => format!("poll-answer-result-{result_id}-{votes}"),
                        None => format!("poll-answer-result-hidden-{result_id}"),
                    })
                    .child(div().child(text).when(votes.is_some(), |label| {
                        label.debug_selector(|| "poll-answer-with-result".into())
                    })),
            );
        let choice = poll_control(
            choice,
            can_vote,
            PollAction::Vote {
                question: question.clone(),
                option: self.id.clone(),
                selected: !self.selected,
            },
            style,
        )
        .debug_selector(|| "poll-choice".into());
        let visible_voters = self.voters.len().min(MAX_VOTER_AVATARS);
        let voters_id = self.id.clone();
        let voters = (style.show_voters
            && self.result.is_some()
            && (self.view_voters || visible_voters > 0))
            .then(|| {
                // Полоса аватаров занимает место в строке до расчёта ширины текста.
                let width = VOTER_AVATAR_SIZE
                    + visible_voters.saturating_sub(1) as f32
                        * (VOTER_AVATAR_SIZE - VOTER_AVATAR_OVERLAP);
                let avatars = div()
                    .id("poll-voters")
                    .when(visible_voters > 0, |row| row.w(px(width + 2.)))
                    .flex()
                    .flex_none()
                    .items_center()
                    .children(
                        self.voters
                            .into_iter()
                            .take(visible_voters)
                            .enumerate()
                            .map(|(index, avatar)| {
                                div()
                                    .size(px(VOTER_AVATAR_SIZE))
                                    .flex_none()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(palette.surface)
                                    .when(index > 0, |item| item.ml(px(-VOTER_AVATAR_OVERLAP)))
                                    .child(avatar.render_at_with_background(
                                        palette,
                                        px(VOTER_AVATAR_SIZE - 2.),
                                        None,
                                    ))
                            }),
                    )
                    .when(visible_voters == 0, |row| {
                        row.text_color(palette.accent)
                            .text_size(px(12.))
                            .child(style.language.tr("poll_bubble.voters"))
                    });
                div()
                    .debug_selector(move || format!("poll-option-voters-{voters_id}"))
                    .child(
                        poll_control(
                            avatars,
                            true,
                            PollAction::Voters {
                                question: question.clone(),
                                option: self.id.clone(),
                            },
                            style,
                        )
                        .debug_selector(|| "poll-voters".into()),
                    )
            });
        div()
            .id(self.id)
            .min_w_0()
            .py(px(6.))
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .debug_selector(move || format!("poll-choice-{option_id}"))
                    .child(choice)
                    .children(voters),
            )
            .child(
                div()
                    .mt(px(6.))
                    .h(px(2.))
                    .min_w_0()
                    .children(self.result.map(|_| {
                        div()
                            .h_full()
                            .w(relative(result_width))
                            .rounded_full()
                            .bg(if highlighted {
                                palette.accent
                            } else {
                                palette.text_secondary
                            })
                            .debug_selector(|| "poll-result-bar".into())
                    })),
            )
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

impl PollAddOption {
    /// Показывает пустую, заполненную, ожидающую или ошибочную строку нового ответа.
    fn render(self, question: SharedString, can_add: bool, style: &PollStyle) -> Div {
        let palette = style.palette;
        let enabled = can_add && !self.pending;
        let (text, color) = if self.text.is_empty() {
            (
                style
                    .language
                    .tr("poll_bubble.add_option_placeholder")
                    .into(),
                palette.text_secondary,
            )
        } else {
            (self.text, palette.text)
        };
        let row = div()
            .id("poll-add-option")
            .flex()
            .min_w_0()
            .min_h(px(36.))
            .pt(px(9.))
            .pb(px(10.))
            .gap(px(8.))
            .text_size(px(14.))
            .line_height(px(17.))
            .when(!enabled, |row| row.opacity(0.5))
            .child(Checkbox::circle(
                "poll-add-option-marker",
                false,
                palette.text_secondary,
                Motion::from_preference(false),
            ))
            .child(div().flex_1().min_w_0().text_color(color).child(text));
        div()
            .mt(px(6.))
            .child(poll_control(
                row,
                enabled,
                PollAction::AddOption { question },
                style,
            ))
            .children(self.error.then(|| {
                div()
                    .text_color(palette.danger)
                    .child(style.language.tr("poll_bubble.add_error"))
            }))
    }
}

/// Добавляет нажатие мышью, фокус и клавиатуру только для доступного действия.
fn poll_control(
    element: Stateful<Div>,
    enabled: bool,
    action: PollAction,
    style: &PollStyle,
) -> Stateful<Div> {
    if !enabled {
        return element;
    }
    let on_action = style.on_action.clone();
    activate(
        element
            .rounded(px(4.))
            .border_1()
            .border_color(transparent_black()),
        None,
        style.palette,
        move |window, cx| {
            cx.stop_propagation();
            on_action(action.clone(), window, cx);
        },
    )
}

/// Готовит второстепенную строку с одинаковым отступом от вариантов.
fn status_line(palette: Palette) -> Div {
    div()
        .mt(px(6.))
        .min_w_0()
        .text_color(palette.text_secondary)
}
