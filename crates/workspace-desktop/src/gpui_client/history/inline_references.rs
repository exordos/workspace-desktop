//! Готовит и рисует ссылочные участки Markdown в одной переносимой строке текста.

use std::{ops::Range, rc::Rc, sync::Arc};

use gpui::{
    BorderStyle, Bounds, Corners, Div, Edges, ElementId, HighlightStyle, InteractiveText,
    MouseButton, Pixels, SharedString, Size, Stateful, StyledText, TextLayout, UnderlineStyle,
    WeakEntity, Window, canvas, combine_highlights, point, prelude::*, px, quad,
};
use uuid::Uuid;
use workspace_core::messenger::{
    catalog::Chat,
    details::SidebarDetails,
    references::{
        WorkspaceReferenceTarget as Target, external_link_references,
        workspace_fallback_references, workspace_original_references, workspace_references,
    },
};

use super::viewport::body::{MarkdownBreak, MarkdownDocument, MarkdownTokenKind};
use super::{
    Conversation,
    message_menu::MenuHit,
    references::time_zone_hint,
    reply::{ReplyControls, byte_at},
};
use crate::gpui_client::{
    preferences::Language,
    ui::{Icon, MessageMetadataSize, Palette, TextRole, popup::tooltip, text_role},
};
use crate::platform::message_time::{format_local_time, format_local_time_zone};

// Пробелы резервируют ширину часов и заметный отступ до подписи.
const TIME_CHIP_LEADING: &str = "\u{2003}\u{2002}\u{2002}\u{2009}";
const TIME_CHIP_TRAILING: &str = "\u{2002}";
pub(super) const TIME_CHIP_RADIUS: Pixels = px(5.);
pub(super) const TIME_CHIP_ICON: Pixels = px(14.);

/// Часть сообщения со ссылками, разобранная при принятии снимка истории.
#[derive(Eq, PartialEq)]
pub(super) struct InlineText {
    source: SharedString, // Тот же Markdown нужен для промежутков между ссылками.
    references: Vec<Reference>, // Ссылки по возрастанию исходных байтовых позиций.
}

/// Уже прочитанные имена того же входа для старого упоминания, которое содержит только UUID.
#[derive(Clone, Default)]
pub(super) struct MentionNames {
    pub chats: Option<Arc<[Chat]>>, // Собеседники из текущего каталога.
    pub details: Option<Arc<SidebarDetails>>, // Участники из подтверждённых сведений о разговоре.
}

/// Разбирает один уже проверенный диапазон без создания постоянной копии защищённого тела.
pub(super) fn reference_in_range(text: &str, position: Range<usize>) -> Option<Reference> {
    let slice = text.get(position)?;
    references(slice)
        .into_iter()
        .find(|reference| reference.range == (0..slice.len()))
}

impl MentionNames {
    /// Использует карточку участника, а затем имя подтверждённой личной переписки.
    pub(super) fn get(&self, user: Uuid) -> Option<String> {
        let profile = match self.details.as_deref() {
            Some(SidebarDetails::Peer(peer)) if peer.user_id == user => Some(&peer.profile),
            Some(SidebarDetails::Channel(channel)) => channel
                .members
                .iter()
                .find(|member| member.user_id == user)
                .and_then(|member| member.profile.as_ref()),
            _ => None,
        };
        profile
            .map(|profile| profile.display_name.clone())
            .or_else(|| {
                self.chats
                    .as_ref()?
                    .iter()
                    .find(|chat| chat.direct && chat.metadata.direct_peer_id == Some(user))
                    .map(|chat| chat.name.clone())
            })
    }
}

/// Одна ссылка и её публичное отображение до подстановки локального времени.
#[derive(Clone, Eq, PartialEq)]
pub(super) struct Reference {
    pub range: Range<usize>,               // Границы всей конструкции в Markdown.
    pub label_range: Option<Range<usize>>, // Границы подписи при наличии разметки ссылки.
    pub label: String,                     // Подпись после разбора Markdown.
    pub target: Option<Target>,            // None у неподдерживаемой ссылки с видимой подписью.
}

impl Reference {
    /// Переносит проверенные границы в видимый фрагмент того же Markdown.
    pub(super) fn shift(&self, source: Range<usize>, destination: usize) -> Option<Self> {
        if self.range.start < source.start || self.range.end > source.end {
            return None;
        }
        let shift = |range: &Range<usize>| {
            destination + range.start - source.start..destination + range.end - source.start
        };
        Some(Self {
            range: shift(&self.range),
            label_range: self.label_range.as_ref().map(shift),
            ..self.clone()
        })
    }

    /// Подставляет текст упоминания либо локальное время получателя.
    pub(super) fn caption(
        &self,
        language: Language,
        member_name: impl Fn(Uuid) -> Option<String>,
    ) -> String {
        match &self.target {
            Some(Target::User {
                user_id,
                silent: false,
            }) if self.legacy_mention() => {
                let name = member_name(*user_id)
                    .unwrap_or_else(|| language.tr("message.unknownMention").to_owned());
                format!("@{name}")
            }
            Some(Target::User { silent: false, .. }) if !self.label.starts_with('@') => {
                format!("@{}", self.label)
            }
            Some(Target::Time(time)) => format_local_time(time, language.code()),
            _ => self.label.clone(),
        }
    }

    /// Узнаёт положение UUID в старом упоминании, где имя не сохраняется в исходнике.
    pub(super) fn legacy_mention(&self) -> bool {
        self.range.len() == 39
            && self.label_range.as_ref().is_some_and(|range| {
                range.start == self.range.start + 2 && range.end == self.range.end - 1
            })
    }
}

