//! Показывает каталог стикеров и ограниченные по правам действия управления.
//! Сначала описаны события и состояние, затем запросы, фильтры и отрисовка карточек.

mod cache;
pub(in crate::gpui_client) mod media;

use std::{collections::HashSet, io::Read};

use futures::{StreamExt, stream};

use gpui::{
    App, Context, Div, Entity, EventEmitter, Pixels, Render, Stateful, Task, Window, div,
    prelude::*, px,
};
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, SessionSnapshot, SessionStatus},
    messenger::stickers::{
        StickerCategory, StickerError, StickerListQuery, StickerMediaBytes, StickerPage,
        StickerUpdateBody, WorkspaceSticker,
    },
    runtime::SourceError,
};

use super::{
    contracts::{AccountSession, ConversationAddress},
    preferences::{Language, Preferences},
    runtime::{RequestError, RuntimeClient, WorkerServices},
    ui::{EmojiPicker, Icon, Palette, TextInput, TextRole, animation::Motion, label},
};

use cache::{Cache, Catalog, Query, Scope};
use media::{Preview, decode_attempt, sticker_image};

const PAGE_SIZE: u8 = 24;
const MAX_QUERY_CHARS: usize = 200;
const PREVIEW_REQUESTS: usize = 4;

/// Возвращает выбранный UUID родителю, который отправляет отдельное сообщение.
#[derive(Clone, Debug)]
pub(in crate::gpui_client) enum StickerPickerEvent {
    Selected(Uuid),    // UUID каталога для ссылки urn:sticker.
    Unavailable(Uuid), // История очищает превью с подтверждённым отказом.
}

/// Разделы каталога, между которыми переключается пользователь.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Filter {
    All,       // Все карточки.
    Favorites, // Избранное текущего пользователя.
    Gif,       // Только анимации.
    Sticker,   // Только статичные изображения.
}

/// Данные и состояние каталога одного открытого разговора.
pub(in crate::gpui_client) struct StickerPicker {
    runtime: RuntimeClient,       // Фоновый исполнитель авторизованных запросов.
    address: ConversationAddress, // Полный адрес разговора, которому принадлежит ответ.
    scope: Scope,                 // Владелец общих страниц и превью этого входа.
    language: Language,           // Язык аккаунта для всех подписей этого экрана.
    search: Entity<TextInput>,    // Поле поиска с системным вводом и выделением.
    _search_updates: gpui::Subscription, // Перечитывает каталог после изменения запроса.
    _motion_updates: gpui::Subscription, // Включает или выключает кадры по общей настройке.
    _cache_updates: gpui::Subscription, // Убирает карточку, которую отозвал другой экран того же входа.
    items: Vec<WorkspaceSticker>,       // Текущая серверная страница каталога.
    visible: HashSet<Uuid>,             // Плитки, пересёкшие видимую область последней раскладки.
    animated: bool,                     // Движение включено в настройках профиля.
    query: Option<Query>,               // Фильтр и текст, которым соответствуют текущие карточки.
    first: Option<StickerPage>,         // None, пока первая страница ещё недоступна.
    cursor: Option<String>,             // Непрозрачный указатель следующей страницы.
    filter: Filter,                     // Текущий фильтр каталога.
    loading: bool,                      // Идёт запрос страницы или следующего фрагмента.
    loading_more: bool,                 // Индикатор нужен, когда пользователь явно попросил ещё.
    error: bool,                        // Последний запрос каталога завершился ошибкой.
    favorite_error: bool,               // Последняя операция избранного завершилась ошибкой.
    pending_favorites: HashSet<Uuid>,   // Избранное меняется для этих карточек.
    manage_error: bool,                 // Последняя команда управления завершилась ошибкой.
    permission_checked: bool,           // Проверка доступа к управлению завершена.
    can_manage: bool,                   // Core подтвердил право управления каталогом.
    managing: bool,                     // Показан экран загрузки и управления карточками.
    pending: bool,                      // Идёт изменение каталога; закрытие временно запрещено.
    deleting: Option<Uuid>,             // Требуется подтверждение удаления этой карточки.
    selected_for_edit: Option<WorkspaceSticker>, // Карточка, открытая в редакторе.
    edit_category: StickerCategory,     // Категория, выбранная в форме метаданных.
    title: Entity<TextInput>,           // Черновик названия карточки.
    alt_text: Entity<TextInput>,        // Черновик описания для доступности.
    tags: Entity<TextInput>,            // Черновик меток, разделённых запятыми.
    emoji: Entity<TextInput>,           // Черновик эмодзи, разделённых запятыми.
    load_task: Option<Task<()>>,        // Последняя загрузка, отменяемая новым запросом.
    preview_task: Option<Task<()>>,     // Загрузка превью отменяется при смене страницы.
    debounce_task: Option<Task<()>>,    // Задержка поиска, заменяемая новым вводом.
    catalog_revision: u64,              // Отсекает ответы от старого поиска или фильтра.
}

