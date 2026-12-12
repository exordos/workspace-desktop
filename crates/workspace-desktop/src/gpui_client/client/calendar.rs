//! Привязывает GPUI календарь к выбранному входу и читает данные из Core.
//! Здесь отсекаются запоздавшие ответы, рассчитываются локальные границы и переводятся ошибки.

mod caldav;

use std::collections::{HashMap, HashSet};

use caldav::CaldavPage;
pub(super) use caldav::PendingCalDav;
use chrono::{Duration, NaiveDate};
use gpui::{AppContext, Context, Entity, Render, Subscription, Task, Window, prelude::*};
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    calendar::{CalendarError, CalendarRange},
    storage::HistoryTime,
};

use crate::platform::message_time::{
    current_local_datetime, local_datetime_for_time, local_datetime_to_utc,
};

use crate::gpui_client::{
    Language,
    calendar::{
        CalendarCaldavIntent, CalendarEvent, CalendarIntent, CalendarMode, CalendarSource,
        CalendarState, CalendarView, LoadState, visible_range,
    },
    contracts::AccountSession,
    runtime::{RequestError, RuntimeClient},
};

type RangeKey = (NaiveDate, NaiveDate);

/// Сохраняет ответ периода и его состояние в ограниченном кэше сессии.
struct RangeSnapshot {
    events: Vec<CalendarEvent>, // Последний успешный ответ диапазона.
    loaded: bool,               // Отличает успешный пустой ответ от ещё не загруженного диапазона.
    error: Option<String>,      // Ошибка, которую можно повторить при возвращении к диапазону.
    loading: bool,              // Истина, пока запрос диапазона выполняется.
    request_id: u64,            // Не даёт позднему ответу старой ревизии обновить кэш.
    used_at: u64,               // Счётчик последнего использования для вытеснения старых данных.
}

const MAX_CACHED_RANGES: usize = 12;

/// Видимый календарь, чьи запросы принадлежат одному подтверждённому входу.
pub(in crate::gpui_client) struct LiveCalendar {
    runtime: RuntimeClient,         // Очередь запросов к Core в рабочем потоке.
    session: AccountSession,        // Владелец и поколение всех запросов этого экрана.
    language: Language,             // Язык подписей и сетевых ошибок.
    view: Entity<CalendarView>,     // GPUI экран с расписанием и карточкой события.
    state: CalendarState,           // Последнее состояние, переданное экрану.
    catalog_task: Option<Task<()>>, // Отменяемая загрузка списка календарей.
    range_tasks: HashMap<RangeKey, Task<()>>, // Общие запросы, переживающие смену видимого окна.
    details_task: Option<Task<()>>, // Отменяемая загрузка выбранного события.
    range_revision: u64,            // Счётчик уникальности запросов диапазонов.
    details_revision: u64,          // Отличает UUID и повторы карточки.
    ranges: HashMap<RangeKey, RangeSnapshot>, // Результаты и ошибки диапазонов этой сессии.
    range_clock: u64,               // Возраст записей кэша.
    catalog_loaded: bool,           // Получен ли каталог для фильтрации событий.
    catalog_error: Option<String>,  // Ошибка каталога, если сервер не дал список календарей.
    caldav: CaldavPage,             // Состояние подключений и задачи видимой страницы.
    _view_subscription: Subscription, // Доставляет намерения экрана этому владельцу.
    _caldav_subscription: Subscription, // Принимает действия формы с отдельным временем жизни секрета.
}