/// Собирает ссылки Core, учитывая, что декодированный веб-адрес также попадает в каталог ссылок.
pub(super) fn references(text: &str) -> Vec<Reference> {
    let workspace = workspace_references(text);
    let mut links = external_link_references(text)
        .into_iter()
        .filter(|link| {
            !workspace
                .iter()
                .any(|reference| reference.range == link.range)
        })
        .map(|link| Reference {
            range: link.range,
            label_range: link.label_range,
            label: link.label,
            target: Some(Target::Url(link.href)),
        })
        .collect::<Vec<_>>();
    links.extend(
        workspace
            .into_iter()
            .filter(|link| !link.image_syntax)
            .map(|link| Reference {
                range: link.range,
                label_range: link.label_range,
                label: link.label,
                target: Some(link.target),
            }),
    );
    links.extend(
        workspace_fallback_references(text)
            .into_iter()
            .map(|link| Reference {
                range: link.range,
                label_range: link.label_range,
                label: link.label,
                target: None,
            }),
    );
    links.sort_by_key(|link| (link.range.start, std::cmp::Reverse(link.range.end)));
    links
}

/// Даёт открытому телу отдельные действия перехода к оригиналам без встроенного содержимого.
pub(super) fn open_references(text: &str) -> Vec<Reference> {
    let mut links = references(text);
    links.extend(
        workspace_original_references(text)
            .into_iter()
            .map(|link| Reference {
                range: link.range,
                label_range: link.label_range,
                label: link.label,
                target: Some(link.target),
            }),
    );
    links.sort_by_key(|link| (link.range.start, std::cmp::Reverse(link.range.end)));
    links
}

/// Сохраняет Markdown буфера обмена, заменяя только признанные элементы времени.
pub(super) fn localize_copied_times(text: String, language: Language) -> String {
    let mut copy = text;
    for reference in workspace_references(&copy).into_iter().rev() {
        if let Target::Time(time) = reference.target {
            copy.replace_range(reference.range, &format_local_time(&time, language.code()));
        }
    }
    copy
}

/// Размещение одной подписи в видимом тексте и её границы в исходном Markdown.
struct VisibleReference {
    original: Range<usize>, // Весь Markdown-элемент в локальных координатах блока.
    display: Range<usize>,  // Заменившие этот элемент байты подписи для GPUI.
    target: Option<Target>, // Действие есть только у разрешённого типа ссылки.
    exact: bool,            // При true байтовые позиции текста совпадают один к одному.
}

/// Параметры показа ссылок в одной строке и допустимые действия.
pub(super) struct InlineRender<'a> {
    pub id: ElementId,      // Ключ одного текстового блока в истории.
    pub row: Uuid,          // Публичный UUID содержащего сообщения.
    pub palette: Palette,   // Цвета текущего бабла.
    pub language: Language, // Язык выбранного аккаунта.
    pub conversation: Option<&'a WeakEntity<Conversation>>, // Владелец действий ссылки.
    pub names: &'a MentionNames, // Уже известные имена старых упоминаний.
    pub selection: Option<InlineSelection<'a>>, // Общая координата выделения открытого текста.
    pub metadata: Option<MessageMetadataSize>, // Место для времени и статуса у последней строки.
    pub markdown: Option<(&'a MarkdownDocument, Range<usize>)>, // Полный разбор владельца текста.
}

/// Привязывает выделение видимых слов к точному исходному телу для цитирования.
pub(super) struct InlineSelection<'a> {
    pub controls: &'a ReplyControls, // Мышь и сохранённый диапазон текущей истории.
    pub body: &'a SharedString,      // Подтверждённое тело, с которым сверит Core.
    pub offset: usize,               // Положение начала этого блока в теле.
    pub allowed_range: Option<Range<usize>>, // Безопасный непрерывный участок без скрытых элементов.
}

impl InlineText {
    /// Создаёт Markdown-текст без специальных ссылок для общего интерактивного рендерера.
    pub(super) fn markdown(source: SharedString) -> Self {
        Self {
            source,
            references: Vec::new(),
        }
    }

    /// Возвращает заготовку только там, где есть видимая специальная ссылка.
    pub(super) fn new(source: SharedString, offset: usize, whole: &[Reference]) -> Option<Self> {
        let references: Vec<_> = whole
            .iter()
            .filter_map(|link| link.shift(offset..offset + source.len(), 0))
            .collect();
        (!references.is_empty()).then_some(Self { source, references })
    }

    /// Проверяет цель для клика или позднего ответа на открытие сообщения.
    pub(super) fn contains(&self, target: &Target) -> bool {
        self.references
            .iter()
            .any(|link| link.target.as_ref() == Some(target))
    }

    /// Берёт короткий видимый текст для цитаты и сохраняет локаль получателя.
    pub(super) fn visible(&self, language: Language) -> String {
        self.compose(language, |_| None, false).0
    }

    /// Заменяет ссылочные конструкции подписями и запоминает позиции в видимом тексте.
    fn compose(
        &self,
        language: Language,
        member_name: impl Fn(Uuid) -> Option<String>,
        time_chips: bool,
    ) -> (String, Vec<VisibleReference>) {
        let mut visible = String::new();
        let mut targets = Vec::new();
        let mut cursor = 0;
        for link in &self.references {
            if link.range.start < cursor {
                continue;
            }
            visible.push_str(&self.source[cursor..link.range.start]);
            let start = visible.len();
            let reserved = time_chips && matches!(link.target, Some(Target::Time(_)));
            if reserved {
                // Левый отступ резервирует место для часов в общей раскладке GPUI.
                visible.push_str(TIME_CHIP_LEADING);
            }
            visible.push_str(&link.caption(language, &member_name));
            if reserved {
                visible.push_str(TIME_CHIP_TRAILING);
            }
            targets.push(VisibleReference {
                original: link.range.clone(),
                display: start..visible.len(),
                target: link.target.clone(),
                exact: false,
            });
            cursor = link.range.end;
        }
        visible.push_str(&self.source[cursor..]);
        (visible, targets)
    }

