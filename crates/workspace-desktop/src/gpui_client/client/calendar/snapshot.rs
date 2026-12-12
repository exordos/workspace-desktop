//! Переносит подтверждённое расписание между экранами одного входа.
//! Снимок хранит каталог, выбор пользователя и ограниченный кэш периодов.

use std::collections::HashMap;

use chrono::NaiveDate;
use gpui::Context;

use super::{
    AccountSession, CalendarMode, CalendarSource, ConfirmedRange, LiveCalendar, RangeKey, RangeSlot,
};

/// Данные расписания одного активного входа для возврата после смены раздела.
pub(in crate::gpui_client::client) struct CalendarPageSnapshot {
    session: AccountSession, // Владелец и поколение входа, которому принадлежат данные.
    date: NaiveDate,         // Последняя дата с подтверждённым видимым диапазоном.
    mode: CalendarMode,      // Режим, в котором открыт подтверждённый диапазон.
    calendars: Vec<CalendarSource>, // Подтверждённый каталог с пользовательской видимостью.
    ranges: HashMap<RangeKey, ConfirmedRange>, // До двенадцати подтверждённых периодов.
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
    /// Восстанавливает первый кадр и читает только видимый период, если он устарел.
    pub(super) fn restore_snapshot(
        &mut self,
        snapshot: CalendarPageSnapshot,
        cx: &mut Context<Self>,
    ) {
        self.state.current_date = snapshot.date;
        self.state.mode = snapshot.mode;
        self.state.calendars = snapshot.calendars;
        self.catalog_loaded = true;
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
            .get(&key)
            .and_then(|slot| slot.confirmed.as_ref())
            .is_some_and(ConfirmedRange::needs_reconcile);
        log::debug!("event=calendar_page_restored should_reconcile={should_reconcile}");
        self.publish_schedule(cx);
        if should_reconcile {
            self.start_range_request(key, true, cx);
        }
    }

    /// Снимает готовый каталог и диапазоны перед отменой работы скрываемой страницы.
    pub(in crate::gpui_client::client) fn snapshot(&self) -> Option<CalendarPageSnapshot> {
        if !self.catalog_loaded || self.ranges.get(&self.visible_key())?.confirmed.is_none() {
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
            ranges,
            range_clock: self.range_clock,
        })
    }
}
