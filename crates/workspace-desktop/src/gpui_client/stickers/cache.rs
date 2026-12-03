//! Сохраняет страницы каталога и декодированные превью между открытиями пикера.
//! Данные принадлежат только одному рабочему профилю и поколению входа.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::{App, Global};
use uuid::Uuid;
use workspace_core::messenger::stickers::{StickerPage, WorkspaceSticker};

use crate::gpui_client::contracts::AccountSession;

use super::{Filter, PAGE_SIZE, media::Preview};

const MAX_QUERIES: usize = 8;
const MAX_ITEMS: usize = PAGE_SIZE as usize * 4;
const MAX_PREVIEWS: usize = 64;
const MAX_PREVIEW_BYTES: usize = 128 * 1024 * 1024;

/// Разводит локальные данные разных профилей, аккаунтов и повторных входов.
#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Scope {
    pub(super) runtime: u64, // Идентификатор запущенного рабочего профиля.
    pub(super) session: AccountSession, // Полный контекст и поколение авторизации.
}

/// Серверный поиск, включая пустой запрос без поисковой строки.
#[derive(Clone, Eq, PartialEq)]
pub(super) struct Query {
    pub(super) filter: Filter, // Текущий раздел каталога.
    pub(super) text: String,   // Поисковый текст без внешних пробелов.
}

/// Страницы, которые можно снова показать в уже открывавшемся фильтре.
#[derive(Clone)]
pub(super) struct Catalog {
    pub(super) first: StickerPage, // Снимок для проверки актуальности уже открытых страниц.
    pub(super) items: Vec<WorkspaceSticker>, // Все сохранённые карточки в порядке выдачи.
    pub(super) cursor: Option<String>, // Курсор для продолжения с последней сохранённой страницы.
}

/// Ограниченный кэш представления в текущем рабочем окне GPUI.
#[derive(Default)]
pub(super) struct Cache {
    scope: Option<Scope>, // Владелец всех записей. None означает пустой кэш.
    queries: VecDeque<(Query, Catalog)>, // Последние открытые запросы.
    previews: VecDeque<(Uuid, Preview)>, // Последние показанные кадры до 160 × 160.
    revoked: HashMap<Scope, HashSet<Uuid>>, // Подтверждённые отказы не дают поздним ответам вернуть карточку.
    pub(super) can_manage: Option<bool>, // Проверенное в текущем входе право управления каталогом.
}

impl Global for Cache {}

impl Cache {
    /// Начинает показ каталога в текущем аккаунте, освобождая данные предыдущего входа.
    pub(super) fn select(app: &mut App, scope: &Scope) {
        let cache = app.default_global::<Self>();
        if cache.scope.as_ref() != Some(scope) {
            cache.clear();
            cache.scope = Some(scope.clone());
        }
    }