    /// Собирает видимый Markdown в той же строке, сохраняя источник действий и выделения.
    fn compose_markdown(
        &self,
        document: &MarkdownDocument,
        owner_range: Range<usize>,
        language: Language,
        member_name: impl Fn(Uuid) -> Option<String>,
        time_chips: bool,
        palette: Palette,
    ) -> (
        String,
        Vec<VisibleReference>,
        Vec<(Range<usize>, HighlightStyle)>,
    ) {
        let mut visible = String::new();
        let mut targets = Vec::new();
        let mut highlights = Vec::new();
        let mut cursor = owner_range.start;
        for link in &self.references {
            let link_range =
                owner_range.start + link.range.start..owner_range.start + link.range.end;
            if link_range.start < cursor || link_range.end > owner_range.end {
                continue;
            }
            append_markdown_slice(
                document,
                owner_range.start,
                &self.source,
                cursor..link_range.start,
                &mut visible,
                &mut targets,
                &mut highlights,
            );
            let style_start = visible.len();
            if time_chips && matches!(link.target, Some(Target::Time(_))) {
                visible.push_str(TIME_CHIP_LEADING);
            }
            let caption = link.caption(language, &member_name);
            visible.push_str(&caption);
            if time_chips && matches!(link.target, Some(Target::Time(_))) {
                visible.push_str(TIME_CHIP_TRAILING);
            }
            let display = style_start..visible.len();
            targets.push(VisibleReference {
                original: link.range.clone(),
                display: display.clone(),
                target: link.target.clone(),
                exact: false,
            });
            let label_runs = link
                .label_range
                .as_ref()
                .filter(|_| caption == link.label)
                .map(|range| {
                    document.visible_runs_in(
                        owner_range.start + range.start..owner_range.start + range.end,
                    )
                })
                .filter(|runs| {
                    // При схлопнутых пробелах исходные байты уже не совпадают с подписью.
                    runs.iter()
                        .try_fold(&visible[display.clone()], |rest, run| {
                            rest.strip_prefix(run.text.as_ref())
                        })
                        .is_some_and(str::is_empty)
                });
            if let Some(runs) = label_runs {
                let mut display_cursor = display.start;
                for run in runs {
                    let end = display_cursor + run.text.len();
                    if display_cursor < end
                        && let Some(style) =
                            markdown_highlight(document, run.source_range.clone(), palette)
                    {
                        highlights.push((display_cursor..end, style));
                    }
                    display_cursor = end;
                }
            } else if let Some(style) = markdown_highlight(document, link_range.clone(), palette) {
                highlights.push((display, style));
            }
            cursor = link_range.end;
        }
        append_markdown_slice(
            document,
            owner_range.start,
            &self.source,
            cursor..owner_range.end,
            &mut visible,
            &mut targets,
            &mut highlights,
        );
        (visible, targets, highlights)
    }