impl LiveCalendar {
    /// Создаёт экран для одного поколения входа и начинает читать каталог с периодом.
    pub(super) fn new(
        runtime: RuntimeClient,
        session: AccountSession,
        language: Language,
        pending: PendingCalDav,
        cx: &mut Context<Self>,
    ) -> Self {
        let now = current_local_datetime();
        let today = now.date();
        let state = CalendarState {
            language,
            today,
            now,
            current_date: today,
            mode: CalendarMode::Week,
            calendars: Vec::new(),
            events: Vec::new(),
            load: LoadState::Loading,
            selected_event: None,
            details: None,
            details_load: LoadState::Ready,
        };
        let view = cx.new(|cx| CalendarView::new(state.clone(), cx));
        let subscription = cx.subscribe(&view, |page, _, intent: &CalendarIntent, cx| {
            page.handle_intent(intent.clone(), cx);
        });
        let caldav_subscription =
            cx.subscribe(&view, |page, _, intent: &CalendarCaldavIntent, cx| {
                page.handle_caldav_intent(intent, cx);
            });
        let mut page = Self {
            runtime,
            session,
            language,
            view,
            state,
            catalog_task: None,
            range_tasks: HashMap::new(),
            details_task: None,
            range_revision: 0,
            details_revision: 0,
            ranges: HashMap::new(),
            range_clock: 0,
            catalog_loaded: false,
            catalog_error: None,
            caldav: CaldavPage::new(pending),
            _view_subscription: subscription,
            _caldav_subscription: caldav_subscription,
        };
        page.load_calendar_directory(cx);
        page.load_schedule(cx, true);
        page
    }

    /// Возвращает владельца страницы, чтобы оболочка могла проверить активный вход.
    pub(in crate::gpui_client) fn session(&self) -> &AccountSession {
        &self.session
    }