impl StickerPicker {
    /// Создаёт каталог для беседы и восстанавливает известную страницу текущего входа.
    pub(in crate::gpui_client) fn new(
        runtime: RuntimeClient,
        address: ConversationAddress,
        language: Language,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut input = TextInput::for_search(String::new(), cx);
            input.set_placeholder(language.tr("desktop.messenger.stickers.search"), cx);
            input
        });
        let title = cx.new(|cx| {
            TextInput::new(
                "sticker-title",
                language.tr("desktop.messenger.stickers.title"),
                false,
                cx,
            )
        });
        let alt_text = cx.new(|cx| {
            TextInput::new(
                "sticker-alt",
                language.tr("desktop.messenger.stickers.altText"),
                false,
                cx,
            )
        });
        let tags = cx.new(|cx| {
            TextInput::new(
                "sticker-tags",
                language.tr("desktop.messenger.stickers.tags"),
                false,
                cx,
            )
        });
        let emoji = cx.new(|cx| {
            TextInput::new(
                "sticker-emoji",
                language.tr("desktop.messenger.stickers.emoji"),
                false,
                cx,
            )
        });
        let search_updates = cx.observe(&search, move |picker, search, cx| {
            let query = search.read(cx).text().to_owned();
            picker.search_changed(query, cx);
        });
        let scope = cache_scope(&runtime, &address);
        Cache::select(cx, &scope);
        let permission = Cache::read(cx, &scope).and_then(|cache| cache.can_manage);
        let motion_updates = cx.observe_global::<Preferences>(|picker, cx| {
            let animated = Motion::from_preference(Preferences::animations_enabled(cx)).allows();
            if picker.animated != animated {
                picker.animated = animated;
                picker.load_previews(cx);
                cx.notify();
            }
        });
        let cache_updates = cx.observe_global::<Cache>(|picker, cx| {
            let before = picker.items.len();
            let scope = &picker.scope;
            picker
                .items
                .retain(|card| !Cache::is_revoked(cx, scope, card.id));
            if let Some(first) = &mut picker.first {
                first
                    .items
                    .retain(|card| !Cache::is_revoked(cx, scope, card.id));
            }
            if picker.items.len() != before {
                cx.notify();
            }
        });
        let mut picker = Self {
            runtime,
            address,
            scope,
            language,
            search,
            _search_updates: search_updates,
            _motion_updates: motion_updates,
            _cache_updates: cache_updates,
            items: Vec::new(),
            visible: HashSet::new(),
            animated: Motion::from_preference(Preferences::animations_enabled(cx)).allows(),
            query: None,
            first: None,
            cursor: None,
            filter: Filter::All,
            loading: false,
            loading_more: false,
            error: false,
            favorite_error: false,
            pending_favorites: HashSet::new(),
            manage_error: false,
            permission_checked: permission.is_some(),
            can_manage: permission.unwrap_or(false),
            managing: false,
            pending: false,
            deleting: None,
            selected_for_edit: None,
            edit_category: StickerCategory::Sticker,
            title,
            alt_text,
            tags,
            emoji,
            load_task: None,
            preview_task: None,
            debounce_task: None,
            catalog_revision: 0,
        };
        picker.show_catalog(cx);
        if permission.is_none() {
            picker.check_permission(cx);
        }
        picker
    }

    /// Переводит фокус к поиску каталога или к первому полю открытой формы.
    pub(in crate::gpui_client) fn focus_entry(&self, window: &mut Window, app: &App) {
        let input = if self.selected_for_edit.is_some() {
            &self.title
        } else {
            &self.search
        };
        input.read(app).focus(window);
    }

    /// Разрешает закрытие только вне запроса изменения и обязательного диалога.
    pub(in crate::gpui_client) fn can_close(&self) -> bool {
        !self.pending && self.deleting.is_none() && self.selected_for_edit.is_none()
    }

    /// Проверяет, что текущий каталог загрузил карточки и право управления.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_management_ready(&self) -> bool {
        self.can_manage && !self.items.is_empty()
    }

    /// Проверяет карточку и её кадр в действительно открытом фильтре.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_tile(
        &self,
        id: Uuid,
        favorites: bool,
        app: &App,
    ) -> Option<(bool, bool)> {
        let expected = if favorites {
            Filter::Favorites
        } else {
            Filter::All
        };
        if self.managing || self.filter != expected {
            return None;
        }
        let has_card = self.items.iter().any(|card| card.id == id);
        let has_preview = has_card
            && Cache::read(app, &self.scope).is_some_and(|cache| cache.preview(id).is_some());
        Some((has_card, has_preview))
    }

    /// Показывает последний снимок нового фильтра, если он уже открывался.
    fn select_query(&mut self, cx: &mut Context<Self>) -> Option<Query> {
        let text = self.search.read(cx).text();
        let query = (text.chars().count() <= MAX_QUERY_CHARS).then(|| Query {
            filter: self.filter,
            text: text.trim().to_owned(),
        });
        if self.query != query {
            self.items.clear();
            self.visible.clear();
            self.first = None;
            self.cursor = None;
            self.query = query.clone();
            if let Some(query) = &query
                && let Some(cache) = Cache::write(cx, &self.scope)
                && let Some(catalog) = cache.catalog(query)
            {
                self.items = catalog.items;
                self.first = Some(catalog.first);
                self.cursor = catalog.cursor;
            }
        }
        query
    }

    /// Использует уже известную страницу, запрашивая каталог только при промахе.
    fn show_catalog(&mut self, cx: &mut Context<Self>) {
        self.select_query(cx);
        if self.first.is_none() {
            self.load_catalog(None, cx);
            return;
        }
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        self.load_task.take();
        self.loading = false;
        self.loading_more = false;
        self.error = false;
        self.load_previews(cx);
        cx.notify();
    }

    /// Запрашивает неизвестный фильтр, явное продолжение или страницу после изменения каталога.
    fn load_catalog(&mut self, marker: Option<String>, cx: &mut Context<Self>) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        self.load_task.take();
        self.preview_task.take();
        let Some(query) = self.select_query(cx) else {
            self.error = false;
            self.loading = false;
            self.loading_more = false;
            cx.notify();
            return;
        };
        let revision = self.catalog_revision;
        let mut request = StickerListQuery {
            q: (!query.text.is_empty()).then(|| query.text.clone()),
            page_limit: Some(PAGE_SIZE),
            page_marker: marker.clone(),
            ..Default::default()
        };
        match query.filter {
            Filter::All => {}
            Filter::Favorites => request.favorite = Some(true),
            Filter::Gif => request.category = Some(StickerCategory::Gif),
            Filter::Sticker => request.category = Some(StickerCategory::Sticker),
        }
        self.loading = true;
        self.loading_more = marker.is_some();
        self.error = false;
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        self.load_task = Some(cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = catalog_session(&services, &address)?;
                    services
                        .messenger
                        .stickers(&services.sync)
                        .list(&session, request)
                        .await
                })
                .await;
            let _ = target.update(cx, |picker, cx| {
                if reply.address != picker.address || picker.catalog_revision != revision {
                    return;
                }
                picker.loading = false;
                picker.loading_more = false;
                match reply.value {
                    Ok(Ok(mut page)) => {
                        page.items
                            .retain(|card| !Cache::is_revoked(cx, &picker.scope, card.id));
                        if marker.is_some() {
                            let mut known: HashSet<_> =
                                picker.items.iter().map(|card| card.id).collect();
                            picker.items.extend(
                                page.items.into_iter().filter(|card| known.insert(card.id)),
                            );
                            picker.cursor = page.next_page_marker;
                        } else if picker.first.as_ref() != Some(&page) {
                            picker.items.clone_from(&page.items);
                            picker.cursor.clone_from(&page.next_page_marker);
                            picker.first = Some(page);
                        }
                        if let Some(first) = &picker.first
                            && let Some(cache) = Cache::write(cx, &picker.scope)
                        {
                            cache.store_catalog(
                                query,
                                Catalog {
                                    first: first.clone(),
                                    items: picker.items.clone(),
                                    cursor: picker.cursor.clone(),
                                },
                            );
                        }
                        picker.load_previews(cx);
                    }
                    Ok(Err(ref error)) if access_lost(error) => picker.forget_catalog(cx),
                    Err(RequestError::Stopped) => picker.forget_catalog(cx),
                    _ => {
                        picker.error = picker.first.is_none() || marker.is_some();
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Сразу показывает известный поиск и отправляет новый запрос после паузы ввода.
    fn search_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.debounce_task.take();
        self.load_task.take();
        self.preview_task.take();
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let valid = self.select_query(cx).is_some();
        self.loading = valid && self.first.is_none();
        self.loading_more = false;
        self.error = false;
        if self.first.is_some() {
            self.load_previews(cx);
        } else if valid {
            let target = cx.weak_entity();
            let timer = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(250));
            self.debounce_task = Some(cx.spawn(async move |_, cx| {
                timer.await;
                let _ = target.update(cx, |picker, cx| {
                    if picker.search.read(cx).text() == query {
                        picker.show_catalog(cx);
                    }
                });
            }));
        }
        cx.notify();
    }

    /// Скрывает содержимое каталога после подтверждённой потери доступа.
    fn forget_catalog(&mut self, cx: &mut Context<Self>) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        self.items.clear();
        self.visible.clear();
        self.first = None;
        self.cursor = None;
        self.error = true;
        self.loading = false;
        self.loading_more = false;
        self.can_manage = false;
        if let Some(cache) = Cache::write(cx, &self.scope) {
            cache.clear();
        }
    }

    /// Готовит оригиналы видимых плиток. Готовому кадру не нужны новые запросы.
    fn load_previews(&mut self, cx: &mut Context<Self>) {
        self.preview_task.take();
        let cached = Cache::read(cx, &self.scope);
        let animated = self.animated;
        let requests: Vec<_> = self
            .items
            .iter()
            .filter(|card| self.visible.contains(&card.id))
            .filter_map(|card| {
                let preview = cached.and_then(|cache| cache.preview(card.id));
                // При повторном включении движения старый кадр уже готов, анимируем только из локального оригинала.
                (!preview.is_some_and(|preview| !animated || preview.motion_decoded))
                    .then(|| (card.clone(), preview.is_some()))
            })
            .collect();
        if requests.is_empty() {
            return;
        }
        let revision = self.catalog_revision;
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        self.preview_task = Some(cx.spawn(async move |_, cx| {
            let mut batch = stream::iter(requests.into_iter().map(|(card, disk_only)| {
                let runtime = runtime.clone();
                let address = address.clone();
                async move {
                    (
                        card.id,
                        request_preview(runtime, address, card, disk_only, animated).await,
                    )
                }
            }))
            .buffer_unordered(PREVIEW_REQUESTS);
            while let Some((id, result)) = batch.next().await {
                let result = target.update(cx, |picker, cx| {
                    if picker.catalog_revision != revision
                        || Cache::is_revoked(cx, &picker.scope, id)
                    {
                        return true;
                    }
                    match result {
                        Ok(Ok(Some(preview))) => {
                            if let Some(cache) = Cache::write(cx, &picker.scope) {
                                cache.store_preview(id, preview);
                                cx.notify();
                            }
                        }
                        Ok(Err(StickerError::Unavailable)) => {
                            picker.remove_card(id, cx);
                            cx.emit(StickerPickerEvent::Unavailable(id));
                        }
                        other
                            if matches!(other, Err(RequestError::Stopped))
                                || matches!(other, Ok(Err(ref error)) if access_lost(error)) =>
                        {
                            picker.forget_catalog(cx);
                            cx.notify();
                            return false;
                        }
                        _ => {}
                    }
                    true
                });
                if !result.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Убирает подтверждённо недоступную карточку из открытого запроса и кэша представления.
    pub(in crate::gpui_client) fn remove_card(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.items.retain(|card| card.id != id);
        if let Some(first) = &mut self.first {
            first.items.retain(|card| card.id != id);
        }
        forget_sticker_preview(&self.runtime, &self.address, id, cx);
        cx.notify();
    }

    /// Проверяет право управления на сервере и скрывает действия при любой ошибке.
    fn check_permission(&mut self, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = current_sticker_session(&services, &address)?;
                    Some(
                        services
                            .messenger
                            .stickers(&services.sync)
                            .can_manage(&session)
                            .await,
                    )
                })
                .await;
            let _ = target.update(cx, |picker, cx| {
                if reply.address != picker.address {
                    return;
                }
                picker.permission_checked = true;
                let permission = reply.value.ok().flatten().and_then(Result::ok);
                picker.can_manage = permission.unwrap_or(false);
                if let Some(cache) = Cache::write(cx, &picker.scope) {
                    cache.can_manage = permission;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Переключает фильтр и загружает его первую страницу.
    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.pending || self.filter == filter {
            return;
        }
        self.debounce_task.take();
        self.filter = filter;
        self.show_catalog(cx);
    }

    /// Переключает отметку избранного и оставляет ошибку рядом с фильтром.
    fn toggle_favorite(&mut self, card: WorkspaceSticker, cx: &mut Context<Self>) {
        if self.pending || self.pending_favorites.contains(&card.id) {
            return;
        }
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let favorite = !card.is_favorite;
        let id = card.id;
        self.pending_favorites.insert(id);
        cx.notify();
        let target = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = current_sticker_session(&services, &address)?;
                    Some(
                        services
                            .messenger
                            .stickers(&services.sync)
                            .set_favorite(&session, id, favorite)
                            .await,
                    )
                })
                .await;
            let _ = target.update(cx, |picker, cx| {
                picker.pending_favorites.remove(&id);
                picker.favorite_error = reply
                    .value
                    .ok()
                    .flatten()
                    .is_none_or(|result| result.is_err());
                if reply.address == picker.address && !picker.favorite_error {
                    if let Some(item) = picker.items.iter_mut().find(|item| item.id == id) {
                        item.is_favorite = favorite;
                    }
                    if picker.filter == Filter::Favorites && !favorite {
                        picker.items.retain(|item| item.id != id);
                    }
                    if let Some(first) = &mut picker.first {
                        if picker.filter == Filter::Favorites && !favorite {
                            first.items.retain(|item| item.id != id);
                        } else if let Some(item) = first.items.iter_mut().find(|item| item.id == id)
                        {
                            item.is_favorite = favorite;
                        }
                    }
                    if let Some(cache) = Cache::write(cx, &picker.scope) {
                        cache.favorite(id, favorite);
                    }
                    if picker.loading {
                        picker.load_catalog(None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Открывает экран управления после подтверждённого ответа Core.
    fn open_manage(&mut self, cx: &mut Context<Self>) {
        if self.can_manage {
            self.managing = true;
            cx.notify();
        }
    }

    /// Открывает системный диалог, читает ZIP и передаёт архив серверу.
    fn import_zip(&mut self, cx: &mut Context<Self>) {
        if !self.can_manage || self.pending {
            return;
        }
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.language
                    .tr("desktop.messenger.stickers.chooseZip")
                    .into(),
            ),
        });
        self.pending = true;
        cx.notify();
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        let background = cx.background_executor().clone();
        cx.spawn(async move |_, cx| {
            let path = prompt
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|mut paths| paths.drain(..).next());
            let had_path = path.is_some();
            let result = if let Some(path) = path {
                let filename = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("stickers.zip")
                    .to_owned();
                let archive = background
                    .spawn(async move {
                        let mut file = std::fs::File::open(path).ok()?;
                        let mut bytes = Vec::new();
                        file.by_ref()
                            .take((40 * 1024 * 1024 + 1) as u64)
                            .read_to_end(&mut bytes)
                            .ok()?;
                        (bytes.len() <= 40 * 1024 * 1024).then_some(bytes)
                    })
                    .await;
                match archive {
                    Some(bytes) => runtime
                        .conversation(address.clone(), move |services, address| async move {
                            let session = current_sticker_session(&services, &address)?;
                            Some(
                                services
                                    .messenger
                                    .stickers(&services.sync)
                                    .import_archive(&session, &filename, bytes)
                                    .await,
                            )
                        })
                        .await
                        .value
                        .ok()
                        .flatten()
                        .is_some_and(|result| result.is_ok()),
                    _ => false,
                }
            } else {
                false
            };
            let _ = target.update(cx, |picker, cx| {
                picker.pending = false;
                if result {
                    picker.managing = false;
                    if let Some(cache) = Cache::write(cx, &picker.scope) {
                        cache.invalidate_queries();
                    }
                    picker.load_catalog(None, cx);
                } else if had_path {
                    picker.manage_error = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Подготавливает поля метаданных выбранной карточки.
    fn edit(&mut self, card: WorkspaceSticker, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.title
            .update(cx, |input, cx| input.set_text(&card.title, cx));
        self.alt_text
            .update(cx, |input, cx| input.set_text(&card.alt_text, cx));
        self.tags
            .update(cx, |input, cx| input.set_text(&card.tags.join(", "), cx));
        self.emoji
            .update(cx, |input, cx| input.set_text(&card.emoji.join(", "), cx));
        self.edit_category = card.category;
        self.selected_for_edit = Some(card);
        cx.notify();
    }

    /// Сохраняет только изменённые текстовые поля, затем обновляет карточку.
    fn save_edit(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(card) = self.selected_for_edit.clone() else {
            return;
        };
        let split = |value: &str| {
            value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let title = self.title.read(cx).text().to_owned();
        let alt_text = self.alt_text.read(cx).text().to_owned();
        let tags = split(self.tags.read(cx).text());
        let emoji = split(self.emoji.read(cx).text());
        let changed = title != card.title
            || alt_text != card.alt_text
            || tags != card.tags
            || emoji != card.emoji
            || self.edit_category != card.category;
        if !changed {
            self.selected_for_edit = None;
            cx.notify();
            return;
        }
        let body = StickerUpdateBody {
            title: (title != card.title).then_some(title),
            alt_text: (alt_text != card.alt_text).then_some(alt_text),
            tags: (tags != card.tags).then_some(tags),
            emoji: (emoji != card.emoji).then_some(emoji),
            category: (self.edit_category != card.category).then_some(self.edit_category),
        };
        self.pending = true;
        cx.notify();
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let id = card.id;
        let target = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = current_sticker_session(&services, &address)?;
                    Some(
                        services
                            .messenger
                            .stickers(&services.sync)
                            .update(&session, id, body)
                            .await,
                    )
                })
                .await;
            let _ = target.update(cx, |picker, cx| {
                picker.pending = false;
                if reply
                    .value
                    .ok()
                    .flatten()
                    .is_some_and(|result| result.is_ok())
                {
                    picker.selected_for_edit = None;
                    picker.manage_error = false;
                    if let Some(cache) = Cache::write(cx, &picker.scope) {
                        cache.invalidate_queries();
                    }
                    picker.load_catalog(None, cx);
                } else {
                    picker.manage_error = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Удаляет карточку только после отдельного явного подтверждения.
    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(id) = self.deleting.take() else {
            return;
        };
        self.pending = true;
        cx.notify();
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = current_sticker_session(&services, &address)?;
                    Some(
                        services
                            .messenger
                            .stickers(&services.sync)
                            .delete(&session, id)
                            .await,
                    )
                })
                .await;
            let deleted = reply
                .value
                .ok()
                .flatten()
                .is_some_and(|result| result.is_ok());
            if deleted {
                // Запрос удаления переживает закрытие панели. Отзыв нужен и следующему разговору.
                let _ = cx.update(|app| forget_sticker_preview(&runtime, &reply.address, id, app));
            }
            let _ = target.update(cx, |picker, cx| {
                picker.pending = false;
                if deleted {
                    picker.remove_card(id, cx);
                    cx.emit(StickerPickerEvent::Unavailable(id));
                    picker.selected_for_edit = None;
                    picker.deleting = None;
                    picker.manage_error = false;
                    picker.load_catalog(None, cx);
                } else {
                    picker.manage_error = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Рисует кнопки или карточки выбранного режима управления.
    fn render_manage(&self, palette: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut body = div()
            .id("sticker-manage-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .size_full()
            .min_h_0()
            .overflow_y_scroll();
        if let Some(card) = &self.selected_for_edit {
            body = body.child(label(
                palette,
                TextRole::Label,
                self.language.tr("desktop.messenger.stickers.edit"),
            ));
            body = body
                .child(self.title.clone())
                .child(self.alt_text.clone())
                .child(self.tags.clone())
                .child(self.emoji.clone());
            let current = self.edit_category;
            body = body.child(
                div().flex().gap_1().children(
                    [StickerCategory::Sticker, StickerCategory::Gif]
                        .into_iter()
                        .map(|category| {
                            let selected = category == current;
                            let key = if category == StickerCategory::Gif {
                                "desktop.messenger.stickers.gif"
                            } else {
                                "desktop.messenger.stickers.sticker"
                            };
                            let id = if category == StickerCategory::Gif {
                                "sticker-edit-category-gif"
                            } else {
                                "sticker-edit-category-sticker"
                            };
                            action_button(
                                id,
                                self.language.tr(key),
                                palette,
                                cx.listener(move |view, _, _, cx| {
                                    if !view.pending {
                                        view.edit_category = category;
                                        cx.notify();
                                    }
                                }),
                            )
                            .when(selected, |button| button.bg(palette.card))
                        }),
                ),
            );
            body = body.child(action_button(
                "sticker-save",
                self.language.tr("desktop.messenger.stickers.save"),
                palette,
                cx.listener(|view, _, _, cx| view.save_edit(cx)),
            ));
            if self.deleting == Some(card.id) {
                body = body.child(label(
                    palette,
                    TextRole::Body,
                    self.language.tr("desktop.messenger.stickers.confirmDelete"),
                ));
                body = body.child(action_button(
                    "sticker-confirm-delete",
                    self.language.tr("desktop.messenger.stickers.delete"),
                    palette,
                    cx.listener(|view, _, _, cx| view.confirm_delete(cx)),
                ));
            } else {
                let id = card.id;
                body = body.child(action_button(
                    format!("sticker-delete-{id}"),
                    self.language.tr("desktop.messenger.stickers.delete"),
                    palette,
                    cx.listener(move |view, _, _, cx| {
                        if !view.pending {
                            view.deleting = Some(id);
                            cx.notify();
                        }
                    }),
                ));
            }
            body = body.child(action_button(
                "sticker-edit-cancel",
                self.language.tr("desktop.messenger.stickers.cancelEdits"),
                palette,
                cx.listener(|view, _, _, cx| {
                    if !view.pending {
                        view.selected_for_edit = None;
                        view.deleting = None;
                        cx.notify();
                    }
                }),
            ));
        } else {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::Search.element(px(16.), palette.icon))
                    .child(self.search.clone()),
            );
            let filters = [
                (Filter::All, "all"),
                (Filter::Favorites, "favorites"),
                (Filter::Gif, "gif"),
                (Filter::Sticker, "sticker"),
            ];
            body = body.child(div().flex().gap_1().children(filters.into_iter().map(
                |(filter, name)| {
                    let selected = self.filter == filter;
                    action_button(
                        format!("sticker-manage-filter-{name}"),
                        self.language.tr(match filter {
                            Filter::All => "desktop.messenger.stickers.all",
                            Filter::Favorites => "desktop.messenger.stickers.favorites",
                            Filter::Gif => "desktop.messenger.stickers.gif",
                            Filter::Sticker => "desktop.messenger.stickers.sticker",
                        }),
                        palette,
                        cx.listener(move |view, _, _, cx| view.set_filter(filter, cx)),
                    )
                    .when(selected, |button| button.bg(palette.card))
                },
            )));
            body = body.child(action_button(
                "sticker-import",
                self.language.tr("desktop.messenger.stickers.import"),
                palette,
                cx.listener(|view, _, _, cx| view.import_zip(cx)),
            ));
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.items.iter().map(|card| {
                        let id = card.id;
                        action_button(
                            format!("sticker-admin-{}", id),
                            card.title.clone(),
                            palette,
                            cx.listener(move |view, _, window, cx| {
                                if let Some(card) =
                                    view.items.iter().find(|card| card.id == id).cloned()
                                {
                                    view.edit(card, cx);
                                    view.focus_entry(window, cx);
                                }
                            }),
                        )
                    })),
            );
            if self.cursor.is_some() {
                body = body.child(action_button(
                    "sticker-manage-load-more",
                    self.language.tr("desktop.messenger.stickers.loadMore"),
                    palette,
                    cx.listener(|view, _, _, cx| {
                        let marker = view.cursor.clone();
                        view.load_catalog(marker, cx);
                    }),
                ));
            }
            body = body.child(action_button(
                "sticker-manage-close",
                self.language.tr("desktop.messenger.stickers.cancel"),
                palette,
                cx.listener(|view, _, _, cx| {
                    if !view.pending {
                        view.managing = false;
                        cx.notify();
                    }
                }),
            ));
        }
        if self.pending {
            body = body.child(label(
                palette,
                TextRole::Caption,
                self.language
                    .tr("desktop.messenger.stickers.catalogLoading"),
            ));
        }
        if self.manage_error {
            body = body.child(label(
                palette,
                TextRole::Caption,
                self.language.tr("desktop.messenger.stickers.manageError"),
            ));
        }
        body
    }
}

impl EventEmitter<StickerPickerEvent> for StickerPicker {}

impl Render for StickerPicker {
    /// Рисует поиск, категории, страницы каталога и разрешённые действия управления.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        if self.managing && self.can_manage {
            return self.render_manage(palette, cx).into_any_element();
        }
        let search = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(Icon::Search.element(px(16.), palette.icon))
            .child(self.search.clone());
        let filter_buttons = [
            (Filter::All, "desktop.messenger.stickers.all"),
            (Filter::Favorites, "desktop.messenger.stickers.favorites"),
            (Filter::Gif, "desktop.messenger.stickers.gif"),
            (Filter::Sticker, "desktop.messenger.stickers.sticker"),
        ];
        let mut filters = div().flex().flex_wrap().gap_1().px_2().py_1();
        for (filter, key) in filter_buttons {
            let selected = self.filter == filter;
            let title = self.language.tr(key);
            filters = filters.child(
                action_button(
                    format!("sticker-filter-{filter:?}"),
                    title,
                    palette,
                    cx.listener(move |view, _, _, cx| view.set_filter(filter, cx)),
                )
                .when(selected, |button| button.bg(palette.card_selected)),
            );
        }
        let (columns, side) = grid_dimensions(window);
        let tile_ids: Vec<_> = self.items.iter().map(|card| card.id).collect();
        let old_visibility = self.visible.clone();
        let target = cx.weak_entity();
        let revision = self.catalog_revision;
        let mut grid = div()
            .grid()
            .grid_cols(columns)
            .gap(px(6.))
            .p_2()
            .on_children_prepainted(move |children, window, app| {
                let viewport = window.content_mask().bounds;
                let visible: HashSet<_> = tile_ids
                    .iter()
                    .copied()
                    .zip(children)
                    .filter(|(_, bounds)| bounds.intersects(&viewport))
                    .map(|(id, _)| id)
                    .collect();
                if visible != old_visibility {
                    let target = target.clone();
                    window.defer(app, move |_, app| {
                        let _ = target.update(app, |picker, cx| {
                            if picker.catalog_revision == revision
                                && picker.visible != visible
                                && !picker.managing
                            {
                                picker.visible = visible;
                                picker.load_previews(cx);
                                cx.notify();
                            }
                        });
                    });
                }
            })
            .debug_selector(|| "sticker-catalog-grid".into());
        for card in self.items.iter().cloned() {
            let id = card.id;
            let image = Cache::read(cx, &self.scope)
                .and_then(|cache| cache.preview(id))
                .map(|preview| preview.image.clone());
            let card_for_fav = card.clone();
            let mut tile = div()
                .id(gpui::SharedString::from(format!("sticker-card-{id}")))
                .tab_index(0)
                .relative()
                .min_w_0()
                .w_full()
                .h(side)
                .p_1()
                .rounded(px(8.))
                .overflow_hidden()
                .hover(|style| style.bg(palette.card_hover))
                .focus(|style| style.border_1().border_color(palette.focus))
                .flex()
                .items_center()
                .justify_center();
            tile = tile.child(if let Some(image) = image {
                sticker_image(
                    image,
                    "sticker-preview-image",
                    self.animated && self.visible.contains(&id),
                )
                .size_full()
                .debug_selector(move || format!("sticker-preview-{id}"))
                .into_any_element()
            } else {
                label(palette, TextRole::Caption, card.title.clone())
                    .min_w_0()
                    .w_full()
                    .truncate()
                    .text_center()
                    .text_color(palette.text_muted)
                    .into_any_element()
            });
            tile = tile
                .on_click(cx.listener(move |view, _, _, cx| {
                    if !Cache::is_revoked(cx, &view.scope, id) {
                        cx.emit(StickerPickerEvent::Selected(id));
                    }
                }))
                .debug_selector(move || format!("sticker-select-{id}"));
            let favorite_icon = if card.is_favorite { "★" } else { "☆" };
            let favorite_icon = if self.pending_favorites.contains(&id) {
                "…"
            } else {
                favorite_icon
            };
            let favorite = cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.toggle_favorite(card_for_fav.clone(), cx);
            });
            tile = tile.child(
                action_button(
                    format!("sticker-favorite-{id}"),
                    favorite_icon,
                    palette,
                    favorite,
                )
                .absolute()
                .bottom(px(2.))
                .right(px(2.))
                .min_w(px(22.))
                .h(px(22.)),
            );
            grid = grid.child(tile);
        }
        let mut content = div()
            .id("sticker-catalog-scroll")
            .flex()
            .flex_col()
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .child(grid);
        if self.loading && (self.first.is_none() || self.loading_more) {
            content = content.child(
                div()
                    .debug_selector(|| "sticker-catalog-loading".into())
                    .px_3()
                    .py_2()
                    .child(label(
                        palette,
                        TextRole::Caption,
                        self.language
                            .tr("desktop.messenger.stickers.catalogLoading"),
                    )),
            );
        }
        if self.error {
            content = content.child(
                label(
                    palette,
                    TextRole::Caption,
                    self.language.tr("desktop.messenger.stickers.loadError"),
                )
                .text_color(palette.danger)
                .px_3()
                .py_2(),
            );
        }
        if self.favorite_error {
            content = content.child(
                label(
                    palette,
                    TextRole::Caption,
                    self.language.tr("desktop.messenger.stickers.favoriteError"),
                )
                .text_color(palette.danger)
                .px_3()
                .py_2(),
            );
        }
        if self.search.read(cx).text().chars().count() > MAX_QUERY_CHARS {
            content = content.child(
                label(
                    palette,
                    TextRole::Caption,
                    self.language.tr("desktop.messenger.stickers.tooMany"),
                )
                .px_3()
                .py_2(),
            );
        }
        if self.query.is_some() && self.first.is_some() && !self.error && self.items.is_empty() {
            content = content.child(
                label(
                    palette,
                    TextRole::Caption,
                    self.language.tr("desktop.messenger.stickers.empty"),
                )
                .px_3()
                .py_2(),
            );
        }
        if self.cursor.is_some() && !self.loading_more {
            content = content.child(
                action_button(
                    "sticker-load-more",
                    self.language.tr("desktop.messenger.stickers.loadMore"),
                    palette,
                    cx.listener(|view, _, _, cx| {
                        let marker = view.cursor.clone();
                        view.load_catalog(marker, cx);
                    }),
                )
                .mx_2()
                .mb_2(),
            );
        }
        let mut footer = div()
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(palette.border)
            .px_2()
            .py_1();
        if self.permission_checked && self.can_manage {
            footer = footer.child(action_button(
                "sticker-manage",
                self.language.tr("desktop.messenger.stickers.manage"),
                palette,
                cx.listener(|view, _, _, cx| view.open_manage(cx)),
            ));
        }
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().px_2().py_2().child(search))
            .child(filters)
            .child(content)
            .when(self.permission_checked && self.can_manage, |body| {
                body.child(footer)
            })
            .into_any_element()
    }
}

/// Выбирает кэш, соответствующий приложению, владельцу и номеру действующего входа.
fn cache_scope(runtime: &RuntimeClient, address: &ConversationAddress) -> Scope {
    Scope {
        runtime: runtime.avatar_runtime_id(),
        session: AccountSession {
            owner: address.route.owner.clone(),
            generation: address.generation,
        },
    }
}

/// Выбирает кэш для уже открытой поверхности и её рабочего входа.
pub(in crate::gpui_client) fn select_sticker_preview_scope(
    runtime: &RuntimeClient,
    address: &ConversationAddress,
    app: &mut App,
) {
    Cache::select(app, &cache_scope(runtime, address));
}

/// Отдаёт общий кадр для того же рабочего входа, чтобы история не ждала чтения файла.
pub(in crate::gpui_client) fn cached_sticker_preview(
    runtime: &RuntimeClient,
    address: &ConversationAddress,
    id: Uuid,
    app: &App,
) -> Option<Preview> {
    Cache::read(app, &cache_scope(runtime, address))?
        .preview(id)
        .cloned()
}

/// Запоминает кадр истории только в области, которую окно выбрало для нового показа.
pub(in crate::gpui_client) fn remember_sticker_preview(
    runtime: &RuntimeClient,
    address: &ConversationAddress,
    id: Uuid,
    preview: Preview,
    app: &mut App,
) {
    if let Some(cache) = Cache::write(app, &cache_scope(runtime, address)) {
        cache.store_preview(id, preview);
    }
}

/// Убирает подтверждённо недоступный стикер, даже если его пикер уже закрыт.
pub(in crate::gpui_client) fn forget_sticker_preview(
    runtime: &RuntimeClient,
    address: &ConversationAddress,
    id: Uuid,
    app: &mut App,
) {
    let scope = cache_scope(runtime, address);
    if Cache::revoke(app, &scope, id) {
        app.refresh_windows();
    }
}

/// Не пропускает в историю уже отозванный кадр текущего профиля и поколения.
pub(in crate::gpui_client) fn sticker_preview_revoked(
    runtime: &RuntimeClient,
    address: &ConversationAddress,
    id: Uuid,
    app: &App,
) -> bool {
    Cache::is_revoked(app, &cache_scope(runtime, address), id)
}

/// Подбирает число квадратных плиток под фактическую ширину общей панели.
fn grid_dimensions(window: &Window) -> (u16, Pixels) {
    let panel_width = EmojiPicker::WIDTH.min(window.viewport_size().width - px(8.));
    let available = (panel_width - px(18.)).max(px(1.));
    let gap = px(6.);
    let columns = ((available + gap) / (px(62.) + gap)).floor().max(1.) as u16;
    let side = (available - gap * f32::from(columns - 1)) / f32::from(columns);
    (columns, side)
}

/// Различает временный сбой входа и потерю адресованного поколения сессии.
fn catalog_session(
    services: &WorkerServices,
    address: &ConversationAddress,
) -> Result<SessionSnapshot, StickerError> {
    let session = services.auth.snapshot().into_iter().find(|session| {
        session.context == address.route.owner && session.generation == address.generation
    });
    match session {
        Some(session) if session.status == SessionStatus::Active => Ok(session),
        Some(session)
            if matches!(
                session.status,
                SessionStatus::Restoring | SessionStatus::TemporarilyUnavailable
            ) =>
        {
            Err(SourceError::Temporary.into())
        }
        _ => Err(AuthError::SessionUnavailable.into()),
    }
}

/// Определяет ошибки, после которых нельзя сохранять снимок каталога на экране.
fn access_lost(error: &StickerError) -> bool {
    matches!(
        error,
        StickerError::Auth(
            AuthError::SessionUnavailable
                | AuthError::ReauthenticationRequired
                | AuthError::LogoutPending
        ) | StickerError::Source(SourceError::Unauthorized | SourceError::Forbidden)
    )
}

/// Открывает кэш без сети, а при промахе запрашивает исходный файл у Core.
async fn request_preview(
    runtime: RuntimeClient,
    address: ConversationAddress,
    card: WorkspaceSticker,
    disk_only: bool,
    animated: bool,
) -> Result<Result<Option<Preview>, StickerError>, RequestError> {
    runtime
        .conversation(address, move |services, address| async move {
            let session = catalog_session(&services, &address)?;
            let stickers = services.messenger.stickers(&services.sync);
            let cached = stickers
                .open_cached(&session, card.id)
                .await?
                .filter(|media| media.format == card.media.format);
            let media = match cached {
                Some(media) => match decode_on_worker(media, animated).await {
                    Some(Ok(preview)) => return Ok(Some(preview)),
                    Some(Err(digest)) if !disk_only => {
                        stickers.recover_cached(&session, &card, digest).await?
                    }
                    _ => return Ok(None),
                },
                None if disk_only => return Ok(None),
                None => stickers.download(&session, &card).await?,
            };
            // Сетевой ответ не повторяем при ошибке декодирования этого тела.
            Ok(decode_on_worker(media, animated).await.and_then(Result::ok))
        })
        .await
        .value
}

/// Декодирует и проверяет вес кадра вне рабочего потока и GPUI.
async fn decode_on_worker(
    media: StickerMediaBytes,
    animated: bool,
) -> Option<Result<Preview, [u8; 32]>> {
    tokio::task::spawn_blocking(move || decode_attempt(media, animated))
        .await
        .ok()
}

/// Получает сессию только если её поколение совпадает с адресом popup.
fn current_sticker_session(
    services: &WorkerServices,
    address: &ConversationAddress,
) -> Option<SessionSnapshot> {
    services.auth.snapshot().into_iter().find(|session| {
        session.context == address.route.owner
            && session.generation == address.generation
            && session.status == workspace_core::auth::SessionStatus::Active
    })
}

/// Создаёт компактную кнопку каталога с общими цветами интерфейса.
fn action_button(
    id: impl Into<gpui::SharedString>,
    title: impl Into<gpui::SharedString>,
    palette: Palette,
    action: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .tab_index(0)
        .px_2()
        .py_1()
        .rounded(px(6.))
        .text_color(palette.text)
        .hover(|style| style.bg(palette.card))
        .focus(|style| style.bg(palette.card_hover))
        .on_click(action)
        .child(label(palette, TextRole::Caption, title))
}