    /// Измеряет естественную ширину текста и оставляет ссылки и выделение в общей разметке.
    pub(super) fn render(
        &self,
        input: InlineRender<'_>,
        window: &Window,
    ) -> (Stateful<Div>, TextLayout) {
        let InlineRender {
            id,
            row,
            palette,
            language,
            conversation,
            names,
            selection,
            metadata,
            markdown,
        } = input;
        let source_length = self.source.len();
        let (visible, targets, markdown_highlights) = markdown.map_or_else(
            || {
                let (visible, targets) = self.compose(language, |user| names.get(user), true);
                (visible, targets, Vec::new())
            },
            |(document, range)| {
                self.compose_markdown(
                    document,
                    range,
                    language,
                    |user| names.get(user),
                    true,
                    palette,
                )
            },
        );
        let visible = SharedString::from(visible);
        let has_selection = selection.is_some();
        let selection_range = selection.as_ref().and_then(|selection| {
            let range = selection.controls.source_range(
                row,
                selection.body,
                selection.offset..selection.offset + self.source.len(),
            )?;
            Some(display_position(&targets, range.start)..display_position(&targets, range.end))
        });
        let highlights: Vec<_> = combine_highlights(
            markdown_highlights,
            highlight_ranges(&targets, palette, selection_range.clone()),
        )
        .collect();
        let mut base = text_role(palette, TextRole::Body);
        let (styled, width) = measure_styled_text(
            visible.clone(),
            highlights.iter().cloned(),
            &mut base,
            window,
            metadata,
        );
        let layout = styled.layout().clone();
        let targets = Rc::new(targets);
        let hints = targets.clone();
        let mut widget =
            InteractiveText::new((id.clone(), "runs"), styled).tooltip(move |position, _, cx| {
                let Some(Target::Time(time)) = &hints
                    .iter()
                    .find(|link| link.display.contains(&position))?
                    .target
                else {
                    return None;
                };
                let zone = format_local_time_zone(time, language.code());
                let hint = time_zone_hint(language, &zone);
                Some(tooltip(palette, hint.into(), cx))
            });
        let debug_id = id.to_string();
        let mut text = base
            .id(id)
            .min_w_0()
            .max_w_full()
            .debug_selector(move || debug_id.clone());
        let chip_ranges: Vec<_> = targets
            .iter()
            .filter(|link| matches!(link.target, Some(Target::Time(_))))
            .map(|link| link.display.clone())
            .collect();
        if !chip_ranges.is_empty() {
            text = text
                .relative()
                // InteractiveText перерисовывает переходы между знаками. При выходе за весь текст это делает обёртка.
                .on_hover(|_, window, _| window.refresh())
                .child(time_chip_backgrounds(
                    layout.clone(),
                    visible.clone(),
                    chip_ranges,
                    selection_range,
                    palette,
                ));
        }
        if let Some(selection) = &selection {
            let controls = selection.controls.clone();
            let body = selection.body.clone();
            let offset = selection.offset;
            let allowed_range = selection.allowed_range.clone().unwrap_or(0..body.len());
            let click_allowed = allowed_range.clone();
            let drag_allowed = allowed_range;
            let click_map = targets.clone();
            let click_layout = layout.clone();
            let click_text = visible.clone();
            let drag_map = targets.clone();
            let drag_layout = layout.clone();
            let drag_text = visible.clone();
            let drag = controls.clone();
            text = text
                .cursor(gpui::CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |event, window, _| {
                    let byte = byte_at(&click_layout, &click_text, event.position);
                    controls.start_selection_in(
                        row,
                        body.clone(),
                        click_allowed.clone(),
                        offset + original_position(&click_map, byte).min(source_length),
                        window,
                    );
                })
                .on_mouse_move(move |event, window, _| {
                    if event.dragging() {
                        let byte = byte_at(&drag_layout, &drag_text, event.position);
                        drag.extend_selection_in(
                            row,
                            drag_allowed.clone(),
                            offset + original_position(&drag_map, byte).min(source_length),
                            window,
                        );
                    }
                });
        }
        if let Some(conversation) = conversation.cloned() {
            let open = conversation.clone();
            let clicks: Vec<_> = targets
                .iter()
                .filter_map(|link| Some((link.display.clone(), link.target.clone()?)))
                .collect();
            let selection =
                selection.map(|selection| (selection.controls.clone(), selection.body.clone()));
            widget = widget.on_click(
                clicks.iter().map(|(range, _)| range.clone()).collect(),
                move |index, window, cx| {
                    if selection
                        .as_ref()
                        .is_some_and(|(controls, body)| controls.has_selection(row, body))
                    {
                        return;
                    }
                    let _ = open.update(cx, |view, cx| {
                        view.activate_inline_reference(row, &clicks[index].1, window, cx);
                    });
                },
            );
            let mouse_layout = layout.clone();
            text = text.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                let Some(Target::Url(url)) = mouse_layout
                    .index_for_position(event.position)
                    .ok()
                    .and_then(|byte| targets.iter().find(|link| link.display.contains(&byte)))
                    .and_then(|link| link.target.as_ref())
                else {
                    return;
                };
                let _ = conversation.update(cx, |view, cx| {
                    view.open_message_menu(
                        row,
                        event.position,
                        MenuHit::Link(url.clone()),
                        window,
                        cx,
                    );
                });
                cx.stop_propagation();
            });
        }
        let text = text.child(if let Some(metadata) = metadata {
            metadata.wrap(widget, visible, highlights)
        } else {
            widget.into_any_element()
        });
        let content = if has_selection {
            gpui::div()
                .id(SharedString::from(format!("history-reply-wrapper-{row}")))
                .min_w_0()
                .max_w_full()
                .child(text)
                .debug_selector(move || format!("history-reply-body-{row}"))
        } else {
            text
        };
        (content.w(width).flex_shrink_0(), layout)
    }
}

/// Готовит оформленный текст и измеряет его самую широкую строку до переноса.
pub(super) fn measure_styled_text(
    text: SharedString,
    highlights: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    base: &mut Div,
    window: &Window,
    metadata: Option<MessageMetadataSize>,
) -> (StyledText, Pixels) {
    let mut style = window.text_style();
    if let Some(refinement) = base.text_style() {
        style.refine(refinement);
    }
    let mut runs = Vec::new();
    let mut valid_highlights = Vec::new();
    let mut offset = 0;
    for (range, highlight) in highlights {
        if range.start < offset
            || range.start >= range.end
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            continue;
        }
        if offset < range.start {
            runs.push(style.to_run(range.start - offset));
        }
        runs.push(style.clone().highlight(highlight).to_run(range.len()));
        offset = range.end;
        valid_highlights.push((range, highlight));
    }
    if offset < text.len() {
        runs.push(style.to_run(text.len() - offset));
    }
    // Собственная ширина не зависит от пробного замера Taffy. Родитель ограничит
    // её доступным местом, а GPUI перенесёт эти же глифы при отрисовке.
    let font_size = style.font_size.to_pixels(window.rem_size());
    let lines = window
        .text_system()
        .shape_text(text.clone(), font_size, &runs, None, None)
        .unwrap_or_default();
    let width = lines
        .iter()
        .fold(px(0.), |width, line| width.max(line.width()))
        .ceil();
    let width = metadata.map_or(width, |metadata| {
        let last_line = lines.last().map_or(px(0.), |line| line.width().ceil());
        width.max(metadata.trailing_width(last_line))
    });
    // GPUI применит те же диапазоны уже при раскладке. Так и текст, и резерв
    // времени получат общий унаследованный стиль, даже если он изменился после render.
    (StyledText::new(text).with_highlights(valid_highlights), width)
}

