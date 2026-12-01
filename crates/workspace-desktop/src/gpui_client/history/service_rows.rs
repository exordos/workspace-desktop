//! Группирует соседние служебные события и рисует сворачиваемый разделитель истории.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
};

use gpui::{App, Div, SharedString, Window, div, prelude::*, px};
use uuid::Uuid;

use super::{HistoryControls, KeyActionState, KeyServiceRow, Row};
use crate::gpui_client::ui::{Icon, Palette, TextRole, activate, label};

/// Выбор раскрытия, который переживает догрузку соседних событий.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Expansion {
    open: bool,    // Показываются ли сами события.
    manual: bool,  // Нажатие или переход важнее автоматического выбора.
    revision: u64, // Последний выбор одного типа побеждает при объединении групп.
}

/// Соседние служебные события, имеющие общий разделитель.
#[derive(Clone)]
pub(super) struct Group {
    pub range: Range<usize>, // Собственные индексы событий в списке, включая скрытые.
    render_key: usize,       // GPUI-ключ кнопки, который переживает смену первого UUID.
    choice: Option<Expansion>, // None для свернутой исторической группы.
}

impl Group {
    /// Сообщает, отображается ли содержимое под разделителем.
    pub fn expanded(&self) -> bool {
        self.choice.is_some_and(|choice| choice.open)
    }

    /// Сообщает, можно ли автоматически свернуть эту группу.
    pub fn automatic(&self) -> bool {
        self.choice
            .is_some_and(|choice| choice.open && !choice.manual)
    }
}

/// Находит группу элемента, сохраняя канонические индексы виртуального списка.
pub(super) fn group_at(groups: &[Group], index: usize) -> Option<&Group> {
    groups
        .get(groups.partition_point(|group| group.range.end <= index))
        .filter(|group| group.range.contains(&index))
}

/// Хранит ручной и автоматический выбор вместе с текущими диапазонами одного разговора.
#[derive(Default)]
pub(super) struct Groups {
    pub layout: Rc<Vec<Group>>,          // Копия диапазонов для прохода GPUI.
    preferred: HashMap<Uuid, Expansion>, // Выбор связан с участниками группы даже после догрузки.
    revision: u64,                       // Порядок нескольких операций внутри разговора.
    next_render_key: usize,              // Следующий свободный ключ кнопки в текущем разговоре.
    confirmed_tail: bool, // Последний снимок был на подтверждённом хвосте вне перехода.
}

impl Groups {
    /// Восстанавливает диапазоны по группам автора или служебных событий.
    pub fn rebuild(
        &mut self,
        rows: &[Row],
        previous: (&[Row], &HashMap<Uuid, usize>),
        previous_tail: Option<usize>,
        target: Option<Uuid>,
        confirmed_tail: bool,
    ) {
        let previous_tail = previous_tail.filter(|_| self.confirmed_tail && confirmed_tail);
        self.confirmed_tail = confirmed_tail;
        let mut layout = Vec::new();
        let mut claimed = HashSet::new();
        let mut start = 0;
        while let Some(row) = rows.get(start) {
            if row.service.is_none() {
                start += 1;
                continue;
            }
            let end = start
                + 1
                + rows[start + 1..]
                    .iter()
                    .take_while(|row| row.service.is_some() && !row.starts_group)
                    .count();
            let range = start..end;
            let members = &rows[range.clone()];
            let render_key = members
                .iter()
                .filter_map(|member| previous.1.get(&member.id))
                .filter_map(|&index| group_at(&self.layout, index))
                .filter(|group| {
                    let old_head = &previous.0[group.range.start];
                    old_head.topic == row.topic && old_head.date == row.date
                })
                .map(|group| group.render_key)
                .find(|&key| claimed.insert(key));
            let render_key = render_key.unwrap_or_else(|| {
                self.next_render_key += 1;
                self.next_render_key
            });
            let mut choice = members
                .iter()
                .filter_map(|row| self.preferred.get(&row.id).copied())
                .max_by_key(|choice| (choice.manual, choice.revision));
            if target.is_some_and(|id| members.iter().any(|row| row.id == id)) {
                choice = Some(self.next_expansion(true, true));
            } else if choice.is_none() && previous_tail.is_some_and(|tail| start > tail) {
                choice = Some(self.next_expansion(true, false));
            }
            if let Some(choice) = choice {
                self.remember(members, choice);
            }
            layout.push(Group {
                range,
                render_key,
                choice,
            });
            start = end;
        }
        self.layout = Rc::new(layout);
    }

    /// Разрешает автоматические изменения высот только на подтверждённом хвосте.
    pub fn confirmed_tail(&self) -> bool {
        self.confirmed_tail
    }

    /// Сбрасывает состояние хвоста при переоткрытии и сохраняет ручной выбор.
    pub fn reset_layout(&mut self) {
        self.layout = Rc::default();
        self.confirmed_tail = false;
        self.preferred.retain(|_, choice| choice.manual);
    }

    /// Сохраняет выбор для всей группы, возвращая её индексы для пересчёта высот.
    pub fn set(
        &mut self,
        rows: &[Row],
        index: usize,
        open: bool,
        manual: bool,
    ) -> Option<Range<usize>> {
        let group = group_at(&self.layout, index)?;
        let same = group.expanded() == open && !(manual && open && group.automatic());
        if same || (!manual && !group.automatic()) {
            return None;
        }
        let range = group.range.clone();
        let choice = self.next_expansion(open, manual);
        self.remember(&rows[range.clone()], choice);
        let groups = Rc::make_mut(&mut self.layout);
        let group_index = groups.partition_point(|group| group.range.end <= index);
        groups[group_index].choice = Some(choice);
        Some(range)
    }