    /// Отменяет работу страницы, если раздел скрыли или сменили аккаунт.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.caldav.cancel();
        self.catalog_task.take();
        self.range_tasks.clear();
        self.details_task.take();
        self.view.update(cx, |view, cx| view.reset_caldav(cx));
    }

    /// Переводит новую загрузку по диапазону, не запрашивая повторно те же границы.
    fn handle_intent(&mut self, intent: CalendarIntent, cx: &mut Context<Self>) {
        match intent {
            CalendarIntent::SetDate(date) => {
                self.state.current_date = date;
                self.load_schedule(cx, false);
            }
            CalendarIntent::SetMode(mode) => {
                self.state.mode = mode;
                self.load_schedule(cx, false);
            }
            CalendarIntent::SetCalendarVisibility { id, visible } => {
                if let Some(calendar) = self
                    .state
                    .calendars
                    .iter_mut()
                    .find(|calendar| calendar.id == id)
                {
                    calendar.visible = visible;
                    self.publish(cx);
                }
            }
            CalendarIntent::OpenEvent(id) => self.load_details(id, cx),
            CalendarIntent::CloseDetails => {
                self.details_revision = self.details_revision.wrapping_add(1);
                self.details_task.take();
                self.state.selected_event = None;
                self.state.details = None;
                self.state.details_load = LoadState::Ready;
                self.publish(cx);
            }
            CalendarIntent::RetrySchedule { .. } => {
                if !self.catalog_loaded {
                    self.catalog_error = None;
                    self.load_calendar_directory(cx);
                }
                self.load_schedule(cx, true);
            }
            CalendarIntent::RetryDetails(id) => self.load_details(id, cx),
        }
    }

    /// Обновляет язык подписей при смене настроек аккаунта.
    pub(in crate::gpui_client) fn set_language(
        &mut self,
        language: Language,
        cx: &mut Context<Self>,
    ) {
        if self.language == language {
            return;
        }
        self.language = language;
        self.state.language = language;
        self.publish(cx);
    }

    /// Читает каталог, сохраняя локальную видимость известных календарей.
    fn load_calendar_directory(&mut self, cx: &mut Context<Self>) {
        if self.catalog_task.is_some() {
            return;
        }
        self.catalog_error = None;
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.catalog_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.calendar.calendars(&owner, generation).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                match calendar_result(reply, page.language) {
                    Ok(items) => {
                        let previous = std::mem::take(&mut page.state.calendars);
                        page.state.calendars = items
                            .into_iter()
                            .map(|item| {
                                let visible = previous
                                    .iter()
                                    .find(|old| old.id == item.id)
                                    .is_none_or(|old| old.visible);
                                CalendarSource {
                                    id: item.id,
                                    name: item.name,
                                    color: calendar_color(item.id),
                                    visible,
                                }
                            })
                            .collect();
                        page.catalog_loaded = true;
                        page.update_schedule_state();
                        page.publish(cx);
                    }
                    Err(message) => {
                        page.catalog_error = Some(message.clone());
                        page.state.load = LoadState::Error(message);
                        page.catalog_task = None;
                        page.publish(cx);
                    }
                }
                page.catalog_task = None;
            });
        }));
    }

    /// Начинает свежую загрузку каталога и текущего окна после ручного обновления.
    fn refresh_calendar(&mut self, cx: &mut Context<Self>) {
        self.catalog_task.take();
        self.range_tasks.clear();
        self.ranges.clear();
        self.load_calendar_directory(cx);
        self.load_schedule(cx, true);
    }

    /// Читает видимый период и соседние недели, сохраняя общие запросы при свайпе.
    fn load_schedule(&mut self, cx: &mut Context<Self>, force: bool) {
        let targets = self.target_ranges();
        for (index, range) in targets.iter().enumerate() {
            let key = (range.start, range.end_exclusive);
            self.range_clock = self.range_clock.wrapping_add(1);
            let clock = self.range_clock;
            let should_load = {
                let slot = self.ranges.entry(key).or_insert_with(|| RangeSnapshot {
                    events: Vec::new(),
                    loaded: false,
                    error: None,
                    loading: false,
                    request_id: 0,
                    used_at: clock,
                });
                slot.used_at = clock;
                !self.range_tasks.contains_key(&key)
                    && (!slot.loaded || slot.error.is_some() || (force && index == 0))
            };
            if should_load {
                self.start_range_request(key, index == 0, cx);
            } else if self.ranges.get(&key).is_some_and(|slot| slot.loaded) {
                let slot = &self.ranges[&key];
                tracing::debug!(
                    event = "calendar_range_cache_hit",
                    op_id = slot.request_id,
                    range_start = %key.0,
                    range_end_exclusive = %key.1,
                );
            }
        }
        self.cancel_ranges_outside(&targets);
        self.evict_ranges(&targets);
        self.refresh_visible_events(&targets);
        self.update_schedule_state();
        self.publish(cx);
    }

    /// Запускает запрос диапазона, оставляя его в полёте при перелистывании недели.
    fn start_range_request(&mut self, key: RangeKey, is_visible: bool, cx: &mut Context<Self>) {
        let Some(range) = utc_range(key.0, key.1) else {
            if let Some(slot) = self.ranges.get_mut(&key) {
                slot.error = Some(self.language.tr("calendar.error.unavailable").to_owned());
            }
            return;
        };
        self.range_revision = self.range_revision.wrapping_add(1);
        let revision = self.range_revision;
        if let Some(slot) = self.ranges.get_mut(&key) {
            slot.loading = true;
            slot.error = None;
            slot.request_id = revision;
        }
        tracing::debug!(
            event = "calendar_range_request_started",
            op_id = revision,
            range_start = %key.0,
            range_end_exclusive = %key.1,
            is_visible,
        );
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        let task = cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services
                        .calendar
                        .events_in_range(&owner, generation, range)
                        .await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page
                    .ranges
                    .get(&key)
                    .is_none_or(|slot| !slot.loading || slot.request_id != revision)
                {
                    return;
                }
                page.range_tasks.remove(&key);
                let (outcome, event_count) = match calendar_result(reply, page.language) {
                    Ok(items) => {
                        let event_count = items.len();
                        if let Some(slot) = page.ranges.get_mut(&key) {
                            slot.events = items.into_iter().filter_map(to_local_event).collect();
                            slot.loaded = true;
                            slot.error = None;
                            slot.loading = false;
                        }
                        ("ready", event_count)
                    }
                    Err(message) => {
                        if let Some(slot) = page.ranges.get_mut(&key) {
                            slot.error = Some(message);
                            slot.loading = false;
                        }
                        ("error", 0)
                    }
                };
                tracing::debug!(
                    event = "calendar_range_request_finished",
                    op_id = revision,
                    range_start = %key.0,
                    range_end_exclusive = %key.1,
                    outcome,
                    event_count,
                );
                let targets = page.target_ranges();
                page.refresh_visible_events(&targets);
                page.update_schedule_state();
                page.publish(cx);
            });
        });
        self.range_tasks.insert(key, task);
    }

    /// Возвращает текущий диапазон и соседние недели для предварительной загрузки.
    fn target_ranges(&self) -> Vec<crate::gpui_client::calendar::VisibleRange> {
        let visible = visible_range(self.state.current_date, self.state.mode);
        let mut targets = vec![visible];
        if self.state.mode == CalendarMode::Week {
            for distance in 1..=crate::gpui_client::calendar::WEEK_BUFFER_WEEKS {
                let offset = i64::from(distance) * 7;
                targets.push(visible_range(
                    self.state.current_date - Duration::days(offset),
                    CalendarMode::Week,
                ));
                targets.push(visible_range(
                    self.state.current_date + Duration::days(offset),
                    CalendarMode::Week,
                ));
            }
        }
        targets
    }

    /// Объединяет события выбранного окна по UUID и выдаёт их в стабильном порядке.
    fn refresh_visible_events(&mut self, targets: &[crate::gpui_client::calendar::VisibleRange]) {
        let mut unique = HashMap::<Uuid, CalendarEvent>::new();
        for range in targets {
            if let Some(slot) = self.ranges.get(&(range.start, range.end_exclusive)) {
                for event in &slot.events {
                    unique.entry(event.id).or_insert_with(|| event.clone());
                }
            }
        }
        let mut events: Vec<_> = unique.into_values().collect();
        events.sort_by_key(|event| (event.starts_at, event.ends_at, event.id));
        self.state.events = events;
    }

    /// Ставит состояние только по каталогу и диапазону, который сейчас видит пользователь.
    fn update_schedule_state(&mut self) {
        let visible = visible_range(self.state.current_date, self.state.mode);
        let current = self.ranges.get(&(visible.start, visible.end_exclusive));
        self.state.load = if let Some(message) = self.catalog_error.clone() {
            LoadState::Error(message)
        } else if let Some(message) = current.and_then(|slot| slot.error.clone()) {
            LoadState::Error(message)
        } else if !self.catalog_loaded || current.is_none_or(|slot| slot.loading || !slot.loaded) {
            LoadState::Loading
        } else {
            LoadState::Ready
        };
    }

    /// Ограничивает память и отменяет только запросы вытесненных старых диапазонов.
    fn evict_ranges(&mut self, targets: &[crate::gpui_client::calendar::VisibleRange]) {
        let protected: HashSet<_> = targets
            .iter()
            .map(|range| (range.start, range.end_exclusive))
            .collect();
        while self.ranges.len() > MAX_CACHED_RANGES {
            let oldest = self
                .ranges
                .iter()
                .filter(|(key, slot)| !protected.contains(key) && !slot.loading)
                .min_by_key(|(_, slot)| slot.used_at)
                .map(|(key, _)| *key);
            let Some(key) = oldest else {
                break;
            };
            self.ranges.remove(&key);
            self.range_tasks.remove(&key);
        }
    }

    /// Отменяет только запросы диапазонов, покинувших активное окно с буфером.
    fn cancel_ranges_outside(&mut self, targets: &[crate::gpui_client::calendar::VisibleRange]) {
        let protected: HashSet<_> = targets
            .iter()
            .map(|range| (range.start, range.end_exclusive))
            .collect();
        let stale: Vec<_> = self
            .range_tasks
            .keys()
            .filter(|key| !protected.contains(key))
            .copied()
            .collect();
        for key in stale {
            self.range_tasks.remove(&key);
            let remove = if let Some(slot) = self.ranges.get_mut(&key) {
                tracing::debug!(
                    event = "calendar_range_request_cancelled",
                    op_id = slot.request_id,
                    range_start = %key.0,
                    range_end_exclusive = %key.1,
                );
                slot.loading = false;
                slot.request_id = slot.request_id.wrapping_add(1);
                !slot.loaded
            } else {
                false
            };
            if remove {
                self.ranges.remove(&key);
            }
        }
    }

    /// Загружает карточку только для UUID, который сейчас выбран в UI.
    fn load_details(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.details_revision = self.details_revision.wrapping_add(1);
        let revision = self.details_revision;
        self.details_task.take();
        self.state.selected_event = Some(id);
        self.state.details = None;
        self.state.details_load = LoadState::Loading;
        self.publish(cx);
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.details_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.calendar.event(&owner, generation, id).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page.details_revision != revision || page.state.selected_event != Some(id) {
                    return;
                }
                page.details_task = None;
                match calendar_result(reply, page.language) {
                    Ok(event) => {
                        page.state.details = event.and_then(to_local_event);
                        page.state.details_load = LoadState::Ready;
                    }
                    Err(message) => page.state.details_load = LoadState::Error(message),
                }
                page.publish(cx);
            });
        }));
    }

    /// Передаёт новый снимок экрану, сохраняя выборы даты и фильтров.
    fn publish(&mut self, cx: &mut Context<Self>) {
        let now = current_local_datetime();
        self.state.now = now;
        self.state.today = now.date();
        self.state.language = self.language;
        let state = self.state.clone();
        self.view.update(cx, |view, cx| view.set_state(state, cx));
        cx.notify();
    }

    /// Позволяет тесту проверить, что список получен для активного входа.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_state(&self) -> &CalendarState {
        &self.state
    }
}