/// Рисует подложки и часы под глифами после того, как GPUI разложил текст по строкам.
fn time_chip_backgrounds(
    layout: TextLayout,
    text: SharedString,
    ranges: Vec<Range<usize>>,
    selection: Option<Range<usize>>,
    palette: Palette,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, cx| {
            let hovered = layout.index_for_position(window.mouse_position()).ok();
            for range in &ranges {
                let background = if selection
                    .as_ref()
                    .is_some_and(|span| span.contains(&range.start))
                {
                    palette.accent_soft
                } else if hovered.is_some_and(|index| range.contains(&index)) {
                    palette.card_hover
                } else {
                    palette.surface
                };
                for (bounds, show_clock) in time_chip_bounds(&layout, &text, range) {
                    window.paint_quad(quad(
                        bounds,
                        Corners::all(TIME_CHIP_RADIUS),
                        background,
                        Edges::all(px(1.)),
                        palette.border,
                        BorderStyle::default(),
                    ));
                    if show_clock && bounds.size.width >= TIME_CHIP_ICON + px(2.) {
                        let icon = Bounds::new(
                            point(
                                bounds.left() + px(5.),
                                bounds.center().y - TIME_CHIP_ICON / 2.,
                            ),
                            Size::new(TIME_CHIP_ICON, TIME_CHIP_ICON),
                        );
                        let _ = window.paint_svg(
                            icon,
                            Icon::MessageTime.path().into(),
                            Default::default(),
                            palette.text,
                            cx,
                        );
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Пересекает байты плашки с переносами GPUI, чтобы фон не заходил на соседний текст.
fn time_chip_bounds(
    layout: &TextLayout,
    text: &str,
    range: &Range<usize>,
) -> Vec<(Bounds<Pixels>, bool)> {
    let Some(line) = layout.line_layout_for_index(range.start) else {
        return Vec::new();
    };
    let start = text[..range.start]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let Some(origin) = layout.position_for_index(start) else {
        return Vec::new();
    };
    let height = layout.line_height();
    let chip = range.start - start..range.end - start;
    let unwrapped = &line.unwrapped_layout;
    let ends = line
        .wrap_boundaries()
        .iter()
        .map(|boundary| unwrapped.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index)
        .chain([line.len()]);
    let mut bounds = Vec::new();
    let mut start = 0;
    for (row, end) in ends.enumerate() {
        let from = chip.start.max(start);
        let to = chip.end.min(end);
        // Если узкая строка вмещает лишь отступ, начинаем рисовать с самой подписи.
        if from < to
            && to > chip.start + TIME_CHIP_LEADING.len()
            && from < chip.end - TIME_CHIP_TRAILING.len()
        {
            let row_left = unwrapped.x_for_index(start);
            let left = unwrapped.x_for_index(from);
            let right = unwrapped.x_for_index(to);
            let bounds_for_row = Bounds::new(
                point(origin.x + left - row_left, origin.y + height * row + px(1.)),
                Size::new(right - left, height - px(2.)),
            );
            bounds.push((bounds_for_row, from == chip.start));
        }
        if chip.end <= end {
            break;
        }
        start = end;
    }
    bounds
}

/// Возвращает исходный байт у курсора. Выделение включает ссылку целиком либо оставляет её снаружи.
fn original_position(targets: &[VisibleReference], shown: usize) -> usize {
    map_position(targets, shown, |link| (&link.display, &link.original))
}

/// Возвращает видимый байт у начала или конца сохранённого выделения.
fn display_position(targets: &[VisibleReference], original: usize) -> usize {
    map_position(targets, original, |link| (&link.original, &link.display))
}

/// Пересчитывает разницу после каждой законченной ссылки, оставляя соседние байты текста точными.
fn map_position(
    targets: &[VisibleReference],
    position: usize,
    ranges: impl Fn(&VisibleReference) -> (&Range<usize>, &Range<usize>),
) -> usize {
    let mut previous = (0, 0);
    for link in targets {
        let (from, to) = ranges(link);
        if from.is_empty() && position == from.start {
            previous = (from.end, to.end);
            continue;
        }
        if position <= from.start {
            break;
        }
        if position < from.end {
            return if position - from.start < from.end - position {
                if link.exact && from.len() == to.len() {
                    to.start + position - from.start
                } else {
                    to.start
                }
            } else {
                if link.exact && from.len() == to.len() {
                    to.start + position - from.start
                } else {
                    to.end
                }
            };
        }
        previous = (from.end, to.end);
    }
    previous.1 + (position - previous.0)
}

/// Добавляет разобранный участок и его позиционную связь с исходным Markdown.
fn append_markdown_slice(
    document: &MarkdownDocument,
    owner_offset: usize,
    source: &str,
    range: Range<usize>,
    visible: &mut String,
    targets: &mut Vec<VisibleReference>,
    highlights: &mut Vec<(Range<usize>, HighlightStyle)>,
) {
    let runs = document.visible_runs_in(range.clone());
    if runs.is_empty() {
        // Если разбор не дал текстовых узлов, диапазон содержит только Markdown-разделители.
        // Не показываем их как будто это обычный текст; выделение остаётся нулевой видимой ширины.
        targets.push(VisibleReference {
            original: range.start.saturating_sub(owner_offset)
                ..range.end.saturating_sub(owner_offset),
            display: visible.len()..visible.len(),
            target: None,
            exact: false,
        });
        return;
    }
    let mut cursor = range.start;
    for run in runs {
        let source_start = run.source_range.start.max(range.start);
        let source_end = run.source_range.end.min(range.end);
        if cursor < source_start {
            targets.push(VisibleReference {
                original: cursor - owner_offset..source_start - owner_offset,
                display: visible.len()..visible.len(),
                target: None,
                exact: false,
            });
        }
        let display_start = visible.len();
        if let Some(kind) = run.break_kind {
            match kind {
                MarkdownBreak::Paragraph => visible.push_str("\n\n"),
                MarkdownBreak::Hard | MarkdownBreak::Soft => visible.push('\n'),
            }
            targets.push(VisibleReference {
                original: source_start.saturating_sub(owner_offset)
                    ..source_end.saturating_sub(owner_offset),
                display: display_start..visible.len(),
                target: None,
                exact: false,
            });
            cursor = cursor.max(source_end);
            continue;
        }
        if run.kind == MarkdownTokenKind::Synthetic {
            visible.push_str(&run.text);
            targets.push(VisibleReference {
                original: source_start.saturating_sub(owner_offset)
                    ..source_end.saturating_sub(owner_offset),
                display: display_start..visible.len(),
                target: None,
                exact: false,
            });
            cursor = cursor.max(source_end);
            continue;
        }
        let local_start = source_start.saturating_sub(owner_offset);
        let local_end = source_end.saturating_sub(owner_offset);
        if let Some(raw) = source.get(local_start..local_end) {
            let mut source_cursor = source_start;
            for (source_range, text, exact) in mapped_markdown_segments(raw, source_start, run.kind)
            {
                if source_cursor < source_range.start {
                    targets.push(VisibleReference {
                        original: source_cursor - owner_offset..source_range.start - owner_offset,
                        display: visible.len()..visible.len(),
                        target: None,
                        exact: false,
                    });
                }
                let shown_start = visible.len();
                visible.push_str(&text);
                targets.push(VisibleReference {
                    original: source_range.start.saturating_sub(owner_offset)
                        ..source_range.end.saturating_sub(owner_offset),
                    display: shown_start..visible.len(),
                    target: None,
                    exact,
                });
                source_cursor = source_range.end;
            }
            if source_cursor < source_end {
                targets.push(VisibleReference {
                    original: source_cursor - owner_offset..source_end - owner_offset,
                    display: visible.len()..visible.len(),
                    target: None,
                    exact: false,
                });
            }
        }
        let display = display_start..visible.len();
        if display_start < visible.len() && (run.bold || run.italic || run.strike || run.code) {
            highlights.push((
                display.clone(),
                HighlightStyle {
                    font_weight: run.bold.then_some(gpui::FontWeight::BOLD),
                    font_style: run.italic.then_some(gpui::FontStyle::Italic),
                    strikethrough: run.strike.then_some(gpui::StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..HighlightStyle::default()
                },
            ));
        }
        cursor = cursor.max(source_end);
    }
    if cursor < range.end {
        targets.push(VisibleReference {
            original: cursor - owner_offset..range.end - owner_offset,
            display: visible.len()..visible.len(),
            target: None,
            exact: false,
        });
    }
}

/// Делит токен на точные символы и преобразования, чтобы выделение не смещалось через весь run.
fn mapped_markdown_segments(
    source: &str,
    offset: usize,
    kind: MarkdownTokenKind,
) -> Vec<(Range<usize>, String, bool)> {
    let mut segments = Vec::new();
    let mut cursor = 0;
    let mut line_start = true;
    while cursor < source.len() {
        let rest = &source[cursor..];
        if matches!(kind, MarkdownTokenKind::Plain | MarkdownTokenKind::ImageAlt)
            && matches!(rest.as_bytes()[0], b' ' | b'\t')
        {
            let length = rest
                .bytes()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .count();
            // В абзаце серия пробелов занимает одно место, а выделение сохраняет все исходные байты.
            segments.push((
                offset + cursor..offset + cursor + length,
                " ".to_owned(),
                length == 1 && rest.starts_with(' '),
            ));
            cursor += length;
            continue;
        }
        if kind == MarkdownTokenKind::IndentedCode && line_start {
            let indent = rest
                .bytes()
                .take_while(|byte| *byte == b' ')
                .take(4)
                .count();
            if indent == 4 {
                cursor += indent;
                line_start = false;
                continue;
            }
            line_start = false;
        }
        if matches!(kind, MarkdownTokenKind::Plain | MarkdownTokenKind::ImageAlt)
            && let Some((length, decoded)) = decode_markdown_entity(rest)
        {
            segments.push((offset + cursor..offset + cursor + length, decoded, false));
            cursor += length;
            continue;
        }
        if matches!(kind, MarkdownTokenKind::Plain | MarkdownTokenKind::ImageAlt)
            && rest.starts_with('\\')
        {
            let next = rest[1..].chars().next();
            if let Some(character) = next.filter(char::is_ascii_punctuation) {
                let length = 1 + character.len_utf8();
                segments.push((
                    offset + cursor..offset + cursor + length,
                    character.to_string(),
                    false,
                ));
                cursor += length;
                continue;
            }
        }
        let character = rest.chars().next().expect("nonempty token remainder");
        let length = character.len_utf8();
        if character == '\r' && rest.starts_with("\r\n") {
            let value = if matches!(kind, MarkdownTokenKind::InlineCode) {
                " "
            } else {
                "\n"
            };
            segments.push((
                offset + cursor..offset + cursor + 2,
                value.to_owned(),
                false,
            ));
            cursor += 2;
            line_start = kind == MarkdownTokenKind::IndentedCode;
        } else if character == '\n' && kind == MarkdownTokenKind::InlineCode {
            segments.push((offset + cursor..offset + cursor + 1, " ".to_owned(), false));
            cursor += 1;
            line_start = false;
        } else {
            segments.push((
                offset + cursor..offset + cursor + length,
                character.to_string(),
                true,
            ));
            cursor += length;
            line_start = kind == MarkdownTokenKind::IndentedCode && character == '\n';
        }
    }
    segments
}

/// Возвращает одну CommonMark-сущность и её декодированный символ.
fn decode_markdown_entity(source: &str) -> Option<(usize, String)> {
    let end = source.find(';')?;
    let entity = source.get(1..end)?;
    let decoded = if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        markdown::decode_numeric(hex, 16)
    } else if let Some(decimal) = entity.strip_prefix('#') {
        markdown::decode_numeric(decimal, 10)
    } else {
        markdown::decode_named(entity, true)?
    };
    Some((end + 1, decoded))
}

/// Наследует видимое оформление ссылки от общего Markdown-разбора.
fn markdown_highlight(
    document: &MarkdownDocument,
    range: Range<usize>,
    palette: Palette,
) -> Option<HighlightStyle> {
    let mut style = HighlightStyle::default();
    for format in document.formats_in(range) {
        style.font_weight = format
            .bold
            .then_some(gpui::FontWeight::BOLD)
            .or(style.font_weight);
        style.font_style = format
            .italic
            .then_some(gpui::FontStyle::Italic)
            .or(style.font_style);
        style.strikethrough = format
            .strike
            .then_some(gpui::StrikethroughStyle {
                thickness: px(1.),
                color: None,
            })
            .or(style.strikethrough);
        style.background_color = format
            .code
            .then_some(palette.surface.opacity(0.55))
            .or(style.background_color);
    }
    (style != HighlightStyle::default()).then_some(style)
}

/// Разводит пересекающиеся выделение и оформление ссылки по неперекрывающимся частям.
fn highlight_ranges(
    targets: &[VisibleReference],
    palette: Palette,
    selection: Option<Range<usize>>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let active = targets
        .iter()
        .filter(|link| link.target.is_some() && !link.display.is_empty());
    let mut breaks: Vec<_> = active
        .clone()
        .flat_map(|link| [link.display.start, link.display.end])
        .collect();
    if let Some(range) = &selection {
        breaks.extend([range.start, range.end]);
    }
    breaks.sort_unstable();
    breaks.dedup();
    let mut links = active.peekable();
    let mut styles = Vec::new();
    for pair in breaks.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        while links.peek().is_some_and(|link| link.display.end <= start) {
            links.next();
        }
        let link = links
            .peek()
            .filter(|link| link.display.contains(&start))
            .and_then(|link| link.target.as_ref());
        let selected = selection
            .as_ref()
            .is_some_and(|range| range.contains(&start));
        if selected || link.is_some() {
            let mut style = link
                .map(|target| link_style(target, palette))
                .unwrap_or_default();
            style.background_color =
                (selected && !matches!(link, Some(Target::Time(_)))).then_some(palette.accent_soft);
            styles.push((start..end, style));
        }
    }
    styles
}

/// Помечает ссылку цветом и подчёркиванием в рамках одной роли текста.
fn link_style(target: &Target, palette: Palette) -> HighlightStyle {
    HighlightStyle {
        color: Some(if matches!(target, Target::Time(_)) {
            palette.text
        } else {
            palette.accent
        }),
        underline: (!matches!(target, Target::User { .. } | Target::Time(_))).then_some(
            UnderlineStyle {
                thickness: px(1.),
                ..UnderlineStyle::default()
            },
        ),
        ..HighlightStyle::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Показывает обычные и тихие упоминания, веб-ссылку и безопасную подпись неизвестной схемы.
    #[test]
    fn references_compose_text_without_exposing_destinations() {
        let id = Uuid::from_u128(6);
        let source = format!(
            "До [Аня](urn:user:{id}) и [Борис](urn:user:{id} \"silent\") <@{id}> [сайт](urn:url:https://example.com) [битая](urn:topic:x) после"
        );
        let links = open_references(&source);
        let inline = InlineText::new(SharedString::from(source.clone()), 0, &links).unwrap();
        let (shown, targets) = inline.compose(
            Language::Ru,
            |id| (id == Uuid::from_u128(6)).then(|| "Из каталога".into()),
            false,
        );
        assert_eq!(shown, "До @Аня и Борис @Из каталога сайт битая после");
        assert_eq!(
            targets
                .iter()
                .filter(|target| target.target.is_some())
                .count(),
            4
        );
        assert_eq!(
            original_position(&targets, shown.find("после").unwrap()),
            source.find("после").unwrap()
        );
        let mention = &targets[0];
        assert_eq!(
            &source[original_position(&targets, mention.display.start)
                ..original_position(&targets, mention.display.end)],
            format!("[Аня](urn:user:{id})")
        );
    }

    /// Резервирует часы только в истории и оставляет кликабельной всю плашку.
    #[test]
    fn time_chip_preserves_source_ranges_and_plain_preview() {
        let source = "До urn:time:2026-10-13T10:02:00Z после";
        let inline = InlineText::new(source.into(), 0, &open_references(source)).unwrap();
        let (shown, targets) = inline.compose(Language::Ru, |_| None, true);
        let chip = &targets[0];
        let chip_text = &shown[chip.display.clone()];
        assert!(chip_text.starts_with(TIME_CHIP_LEADING));
        assert!(chip_text.ends_with(TIME_CHIP_TRAILING));
        assert!(matches!(chip.target, Some(Target::Time(_))));
        assert_eq!(
            inline.visible(Language::Ru),
            format!("До {} после", chip_text.trim())
        );
        assert_eq!(
            original_position(&targets, chip.display.start),
            chip.original.start
        );
        assert_eq!(
            original_position(&targets, chip.display.end),
            chip.original.end
        );
    }

    #[cfg(feature = "gpui-test")]
    /// Раскладывает длинную дату в реальном узком тексте и оставляет часы у первого слова.
    #[gpui::test]
    fn wrapped_time_chip_keeps_one_clock_with_its_caption(cx: &mut gpui::TestAppContext) {
        /// Одна строка истории в узкой колонке для измерения плашки.
        struct NarrowBubble {
            inline: InlineText,         // Исходный текст с абсолютным временем.
            layout: Option<TextLayout>, // Раскладка GPUI из видимого кадра.
        }

        impl Render for NarrowBubble {
            /// Выводит бабл на том же пути, что и история.
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let (inline, layout) = self.inline.render(
                    InlineRender {
                        id: "narrow-time-chip".into(),
                        row: Uuid::nil(),
                        palette: Palette::for_window(window, cx),
                        language: Language::En,
                        conversation: None,
                        names: &MentionNames::default(),
                        selection: None,
                        metadata: None,
                        markdown: None,
                    },
                    window,
                );
                self.layout = Some(layout);
                gpui::div().w(px(100.)).child(inline)
            }
        }

        let source = "Before\nA urn:time:2026-10-13T10:02:45Z after";
        let (bubble, ui) = cx.add_window_view(|_, _| NarrowBubble {
            inline: InlineText::new(source.into(), 0, &open_references(source)).unwrap(),
            layout: None,
        });
        ui.read(|app| {
            let bubble = bubble.read(app);
            let (shown, targets) = bubble.inline.compose(Language::En, |_| None, true);
            let layout = bubble.layout.as_ref().unwrap();
            let chip = time_chip_bounds(layout, &shown, &targets[0].display);
            assert!(chip.len() > 1, "дата занимает несколько строк");
            assert!(chip[0].1, "часы помещаются вместе с первым словом даты");
            let caption = layout
                .position_for_index(targets[0].display.start + TIME_CHIP_LEADING.len())
                .expect("начало подписи");
            let gap = caption.x - (chip[0].0.left() + px(5.) + TIME_CHIP_ICON);
            assert!(gap >= px(4.), "отступ после часов: {gap:?}");

            assert!(chip[1..].iter().all(|(_, clock)| !clock));
            assert!(chip[0].0.top() > layout.bounds().top());
        });
    }

    /// Оставляет код и экранированное время в исходном Markdown, переводя только видимый момент.
    #[test]
    fn localizes_copied_times_only_in_rendered_markdown() {
        let source = "`urn:time:2026-10-13T10:02:00Z` и urn:time:2026-10-13T10:02:00Z";
        let copied = localize_copied_times(source.to_owned(), Language::Ru);
        assert!(copied.starts_with("`urn:time:2026-10-13T10:02:00Z` и "));
        assert_eq!(copied.matches("urn:time:").count(), 1);
    }

    /// Не показывает Markdown-разделители, если у исходного диапазона нет видимых узлов.
    #[test]
    fn markdown_only_delimiters_do_not_fall_back_to_raw_source() {
        let source = "[](https://example.com)";
        let document = MarkdownDocument::new(source, &[]);
        let mut visible = String::new();
        let mut targets = Vec::new();
        let mut highlights = Vec::new();

        append_markdown_slice(
            &document,
            0,
            source,
            0..source.len(),
            &mut visible,
            &mut targets,
            &mut highlights,
        );

        assert!(visible.is_empty());
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].original, 0..source.len());
        assert!(targets[0].display.is_empty());
        assert!(highlights.is_empty());
    }

    /// Оставляет точную привязку выделения вокруг entity и нормализованного code span.
    #[test]
    fn markdown_source_mapping_stays_exact_after_transformed_tokens() {
        let source = "before &amp; after `left\nright` tail";
        let document = MarkdownDocument::new(source, &[]);
        let mut visible = String::new();
        let mut targets = Vec::new();
        let mut highlights = Vec::new();

        append_markdown_slice(
            &document,
            0,
            source,
            0..source.len(),
            &mut visible,
            &mut targets,
            &mut highlights,
        );

        assert_eq!(visible, "before & after left right tail");
        for needle in ["before", "after", "right", "tail"] {
            let display = visible.find(needle).unwrap();
            let original = source.find(needle).unwrap();
            assert_eq!(original_position(&targets, display), original, "{needle}");
        }

        let indented = "    first\n    second";
        let document = MarkdownDocument::new(indented, &[]);
        let mut shown = String::new();
        let mut mapped = Vec::new();
        append_markdown_slice(
            &document,
            0,
            indented,
            0..indented.len(),
            &mut shown,
            &mut mapped,
            &mut Vec::new(),
        );
        assert_eq!(shown, "first\nsecond");
        assert_eq!(
            original_position(&mapped, shown.find("second").unwrap()),
            indented.find("second").unwrap()
        );
    }

    /// Схлопывает пробелы в абзаце и сохраняет исходные границы выделения, NBSP и отступы кода.
    #[test]
    fn markdown_collapses_paragraph_spacing_with_source_mapping() {
        let source = "До  \t   после\u{a0}\u{a0}NBSP\n\n```\na  b\n```";
        let document = MarkdownDocument::new(source, &[]);
        let mut visible = String::new();
        let mut targets = Vec::new();
        append_markdown_slice(
            &document,
            0,
            source,
            0..source.len(),
            &mut visible,
            &mut targets,
            &mut Vec::new(),
        );

        assert!(visible.starts_with("До после\u{a0}\u{a0}NBSP"));
        assert!(visible.contains("a  b"));
        let original = source.find("после").unwrap();
        let display = visible.find("после").unwrap();
        let space_start = "До".len();
        assert_eq!(original_position(&targets, space_start), space_start);
        assert_eq!(original_position(&targets, display), original);
        assert_eq!(&source[space_start..original], "  \t   ");
        assert_eq!(display_position(&targets, original), display);
    }

    /// Привязывает стиль жирной ссылки к видимой подписи после схлопывания пробелов.
    #[test]
    fn markdown_link_style_uses_the_rendered_label_bounds() {
        let source = "[**а  б**](https://example.test)";
        let inline = InlineText::new(source.into(), 0, &open_references(source)).unwrap();
        let document = MarkdownDocument::new(source, &[]);
        let (shown, _, highlights) = inline.compose_markdown(
            &document,
            0..source.len(),
            Language::Ru,
            |_| None,
            true,
            Palette::for_mode(crate::gpui_client::ui::ThemeMode::Light),
        );

        assert_eq!(shown, "а б");
        assert!(highlights.iter().all(|(range, _)| {
            shown.is_char_boundary(range.start) && shown.is_char_boundary(range.end)
        }));
        assert!(highlights.iter().any(|(range, style)| {
            range == &(0..shown.len()) && style.font_weight == Some(gpui::FontWeight::BOLD)
        }));
    }
}