    /// Возвращает данные только тому же рабочему профилю и входу.
    pub(super) fn read<'a>(app: &'a App, scope: &Scope) -> Option<&'a Self> {
        app.try_global::<Self>()
            .filter(|cache| cache.scope.as_ref() == Some(scope))
    }

    /// Меняет уже выбранный кэш. Поздний ответ старого входа не может открыть его снова.
    pub(super) fn write<'a>(app: &'a mut App, scope: &Scope) -> Option<&'a mut Self> {
        Self::read(app, scope)?;
        Some(app.global_mut::<Self>())
    }

    /// Проверяет отзыв в точном рабочем входе, в том числе когда сейчас выбран другой аккаунт.
    pub(super) fn is_revoked(app: &App, scope: &Scope, id: Uuid) -> bool {
        app.try_global::<Self>()
            .and_then(|cache| cache.revoked.get(scope))
            .is_some_and(|ids| ids.contains(&id))
    }

    /// Запоминает отказ, сохраняя активные страницы другого входа.
    pub(super) fn revoke(app: &mut App, scope: &Scope, id: Uuid) -> bool {
        if Self::is_revoked(app, scope, id) {
            return false;
        }
        let cache = app.default_global::<Self>();
        cache.revoked.entry(scope.clone()).or_default().insert(id);
        if cache.scope.as_ref() == Some(scope) {
            cache.remove(id);
        }
        true
    }

    /// Отдаёт сохранённые страницы и поднимает запрос в порядке недавно открытых.
    pub(super) fn catalog(&mut self, query: &Query) -> Option<Catalog> {
        let index = self.queries.iter().position(|(key, _)| key == query)?;
        let entry = self.queries.remove(index)?;
        let catalog = entry.1.clone();
        self.queries.push_back(entry);
        Some(catalog)
    }

    /// Запоминает серверный ответ. У длинной выдачи ограничивает вес кэша первой страницей.
    pub(super) fn store_catalog(&mut self, query: Query, mut catalog: Catalog) {
        if let Some(revoked) = self
            .scope
            .as_ref()
            .and_then(|scope| self.revoked.get(scope))
        {
            catalog
                .first
                .items
                .retain(|card| !revoked.contains(&card.id));
            catalog.items.retain(|card| !revoked.contains(&card.id));
        }
        if catalog.items.len() > MAX_ITEMS {
            catalog.items.clone_from(&catalog.first.items);
            catalog.cursor.clone_from(&catalog.first.next_page_marker);
        }
        self.queries.retain(|(key, _)| key != &query);
        if self.queries.len() == MAX_QUERIES {
            self.queries.pop_front();
        }
        self.queries.push_back((query, catalog));
    }

    /// Читает готовый кадр для плитки каталога.
    pub(super) fn preview(&self, id: Uuid) -> Option<&Preview> {
        self.previews
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, image)| image)
    }

    /// Сохраняет готовый кадр и ограничивает число декодированных копий в окне.
    pub(super) fn store_preview(&mut self, id: Uuid, mut image: Preview) {
        if self
            .scope
            .as_ref()
            .and_then(|scope| self.revoked.get(scope))
            .is_some_and(|ids| ids.contains(&id))
        {
            return;
        }
        if let Some(index) = self.previews.iter().position(|(key, _)| *key == id)
            && let Some((_, existing)) = self.previews.remove(index)
            && !image.motion_decoded
            && existing.motion_decoded
            && image.digest == existing.digest
        {
            image = existing;
        }
        let mut bytes = self
            .previews
            .iter()
            .map(|(_, image)| image.bytes)
            .sum::<usize>();
        while self.previews.len() >= MAX_PREVIEWS || bytes + image.bytes > MAX_PREVIEW_BYTES {
            let Some((_, removed)) = self.previews.pop_front() else {
                return;
            };
            bytes -= removed.bytes;
        }
        self.previews.push_back((id, image));
    }

    /// Выкидывает недоступную карточку из всех сохранённых страниц и освобождает её кадр.
    fn remove(&mut self, id: Uuid) {
        self.previews.retain(|(key, _)| *key != id);
        for (_, catalog) in &mut self.queries {
            catalog.first.items.retain(|card| card.id != id);
            catalog.items.retain(|card| card.id != id);
        }
    }

    /// Обновляет отметку известной карточки и убирает снятое избранное из его фильтра.
    pub(super) fn favorite(&mut self, id: Uuid, favorite: bool) {
        if favorite {
            // Список мог быть пустым, а принадлежность произвольному поиску известна серверу.
            self.queries
                .retain(|(query, _)| query.filter != Filter::Favorites);
        }
        for (query, catalog) in &mut self.queries {
            for items in [&mut catalog.first.items, &mut catalog.items] {
                if query.filter == Filter::Favorites && !favorite {
                    items.retain(|card| card.id != id);
                } else if let Some(card) = items.iter_mut().find(|card| card.id == id) {
                    card.is_favorite = favorite;
                }
            }
        }
    }

    /// Сбрасывает страницы после изменения карточек; их неизменные изображения остаются в памяти.
    pub(super) fn invalidate_queries(&mut self) {
        self.queries.clear();
    }

    /// Сбрасывает просмотренные данные после подтверждённой потери доступа к каталогу.
    pub(super) fn clear(&mut self) {
        self.queries.clear();
        self.previews.clear();
        self.can_manage = None;
    }
}
