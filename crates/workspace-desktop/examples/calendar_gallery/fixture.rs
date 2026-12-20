//! Даёт календарю одну повторяемую неделю, используемую окном галереи и сценами сравнения.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use uuid::Uuid;
use workspace_desktop::gpui_client::{
    Language,
    calendar::{CalendarEvent, CalendarMode, CalendarSource, CalendarState, LoadState},
};

/// Создаёт одинаковое состояние ноября для дневного, недельного и месячного вида.
pub fn fixture(mode: CalendarMode, language: Language) -> CalendarState {
    let date = NaiveDate::from_ymd_opt(2025, 11, 10).expect("фиксированная дата календаря");
    let ids = (1..=6).map(Uuid::from_u128).collect::<Vec<_>>();
    let events = vec![
        event(
            101,
            ids[0],
            date,
            "Синхронизация",
            12,
            0,
            13,
            0,
            "Комната 3",
            "Обсуждение задач на неделю.",
        ),
        event(
            102,
            ids[1],
            date,
            "Синхронизация",
            12,
            0,
            13,
            0,
            "Звонок",
            "Проверяем новый макет календаря.",
        ),
        event(
            103,
            ids[2],
            date,
            "Интервью",
            15,
            30,
            17,
            0,
            "Видеозвонок",
            "Проверяем новый макет календаря.",
        ),
        event(
            104,
            ids[1],
            date + Duration::days(1),
            "Презентация",
            14,
            0,
            15,
            0,
            "",
            "Собрать и проверить кандидат.",
        ),
        event(
            105,
            ids[0],
            date + Duration::days(2),
            "Синхронизация",
            11,
            0,
            12,
            0,
            "",
            "",
        ),
        event(
            106,
            ids[3],
            date + Duration::days(2),
            "Обзор продукта",
            11,
            0,
            13,
            0,
            "",
            "",
        ),
        event(
            107,
            ids[1],
            date + Duration::days(3),
            "Презентация",
            14,
            0,
            15,
            30,
            "",
            "",
        ),
        event(
            108,
            ids[4],
            date + Duration::days(4),
            "Обзор продукта",
            11,
            0,
            12,
            0,
            "",
            "",
        ),
        event(
            109,
            ids[5],
            date + Duration::days(4),
            "Встреча команды",
            15,
            0,
            16,
            0,
            "",
            "",
        ),
    ];
    let details = (mode == CalendarMode::Day).then(|| events[0].clone());
    CalendarState {
        language,
        today: date,
        now: date
            .and_hms_opt(10, 15, 0)
            .expect("время галереи входит в сутки"),
        current_date: date,
        mode,
        calendars: ids
            .into_iter()
            .zip([
                ("Работа", "Work", 0x3b3466),
                ("Личное", "Personal", 0x1f3a63),
                ("Разработка", "Engineering", 0x1d4a36),
                ("Продукт", "Product", 0x4d3f14),
                ("Внешние встречи", "External meetings", 0x54262b),
                ("Команда", "Team", 0x3b3466),
            ])
            .map(|(id, (ru, en, color))| CalendarSource {
                writable: true, // Тестовый календарь доступен для записи.
                id,
                name: if language.code() == "en" { en } else { ru }.into(),
                color,
                visible: true,
            })
            .collect(),
        events,
        load: LoadState::Ready,
        selected_event: details.as_ref().map(|event| event.id),
        details,
        details_load: LoadState::Ready,
    }
}

/// Создаёт встречу в указанном локальном дне для галерейного снимка.
fn event(
    id: u128,
    calendar_id: Uuid,
    date: NaiveDate,
    title: &str,
    from_hour: u32,
    from_minute: u32,
    to_hour: u32,
    to_minute: u32,
    location: &str,
    description: &str,
) -> CalendarEvent {
    CalendarEvent {
        id: Uuid::from_u128(id),
        calendar_id,
        title: title.into(),
        starts_at: NaiveDateTime::new(
            date,
            chrono::NaiveTime::from_hms_opt(from_hour, from_minute, 0)
                .expect("верное время встречи"),
        ),
        ends_at: NaiveDateTime::new(
            date,
            chrono::NaiveTime::from_hms_opt(to_hour, to_minute, 0).expect("верное время встречи"),
        ),
        description: (!description.is_empty()).then(|| description.into()),
        location: (!location.is_empty()).then(|| location.into()),
    }
}
