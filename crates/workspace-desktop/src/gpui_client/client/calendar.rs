//! Привязывает GPUI календарь к выбранному входу и читает данные из Core.
//! Здесь хранятся подтверждённые периоды, отсекаются запоздавшие ответы и переводятся ошибки.

mod caldav;
mod create;
mod snapshot;

use std::{
    collections::{HashMap, HashSet},
    time::{Duration as StdDuration, Instant},
};

use caldav::CaldavPage;
use caldav::PendingCalDav;
use chrono::{Duration, NaiveDate};
pub(super) use create::CalendarAttempts;
use create::CreatePage;
use gpui::{AppContext, Context, Entity, Render, Subscription, Task, Window, prelude::*};
pub(super) use snapshot::CalendarPageSnapshot;
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    calendar::{CalendarError, CalendarRange, CalendarSummary},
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

/// Подтверждённые данные периода, которые можно перенести между экранами.
#[derive(Clone)]
struct ConfirmedRange {
    events: Vec<CalendarEvent>, // Последний успешный ответ диапазона.
    confirmed_at: Instant,      // Монотонная метка последнего полного ответа, включая пустой.
    dirty: bool,                // Истина, если нужен повторный запрос до истечения срока.
    used_at: u64,               // Счётчик последнего использования для вытеснения старых данных.
}

impl ConfirmedRange {
    /// Проверяет, нужен ли новый ответ для показа этого периода.
    fn needs_reconcile(&self) -> bool {
        self.dirty || self.confirmed_at.elapsed() >= RANGE_TTL
    }
}

/// Состояние ограниченного кэша диапазонов открытой страницы.
#[derive(Default)]
struct RangeSlot {
    confirmed: Option<ConfirmedRange>, // Полный ответ или None до первой успешной загрузки.
    confirmed_revision: u64,           // Ревизия запроса подтверждённого ответа, 0 для снимка.
    dirty_during_request: bool,        // Нужна следующая сверка после сигнала во время текущей.
    excluded_calendars: HashSet<Uuid>, // Календарям из этого набора нельзя вернуться через ответ.
    error: Option<String>, // Ошибка, которую можно повторить при возвращении к диапазону.
    loading: bool,         // Истина, пока запрос диапазона выполняется.
    request_id: u64,       // Не даёт позднему ответу старой ревизии обновить кэш.
    used_at: u64,          // Счётчик последнего использования для вытеснения старых данных.
}

const MAX_CACHED_RANGES: usize = 12;
const RANGE_TTL: StdDuration = StdDuration::from_secs(30);
const CATALOG_TTL: StdDuration = StdDuration::from_secs(5 * 60);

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
    details_calendar_id: Option<Uuid>, // Источник открытой карточки, включая ожидание ответа.
    range_revision: u64,            // Счётчик уникальности запросов диапазонов.
    details_revision: u64,          // Отличает UUID и повторы карточки.
    ranges: HashMap<RangeKey, RangeSlot>, // Результаты и ошибки диапазонов этой сессии.
    range_clock: u64,               // Возраст записей кэша.
    catalog_fresh_until: Option<Instant>, // Срок свежести каталога, None до первой загрузки.
    catalog_error: Option<String>,  // Ошибка каталога, если сервер не дал список календарей.
    catalog_unlisted: HashSet<Uuid>, // Календари событий, отсутствующие в последнем ответе каталога.
    revoked_calendars: HashSet<Uuid>, // Ранее подтверждённые календари до восстановления доступа.
    create: CreatePage,              // Незавершённая запись личного события.
    created_events: HashMap<Uuid, CalendarEvent>, // Подтверждённые записи до ближайшей полной сверки.
    caldav: CaldavPage, // Состояние подключений и задачи видимой страницы.
    _view_subscription: Subscription, // Доставляет намерения экрана этому владельцу.
    _caldav_subscription: Subscription, // Принимает действия формы с отдельным временем жизни секрета.
}