impl Render for LiveCalendar {
    /// Показывает вложенный GPUI экран календаря.
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.view.clone()
    }
}

/// Преобразует ответ Core и ошибки очереди в безопасный текст выбранного языка.
fn calendar_result<T>(
    reply: Result<Result<T, CalendarError>, RequestError>,
    language: Language,
) -> Result<T, String> {
    match reply {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(CalendarError::Forbidden)) => {
            Err(language.tr("calendar.error.forbidden").to_owned())
        }
        Ok(Err(
            CalendarError::Unauthorized
            | CalendarError::Auth(
                AuthError::SessionUnavailable | AuthError::ReauthenticationRequired,
            ),
        )) => Err(language.tr("calendar.error.sessionUnavailable").to_owned()),
        Ok(Err(
            CalendarError::Temporary | CalendarError::Auth(AuthError::Iam(IamError::Temporary)),
        ))
        | Err(RequestError::Busy) => Err(language.tr("calendar.error.temporary").to_owned()),
        _ => Err(language.tr("calendar.error.unavailable").to_owned()),
    }
}

/// Рассчитывает UTC интервал как две локальные календарные границы.
fn utc_range(start: NaiveDate, end_exclusive: NaiveDate) -> Option<CalendarRange> {
    let start = earliest_local_start(start)?;
    let end = earliest_local_start(end_exclusive)?;
    CalendarRange::new(start.as_str().to_owned(), end.as_str().to_owned()).ok()
}

