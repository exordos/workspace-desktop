//! Переносит подтверждённое расписание между экранами одного входа.
//! Снимок хранит каталог, выбор пользователя и ограниченный кэш периодов.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use chrono::NaiveDate;
use gpui::Context;
use uuid::Uuid;

use super::{
    AccountSession, CalendarEvent, CalendarMode, CalendarSource, ConfirmedRange, LiveCalendar,
    RangeKey, RangeSlot,
};

/// Данные расписания одного активного входа для возврата после смены раздела.
pub(in crate::gpui_client::client) struct CalendarPageSnapshot {
    session: AccountSession, // Владелец и поколение входа, которому принадлежат данные.
    date: NaiveDate,         // Последняя дата с подтверждённым видимым диапазоном.
    mode: CalendarMode,      // Режим, в котором открыт подтверждённый диапазон.
    calendars: Vec<CalendarSource>, // Подтверждённый каталог с пользовательской видимостью.
    catalog_fresh_until: Instant, // До какого момента каталог можно открыть без сверки.
    catalog_unlisted: HashSet<Uuid>, // Проверенные UUID календарей, которых не было в каталоге.
    revoked_calendars: HashSet<Uuid>, // Ранее подтверждённые календари без текущего доступа.
    ranges: HashMap<RangeKey, ConfirmedRange>, // До двенадцати подтверждённых периодов.
    create_target: Option<Uuid>, // Календарь для новой записи из подтверждённого каталога.
    created_events: HashMap<Uuid, CalendarEvent>, // Записи до полной сверки расписания.
    range_clock: u64,        // Последнее значение счётчика использования периодов.
}

impl CalendarPageSnapshot {
    /// Возвращает владельца снимка для проверки при возвращении.
    pub(in crate::gpui_client::client) fn session(&self) -> &AccountSession {
        &self.session
    }

    /// Помечает периоды для сверки при следующем открытии раздела.
    pub(in crate::gpui_client::client) fn mark_dirty(&mut self) {
        for range in self.ranges.values_mut() {
            range.dirty = true;
        }
    }
}

impl LiveCalendar {
    /// Восстанавливает первый кадр, затем сверяет устаревший период и неизвестные календари.
    pub(super) fn restore_snapshot(
        &mut self,
        snapshot: CalendarPageSnapshot,
        cx: &mut Context<Self>,
    ) {
        self.state.current_date = snapshot.date;
        self.state.mode = snapshot.mode;
        self.state.calendars = snapshot.calendars;
        self.catalog_fresh_until = Some(snapshot.catalog_fresh_until);
        self.catalog_unlisted = snapshot.catalog_unlisted;
        self.revoked_calendars = snapshot.revoked_calendars;
        self.create.target = snapshot.create_target;
        self.created_events = snapshot.created_events;
        self.range_clock = snapshot.range_clock;
        self.ranges = snapshot
            .ranges
            .into_iter()
            .map(|(key, confirmed)| {
                let slot = RangeSlot {
                    used_at: confirmed.used_at,
                    confirmed: Some(confirmed),
                    ..RangeSlot::default()
                };
                (key, slot)
            })
            .collect();
        let key = self.visible_key();
        let should_reconcile = self
            .ranges
            .entry(key)
            .or_default()
            .confirmed
            .as_ref()
            .is_none_or(ConfirmedRange::needs_reconcile);
        log::debug!("event=calendar_page_restored should_reconcile={should_reconcile}");
        self.publish_schedule(cx);
        if should_reconcile {
            self.start_range_request(key, true, cx);
        }
        self.reconcile_catalog(cx);
    }

    /// Снимает готовый каталог и диапазоны перед отменой работы скрываемой страницы.
    pub(in crate::gpui_client::client) fn snapshot(&self) -> Option<CalendarPageSnapshot> {
        let catalog_fresh_until = self.catalog_fresh_until?;
        if self.created_events.is_empty()
            && self.ranges.get(&self.visible_key())?.confirmed.is_none()
        {
            return None;
        }
        let ranges = self
            .ranges
            .iter()
            .filter_map(|(&key, slot)| {
                let mut confirmed = slot.confirmed.clone()?;
                confirmed.used_at = slot.used_at;
                Some((key, confirmed))
            })
            .collect();
        Some(CalendarPageSnapshot {
            session: self.session.clone(),
            date: self.state.current_date,
            mode: self.state.mode,
            calendars: self.state.calendars.clone(),
            catalog_fresh_until,
            catalog_unlisted: self.catalog_unlisted.clone(),
            revoked_calendars: self.revoked_calendars.clone(),
            ranges,
            create_target: self.create.target,
            created_events: self.created_events.clone(),
            range_clock: self.range_clock,
        })
    }
}