impl LiveCalendar {
    /// Создаёт экран для одного поколения входа и восстанавливает или загружает расписание.
    pub(super) fn new(
        runtime: RuntimeClient,
        session: AccountSession,
        language: Language,
        attempts: CalendarAttempts,
        snapshot: Option<CalendarPageSnapshot>,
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
            details_calendar_id: None,
            range_revision: 0,
            details_revision: 0,
            ranges: HashMap::new(),
            range_clock: 0,
            catalog_fresh_until: None,
            catalog_error: None,
            catalog_unlisted: HashSet::new(),
            revoked_calendars: HashSet::new(),
            create: CreatePage::new(&attempts),
            created_events: HashMap::new(),
            caldav: CaldavPage::new(attempts.caldav),
            _view_subscription: subscription,
            _caldav_subscription: caldav_subscription,
        };
        if let Some(snapshot) = snapshot.filter(|snapshot| snapshot.session() == &page.session) {
            page.restore_snapshot(snapshot, cx);
        } else {
            log::debug!("event=calendar_page_cold_open");
            page.load_calendar_directory(cx);
            page.load_schedule(cx);
        }
        page.restore_create_attempt(cx);
        page
    }

    /// Возвращает владельца страницы, чтобы оболочка могла проверить активный вход.
    pub(in crate::gpui_client) fn session(&self) -> &AccountSession {
        &self.session
    }

    /// Сверяет видимый диапазон после восстановления синхронизации входа.
    pub(super) fn refresh_from_server(&mut self, cx: &mut Context<Self>) {
        for slot in self.ranges.values_mut() {
            slot.dirty_during_request = slot.loading;
            if let Some(range) = &mut slot.confirmed {
                range.dirty = true;
            }
        }
        let key = self.visible_key();
        if self.catalog_fresh_until.is_some() && self.ranges.contains_key(&key) {
            self.start_range_request(key, true, cx);
        }
        self.reconcile_catalog(cx);
        self.publish_schedule(cx);
    }

    /// Отменяет работу страницы, если раздел скрыли или сменили аккаунт.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.caldav.cancel();
        self.create.task.take();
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
                self.load_schedule(cx);
            }
            CalendarIntent::SetMode(mode) => {
                self.state.mode = mode;
                self.load_schedule(cx);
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
                self.close_event_details();
                self.publish(cx);
            }
            CalendarIntent::RetrySchedule {
                start,
                end_exclusive,
            } if (start, end_exclusive) == self.visible_key() => {
                let retry_catalog =
                    self.catalog_fresh_until.is_none() || self.catalog_error.is_some();
                if retry_catalog {
                    self.load_calendar_directory(cx);
                }
                let key = (start, end_exclusive);
                let slot = self.ranges.entry(key).or_default();
                if !retry_catalog || slot.confirmed.is_none() || slot.error.is_some() {
                    self.start_range_request(key, true, cx);
                }
                self.publish_schedule(cx);
            }
            CalendarIntent::RetrySchedule { .. } => {}
            CalendarIntent::RetryDetails(id) => self.load_details(id, cx),
            CalendarIntent::Create(intent) => self.handle_create_intent(intent, cx),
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
        // Ответ может подтвердить отсутствие только тех UUID, которые уже были у экрана.
        let observed_ids: HashSet<_> = self.event_calendar_ids().collect();
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.catalog_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.calendar.calendars(&owner, generation).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.catalog_task = None;
                let denied = access_denied(&reply);
                match calendar_result(reply, page.language) {
                    Ok(items) => {
                        page.create.target = personal_calendar(&items);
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
                        page.catalog_fresh_until = Some(Instant::now() + CATALOG_TTL);
                        page.update_revoked_calendars(&previous);
                        page.created_events.retain(|_, event| {
                            !page.revoked_calendars.contains(&event.calendar_id)
                        });
                        if page
                            .details_calendar_id
                            .is_some_and(|id| !page.catalog_contains(id))
                        {
                            page.close_event_details();
                        }
                        let confirmed_unlisted = page
                            .unlisted_calendar_ids()
                            .filter(|id| observed_ids.contains(id))
                            .collect();
                        page.catalog_unlisted = confirmed_unlisted;
                        page.reconcile_catalog(cx);
                    }
                    Err(message) => {
                        if denied {
                            page.clear_access(message);
                        } else {
                            page.catalog_error = Some(message);
                        }
                    }
                }
                page.publish_schedule(cx);
            });
        }));
    }

    /// Убирает события отозванных календарей и ограничивает применимость поздних ответов.
    fn update_revoked_calendars(&mut self, previous: &[CalendarSource]) {
        let listed: HashSet<_> = self
            .state
            .calendars
            .iter()
            .map(|calendar| calendar.id)
            .collect();
        let removed: HashSet<_> = previous
            .iter()
            .map(|calendar| calendar.id)
            .filter(|id| !listed.contains(id))
            .collect();
        let before = self.revoked_calendars.len();
        self.revoked_calendars.retain(|id| !listed.contains(id));
        let restored = self.revoked_calendars.len() != before;
        self.revoked_calendars.extend(removed.iter().copied());
        if removed.is_empty() && !restored {
            return;
        }
        for slot in self.ranges.values_mut() {
            if let Some(confirmed) = &mut slot.confirmed {
                confirmed
                    .events
                    .retain(|event| !removed.contains(&event.calendar_id));
                confirmed.dirty |= restored;
            }
            if slot.loading {
                slot.excluded_calendars.extend(removed.iter().copied());
                // Запрос, начатый до восстановления доступа, всё ещё исключает этот календарь.
                slot.dirty_during_request |= restored;
            }
        }
    }

    /// Перечитывает старый каталог или проверяет неизвестный календарь из расписания.
    fn reconcile_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(fresh_until) = self.catalog_fresh_until else {
            return;
        };
        if self.catalog_task.is_some() {
            return;
        }
        let unlisted: HashSet<_> = self.unlisted_calendar_ids().collect();
        self.catalog_unlisted.retain(|id| unlisted.contains(id));
        if fresh_until <= Instant::now() || !unlisted.is_subset(&self.catalog_unlisted) {
            log::debug!("event=calendar_catalog_reconcile_started");
            self.load_calendar_directory(cx);
        }
    }

    /// Находит календари событий, которых нет в последнем подтверждённом каталоге.
    fn unlisted_calendar_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.event_calendar_ids()
            .filter(|id| !self.catalog_contains(*id))
    }

    /// Проверяет, подтверждён ли календарь независимо от его видимости в расписании.
    fn catalog_contains(&self, id: Uuid) -> bool {
        self.state
            .calendars
            .iter()
            .any(|calendar| calendar.id == id)
    }

    /// Перечисляет UUID календарей во всех подтверждённых диапазонах.
    fn event_calendar_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.ranges
            .values()
            .filter_map(|slot| slot.confirmed.as_ref())
            .flat_map(|range| &range.events)
            .map(|event| event.calendar_id)
    }

    /// Начинает свежую загрузку каталога и текущего окна после ручного обновления.
    fn refresh_calendar(&mut self, cx: &mut Context<Self>) {
        self.catalog_task.take();
        self.range_tasks.clear();
        self.ranges.clear();
        self.catalog_fresh_until = None;
        self.catalog_unlisted.clear();
        self.load_calendar_directory(cx);
        self.load_schedule(cx);
    }

    /// Читает видимый период и соседние недели, сохраняя общие запросы при свайпе.
    fn load_schedule(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_ranges();
        for (index, range) in targets.iter().enumerate() {
            let key = (range.start, range.end_exclusive);
            self.range_clock = self.range_clock.wrapping_add(1);
            let clock = self.range_clock;
            let should_load = {
                let slot = self.ranges.entry(key).or_default();
                slot.used_at = clock;
                !slot.loading
                    && slot
                        .confirmed
                        .as_ref()
                        .is_none_or(|confirmed| index == 0 && confirmed.needs_reconcile())
            };
            if should_load {
                self.start_range_request(key, index == 0, cx);
            } else if self.ranges[&key].confirmed.is_some() {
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
        self.reconcile_catalog(cx);
        self.publish_schedule(cx);
    }

    /// Запускает запрос диапазона, оставляя его в полёте при перелистывании недели.
    fn start_range_request(&mut self, key: RangeKey, is_visible: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.ranges.get_mut(&key) else {
            return;
        };
        if slot.loading {
            return;
        }
        let Some(range) = utc_range(key.0, key.1) else {
            slot.error = Some(self.language.tr("calendar.error.unavailable").to_owned());
            return;
        };
        self.range_revision = self.range_revision.wrapping_add(1);
        let revision = self.range_revision;
        slot.loading = true;
        slot.dirty_during_request = false;
        slot.excluded_calendars.clone_from(&self.revoked_calendars);
        slot.error = None;
        slot.request_id = revision;
        let is_reconcile = slot.confirmed.is_some();
        if let Some(confirmed) = &mut slot.confirmed {
            // Если пользователь уйдёт до ответа, следующий экран повторит сверку.
            confirmed.dirty = true;
        }
        if is_reconcile {
            log::debug!(
                "event=calendar_range_reconcile_started op_id={revision} range_start={} range_end_exclusive={}",
                key.0,
                key.1,
            );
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
                let Some(slot) = page.ranges.get_mut(&key) else {
                    return;
                };
                if !slot.loading || slot.request_id != revision {
                    return;
                }
                let excluded = std::mem::take(&mut slot.excluded_calendars);
                page.range_tasks.remove(&key);
                let denied = access_denied(&reply);
                let (outcome, event_count) = match calendar_result(reply, page.language) {
                    Ok(mut items) => {
                        let event_count = items.len();
                        items.retain(|item| !excluded.contains(&item.calendar_id));
                        page.confirm_range(key, revision, items);
                        if page.catalog_error.is_none() {
                            page.reconcile_catalog(cx);
                        }
                        ("ready", event_count)
                    }
                    Err(message) if denied => {
                        page.clear_access(message);
                        ("denied", 0)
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
                if is_reconcile {
                    log::debug!(
                        "event=calendar_range_reconcile_finished op_id={revision} outcome={outcome} event_count={event_count}",
                    );
                }
                page.publish_schedule(cx);
            });
        });
        self.range_tasks.insert(key, task);
    }

    /// Подтверждает новый ответ и убирает устаревшие копии событий из других периодов.
    fn confirm_range(
        &mut self,
        key: RangeKey,
        revision: u64,
        items: Vec<workspace_core::calendar::CalendarEvent>,
    ) {
        let mut events: Vec<_> = items
            .into_iter()
            .filter_map(|mut event| {
                event.description = None;
                event.location = None;
                to_local_event(event)
            })
            .collect();
        // Запоздавший ответ не должен возвращать старую копию из соседней недели.
        let mut newer_ranges: Vec<_> = self
            .ranges
            .iter()
            .filter_map(|(&other_key, slot)| {
                let confirmed = slot.confirmed.as_ref()?;
                (slot.confirmed_revision > revision).then_some((
                    slot.confirmed_revision,
                    other_key,
                    &confirmed.events,
                ))
            })
            .collect();
        newer_ranges.sort_unstable_by_key(|(revision, ..)| *revision);
        for (_, newer_key, newer_events) in newer_ranges {
            let newer_ids = newer_events.iter().map(|event| event.id).collect();
            reconcile_events(&mut events, key, newer_key, newer_events, &newer_ids);
        }

        let updated_ids = events.iter().map(|event| event.id).collect();
        for (&other_key, slot) in &mut self.ranges {
            if other_key != key
                && slot.confirmed_revision < revision
                && let Some(confirmed) = &mut slot.confirmed
            {
                reconcile_events(&mut confirmed.events, other_key, key, &events, &updated_ids);
            }
        }
        let slot = self
            .ranges
            .get_mut(&key)
            .expect("запрос владеет диапазоном");
        self.created_events.retain(|_, event| {
            let start = event.starts_at.date();
            start < key.0 || start >= key.1
        });
        slot.confirmed = Some(ConfirmedRange {
            events,
            confirmed_at: Instant::now(),
            dirty: slot.dirty_during_request,
            used_at: slot.used_at,
        });
        slot.confirmed_revision = revision;
        slot.error = None;
        slot.loading = false;
    }

    /// Добавляет подтверждённое событие и меняет дату на день его начала.
    fn confirm_created_event(
        &mut self,
        event: workspace_core::calendar::CalendarEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(event) = to_local_event(event) else {
            self.refresh_from_server(cx);
            return;
        };
        if let Some(calendar) = self
            .state
            .calendars
            .iter_mut()
            .find(|calendar| calendar.id == event.calendar_id)
        {
            calendar.visible = true;
        }
        // Снимок, начатый до подтверждения POST, мог ещё не содержать новый UUID.
        for (&key, slot) in &mut self.ranges {
            if !event_intersects_range(&event, key) {
                continue;
            }
            if slot.loading {
                self.range_tasks.remove(&key);
                slot.loading = false;
            }
            if let Some(confirmed) = &mut slot.confirmed {
                confirmed.events.retain(|row| row.id != event.id);
                confirmed.events.push(event.clone());
            }
        }
        self.state.current_date = event.starts_at.date();
        self.created_events.insert(event.id, event);
        self.load_schedule(cx);
    }

    /// Убирает расписание и карточку, если сервер отклонил допуск к календарю.
    fn clear_access(&mut self, message: String) {
        self.catalog_task.take();
        self.catalog_fresh_until = None;
        self.catalog_error = Some(message);
        self.catalog_unlisted.clear();
        self.state.calendars.clear();
        self.create.target = None;
        self.created_events.clear();
        self.range_tasks.clear();
        self.ranges.clear();
        self.close_event_details();
    }

    /// Возвращает границы диапазона, на который смотрит пользователь.
    fn visible_key(&self) -> RangeKey {
        let range = visible_range(self.state.current_date, self.state.mode);
        (range.start, range.end_exclusive)
    }

    /// Передаёт экрану данные диапазонов, новый статус и возможную ошибку фоновой сверки.
    fn publish_schedule(&mut self, cx: &mut Context<Self>) {
        self.refresh_visible_events(&self.target_ranges());
        self.update_schedule_state();
        self.publish(cx);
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
        let visible_key = self.visible_key();
        let confirmed_calendars: HashSet<_> = self
            .state
            .calendars
            .iter()
            .map(|calendar| calendar.id)
            .collect();
        let visible_confirmed = self
            .ranges
            .get(&visible_key)
            .is_some_and(|slot| slot.confirmed.is_some());
        let mut unique = HashMap::<Uuid, CalendarEvent>::new();
        for range in targets {
            let key = (range.start, range.end_exclusive);
            if let Some(confirmed) = self
                .ranges
                .get(&key)
                .and_then(|slot| slot.confirmed.as_ref())
            {
                for event in &confirmed.events {
                    if !confirmed_calendars.contains(&event.calendar_id) {
                        continue;
                    }
                    if key != visible_key
                        && visible_confirmed
                        && event_intersects_range(event, visible_key)
                    {
                        // Копия из соседней недели не дополняет подтверждённый видимый период.
                        continue;
                    }
                    unique.entry(event.id).or_insert_with(|| event.clone());
                }
            }
        }
        for event in self.created_events.values() {
            if confirmed_calendars.contains(&event.calendar_id)
                && targets
                    .iter()
                    .any(|range| event_intersects_range(event, (range.start, range.end_exclusive)))
            {
                unique.insert(event.id, event.clone());
            }
        }
        let mut events: Vec<_> = unique.into_values().collect();
        events.sort_by_key(|event| (event.starts_at, event.ends_at, event.id));
        self.state.events = events;
    }

    /// Ставит состояние только по каталогу и диапазону, который сейчас видит пользователь.
    fn update_schedule_state(&mut self) {
        let key = self.visible_key();
        let current = self.ranges.get(&key);
        self.state.load = if self.catalog_fresh_until.is_some()
            && (current.is_some_and(|slot| slot.confirmed.is_some())
                || self.created_events.values().any(|event| {
                    self.catalog_contains(event.calendar_id) && event_intersects_range(event, key)
                })) {
            LoadState::Ready
        } else if let Some(message) = self.catalog_error.clone() {
            LoadState::Error(message)
        } else if let Some(message) = current.and_then(|slot| slot.error.clone()) {
            LoadState::Error(message)
        } else {
            LoadState::Loading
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
                slot.excluded_calendars.clear();
                slot.request_id = slot.request_id.wrapping_add(1);
                slot.confirmed.is_none()
            } else {
                false
            };
            if remove {
                self.ranges.remove(&key);
            }
        }
    }

    /// Снимает карточку и инвалидирует её незавершённый запрос.
    fn close_event_details(&mut self) {
        self.details_revision = self.details_revision.wrapping_add(1);
        self.details_task.take();
        self.details_calendar_id = None;
        self.state.selected_event = None;
        self.state.details = None;
        self.state.details_load = LoadState::Ready;
    }

    /// Загружает карточку только для UUID с известным источником в каталоге.
    fn load_details(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let calendar_id = if self.state.selected_event == Some(id) {
            self.details_calendar_id
        } else {
            self.state
                .events
                .iter()
                .find(|event| event.id == id)
                .map(|event| event.calendar_id)
        };
        let Some(calendar_id) = calendar_id.filter(|id| self.catalog_contains(*id)) else {
            self.publish(cx);
            return;
        };
        self.details_revision = self.details_revision.wrapping_add(1);
        let revision = self.details_revision;
        self.details_task.take();
        self.details_calendar_id = Some(calendar_id);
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
                let session_rejected = matches!(&reply, Ok(Err(error)) if inactive_session(error));
                match calendar_result(reply, page.language) {
                    Ok(Some(event)) if !page.catalog_contains(event.calendar_id) => {
                        page.close_event_details();
                    }
                    Ok(event) => {
                        if let Some(event) = &event {
                            page.details_calendar_id = Some(event.calendar_id);
                        }
                        page.state.details = event.and_then(to_local_event);
                        page.state.details_load = LoadState::Ready;
                    }
                    Err(message) if session_rejected => {
                        page.clear_access(message);
                        page.publish_schedule(cx);
                        return;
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
        let refresh_error = if state.load == LoadState::Ready {
            self.ranges
                .get(&self.visible_key())
                .and_then(|slot| slot.error.clone())
                .or_else(|| self.catalog_error.clone())
        } else {
            None
        };
        self.view.update(cx, |view, cx| {
            view.set_schedule_refresh_error(refresh_error);
            view.set_create_available(self.create.available(), cx);
            view.set_state(state, cx);
        });
        cx.notify();
    }

    /// Позволяет тесту проверить, что список получен для активного входа.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_state(&self) -> &CalendarState {
        &self.state
    }

    /// Сдвигает только метку каталога за границу свежести для loopback.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn age_catalog_for_test(&mut self) {
        *self
            .catalog_fresh_until
            .as_mut()
            .expect("перед старением каталог должен быть загружен") = Instant::now();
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
        Ok(Err(error)) if inactive_session(&error) => {
            Err(language.tr("calendar.error.sessionUnavailable").to_owned())
        }
        Ok(Err(
            CalendarError::Temporary | CalendarError::Auth(AuthError::Iam(IamError::Temporary)),
        ))
        | Err(RequestError::Busy) => Err(language.tr("calendar.error.temporary").to_owned()),
        _ => Err(language.tr("calendar.error.unavailable").to_owned()),
    }
}