/// Находит самое раннее существующее локальное время этой даты при переходе DST.
fn earliest_local_start(date: NaiveDate) -> Option<HistoryTime> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    if let Some(value) = local_datetime_to_utc(midnight) {
        return Some(value);
    }
    for minute in 1..=1440 {
        let candidate = midnight.checked_add_signed(Duration::minutes(minute))?;
        if candidate.date() != date {
            break;
        }
        if let Some(value) = local_datetime_to_utc(candidate) {
            return Some(value);
        }
    }
    earliest_local_start(date.succ_opt()?)
}

/// Переводит проверенное UTC событие в локальное время системной зоны.
fn to_local_event(event: workspace_core::calendar::CalendarEvent) -> Option<CalendarEvent> {
    let starts_at = local_datetime_for_time(&HistoryTime::parse(&event.starts_at)?)?;
    let ends_at = local_datetime_for_time(&HistoryTime::parse(&event.ends_at)?)?;
    Some(CalendarEvent {
        id: event.id,
        calendar_id: event.calendar_id,
        title: event.title,
        starts_at,
        ends_at,
        description: event.description,
        location: event.location,
    })
}

/// Выбирает воспроизводимый цвет календаря по его UUID.
fn calendar_color(id: Uuid) -> u32 {
    let bytes = id.as_bytes();
    (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2])
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;

    /// Строит пару локальных дней, чтобы даты пересекали сутки перехода DST без шага в 24 часа.
    #[test]
    fn local_range_resolves_both_calendar_boundaries_independently() {
        let start = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let next = start.succ_opt().unwrap();
        let range = utc_range(start, next).unwrap();
        assert_eq!(
            range.from,
            local_datetime_to_utc(start.and_hms_opt(0, 0, 0).unwrap())
                .map(|value| value.as_str().to_owned())
                .unwrap()
        );
        assert!(range.from < range.to);
    }
}