    /// Исключает из раскладки события, уже представленные первым разделителем группы.
    pub fn hidden(&self, index: usize) -> bool {
        self.visible_index(index) != index
    }

    /// Использует видимый разделитель как опору для любого события свёрнутой группы.
    pub fn visible_index(&self, index: usize) -> usize {
        group_at(&self.layout, index)
            .filter(|group| !group.expanded())
            .map_or(index, |group| group.range.start)
    }

    /// Назначает следующий номер выбора внутри текущего разговора.
    fn next_expansion(&mut self, open: bool, manual: bool) -> Expansion {
        self.revision = self.revision.wrapping_add(1);
        Expansion {
            open,
            manual,
            revision: self.revision,
        }
    }

    /// Связывает выбор с каждым каноническим сообщением группы.
    fn remember(&mut self, rows: &[Row], choice: Expansion) {
        self.preferred
            .extend(rows.iter().map(|row| (row.id, choice)));
    }
}

/// Статусы разделителя в порядке приоритета действий.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Status {
    Unavailable,    // Экран не подтвердил состояние или доступное действие.
    Waiting,        // Запрос ожидает ответа или подтверждения.
    ActionRequired, // На устройстве есть подтверждённое действие.
}

/// Связывает открытые в окне запросы и подтверждённые ответы по точному размещению.
pub(super) fn reconcile_answers(rows: &mut [Row]) {
    let responses: HashSet<_> = rows
        .iter()
        .filter_map(|row| match row.service.as_ref()? {
            KeyServiceRow::Grant(target) | KeyServiceRow::Reject(target) if row.confirmed() => {
                Some((
                    row.topic,
                    target.request_message_uuid,
                    target.key_uuid,
                    target.recipient_device_id.clone(),
                ))
            }
            _ => None,
        })
        .collect();
    for row in rows {
        if let Some(KeyServiceRow::Request {
            key,
            device,
            answered,
            ..
        }) = &mut row.service
        {
            *answered = responses.contains(&(row.topic, row.id, *key, device.clone()));
        }
    }
}

/// Подбирает общий статус из уже принятых данным экраном разрешений.
pub(super) fn status(rows: &[Row], controls: &HistoryControls) -> Option<Status> {
    rows.iter()
        .filter_map(|row| match row.service.as_ref()? {
            KeyServiceRow::Request { answered, .. } => match controls.key_actions.get(&row.id) {
                Some(KeyActionState::Running(_) | KeyActionState::Waiting(_)) => {
                    Some(Status::Waiting)
                }
                Some(KeyActionState::ReplySent(_) | KeyActionState::Rejected) => None,
                _ if controls
                    .key_permissions
                    .get(&row.id)
                    .is_some_and(|rights| rights.grant || rights.reject) =>
                {
                    Some(Status::ActionRequired)
                }
                _ if *answered => None,
                _ if row.own && controls.key_device.is_some() => Some(Status::Waiting),
                _ => Some(Status::Unavailable),
            },
            KeyServiceRow::Reject(_) | KeyServiceRow::Announced
                if controls.key_device.is_none() =>
            {
                Some(Status::Unavailable)
            }
            _ => None,
        })
        .max()
}

/// Рисует общий разделитель с одной кнопкой для мыши и клавиатуры.
pub(super) fn summary(
    id: Uuid,
    group: &Group,
    rows: &[Row],
    palette: Palette,
    controls: &HistoryControls,
) -> Div {
    let status = status(rows, controls);
    let notice = status == Some(Status::ActionRequired);
    let text_color = if notice {
        palette.unread
    } else {
        palette.text_muted
    };
    let line_color = if notice {
        palette.unread.opacity(0.3)
    } else {
        palette.border
    };
    let locale = controls.locale;
    let count = locale.plural(
        "desktop.messenger.history.serviceEventCount",
        group.range.len() as u64,
    );
    let status = status.map(|value| {
        locale.tr(match value {
            Status::ActionRequired => "desktop.messenger.history.serviceActionRequired",
            Status::Waiting => "desktop.messenger.history.serviceWaiting",
            Status::Unavailable => "desktop.messenger.history.serviceUnavailable",
        })
    });
    let chevron = if group.expanded() {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mut button = div()
        .id(gpui::ElementId::named_usize(
            "service-history-toggle",
            group.render_key,
        ))
        .min_h(px(28.))
        .min_w_0()
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .gap_3()
        .rounded_sm()
        .border_1()
        .border_color(gpui::transparent_black())
        .child(chevron.element(px(12.), text_color))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap_1()
                .child(label(palette, TextRole::Caption, count).text_color(text_color))
                .children(status.map(|status| {
                    label(
                        palette,
                        TextRole::Caption,
                        SharedString::from(format!("· {status}")),
                    )
                    .text_color(text_color)
                    .debug_selector(move || format!("history-service-status-{id}"))
                })),
        )
        .debug_selector(move || format!("history-service-toggle-{id}"));
    if let Some(conversation) = controls.conversation.clone() {
        let expanded = group.expanded();
        button = activate(
            button.hover(|style| style.bg(palette.card_hover)),
            None,
            palette,
            move |_: &mut Window, app: &mut App| {
                let _ = conversation.update(app, |view, cx| {
                    if view.viewport.change_service_group(id, !expanded, true) {
                        cx.notify();
                    }
                });
            },
        );
    }
    let line = || div().h(px(1.)).flex_1().bg(line_color);
    div()
        .w_full()
        .px(px(4.)) // Остальные 12 px уже даёт строка истории.
        .py_1()
        .flex()
        .items_center()
        .gap_2()
        .child(line())
        .child(button)
        .child(line())
        .debug_selector(move || format!("history-service-divider-{id}"))
}
