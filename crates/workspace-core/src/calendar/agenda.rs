//! Читает общую повестку и сверяет события с календарями текущего входа.

use std::collections::HashSet;

use super::{CalendarClient, CalendarError, CalendarEvent, CalendarRange};
use crate::context::{OwnerContext, SessionGeneration};

/// Событие личной повестки и доступность изменений его календаря.
pub struct CalendarDayEvent {
    pub event: CalendarEvent, // Событие в UTC из подтверждённого личного календаря.
    pub writable: bool,       // Разрешено записывать события в этот календарь.
}

impl CalendarClient {
    /// Возвращает события личной повестки после сверки календарей и UUID.
    pub async fn day_events(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        range: CalendarRange,
    ) -> Result<Vec<CalendarDayEvent>, CalendarError> {
        let catalog = self.calendar_catalog(owner, generation).await?;
        let calendars: HashSet<_> = catalog.iter().map(|calendar| calendar.id).collect();
        let internal: HashSet<_> = catalog
            .iter()
            .filter(|calendar| calendar.external_account_id.is_none())
            .map(|calendar| calendar.id)
            .collect();
        let writable: HashSet<_> = catalog
            .iter()
            .filter(|calendar| calendar.is_personal_writable())
            .map(|calendar| calendar.id)
            .collect();
        let events = self.events_in_range(owner, generation, range).await?;

        // Ответ с неизвестным календарём или повтором UUID нельзя показать как точную повестку.
        let mut ids = HashSet::new();
        if events
            .iter()
            .any(|event| !calendars.contains(&event.calendar_id) || !ids.insert(event.id))
        {
            return Err(CalendarError::InvalidResponse);
        }
        Ok(events
            .into_iter()
            .filter(|event| internal.contains(&event.calendar_id))
            .map(|event| CalendarDayEvent {
                writable: writable.contains(&event.calendar_id),
                event,
            })
            .collect())
    }
}