/// Определяет отказ, после которого нельзя оставлять ранее полученные данные.
fn access_denied<T>(reply: &Result<Result<T, CalendarError>, RequestError>) -> bool {
    matches!(reply, Ok(Err(error)) if *error == CalendarError::Forbidden || inactive_session(error))
}

/// Узнаёт ответ, который больше не разрешает читать данные текущего входа.
fn inactive_session(error: &CalendarError) -> bool {
    matches!(
        error,
        CalendarError::Unauthorized
            | CalendarError::Auth(
                AuthError::SessionUnavailable
                    | AuthError::ReauthenticationRequired
                    | AuthError::LogoutPending
                    | AuthError::Iam(IamError::ReauthenticationRequired),
            )
    )
}

/// Проверяет пересечение события с местными границами периода, конец не входит.
fn event_intersects_range(event: &CalendarEvent, key: RangeKey) -> bool {
    event.starts_at.date() < key.1
        && (event.ends_at.date() > key.0
            || (event.ends_at.date() == key.0 && event.ends_at.time() != chrono::NaiveTime::MIN))
}

/// Обновляет старый период по более новому ответу, включая переносы и удаления.
fn reconcile_events(
    events: &mut Vec<CalendarEvent>,
    range: RangeKey,
    newer_range: RangeKey,
    newer_events: &[CalendarEvent],
    newer_ids: &HashSet<Uuid>,
) {
    events.retain(|event| {
        !newer_ids.contains(&event.id) && !event_intersects_range(event, newer_range)
    });
    events.extend(
        newer_events
            .iter()
            .filter(|event| event_intersects_range(event, range))
            .cloned(),
    );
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

/// Выбирает единственный доступный личный календарь или основной среди нескольких.
fn personal_calendar(items: &[CalendarSummary]) -> Option<Uuid> {
    let mut writable = items.iter().filter(|item| item.is_personal_writable());
    let first = writable.next()?;
    if writable.clone().next().is_none() {
        return Some(first.id);
    }
    let mut primary = std::iter::once(first)
        .chain(writable)
        .filter(|item| item.primary);
    let preferred = primary.next()?;
    primary.next().is_none().then_some(preferred.id)
}

/// Выбирает воспроизводимый цвет календаря по его UUID.
fn calendar_color(id: Uuid) -> u32 {
    let bytes = id.as_bytes();
    (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2])
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;

    /// Выбирает только личный доступный календарь с однозначным назначением.
    #[test]
    fn personal_calendar_selection_requires_a_unique_destination() {
        let local = |id, primary| CalendarSummary {
            id: Uuid::from_u128(id),
            name: "Личный".into(),
            primary,
            read_only: false,
            external_account_id: None,
        };
        let single = local(1, false);
        let primary = local(2, true);
        let imported = CalendarSummary {
            external_account_id: Some(Uuid::from_u128(10)),
            ..local(3, true)
        };
        let read_only = CalendarSummary {
            read_only: true,
            ..local(4, true)
        };
        assert_eq!(
            personal_calendar(&[imported.clone(), single.clone(), read_only]),
            Some(single.id)
        );
        assert_eq!(
            personal_calendar(&[single.clone(), primary.clone()]),
            Some(primary.id)
        );
        assert_eq!(personal_calendar(&[single, local(5, false)]), None);
        assert_eq!(personal_calendar(&[primary, local(6, true)]), None);
        assert_eq!(personal_calendar(&[imported]), None);
    }

    /// Проверяет свежесть подтверждённой пустой выдачи до и после истечения срока.
    #[test]
    fn empty_confirmed_range_expires() {
        let mut range = ConfirmedRange {
            events: Vec::new(),
            confirmed_at: Instant::now(),
            dirty: false,
            used_at: 0,
        };
        assert!(!range.needs_reconcile());
        range.confirmed_at -= RANGE_TTL;
        assert!(range.needs_reconcile());
    }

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
