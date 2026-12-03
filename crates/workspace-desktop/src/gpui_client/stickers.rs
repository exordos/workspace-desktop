//! Показывает каталог стикеров и ограниченные по правам действия управления.
//! Сначала описаны события и состояние, затем запросы, фильтры и отрисовка карточек.

use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    sync::Arc,
};

use futures::{StreamExt, stream::FuturesUnordered};

use gpui::{
    App, Context, Div, Entity, EventEmitter, ImageSource, Render, RenderImage, Stateful, Task,
    Window, div, img, prelude::*, px,
};
use image::{Frame, ImageFormat, ImageReader, Limits};
use uuid::Uuid;
use workspace_core::{
    auth::SessionSnapshot,
    messenger::stickers::{
        StickerCategory, StickerListQuery, StickerMediaFormat, StickerUpdateBody, WorkspaceSticker,
    },
};

use super::{
    contracts::ConversationAddress,
    preferences::Language,
    runtime::{RuntimeClient, WorkerServices},
    ui::{Icon, Palette, TextInput, TextRole, label},
};

const PAGE_SIZE: u8 = 24;
const MAX_QUERY_CHARS: usize = 200;
const MAX_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
const MAX_PREVIEW_SIDE: u32 = 4096;
const MAX_PREVIEW_ALLOC: u64 = 64 * 1024 * 1024;

/// Возвращает выбранный UUID родителю, который отправляет отдельное сообщение.
#[derive(Clone, Debug)]
pub(in crate::gpui_client) enum StickerPickerEvent {
    Selected(Uuid), // UUID каталога для ссылки urn:sticker.
    Deleted(Uuid),  // История очищает превью удалённого стикера.
}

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
    language: Language,           // Язык аккаунта для всех подписей этого экрана.
    search: Entity<TextInput>,    // Поле поиска с системным вводом и выделением.
    _search_updates: gpui::Subscription, // Перечитывает каталог после изменения запроса.
    items: Vec<WorkspaceSticker>, // Текущая серверная страница каталога.
    previews: HashMap<Uuid, Arc<RenderImage>>, // Успешно загруженные превью текущего показа.
    cursor: Option<String>,       // Непрозрачный указатель следующей страницы.
    filter: Filter,               // Текущий фильтр каталога.
    loading: bool,                // Идёт запрос страницы или следующего фрагмента.
    error: bool,                  // Последний запрос каталога завершился ошибкой.
    favorite_error: bool,         // Последняя операция избранного завершилась ошибкой.
    pending_favorites: HashSet<Uuid>, // Избранное меняется для этих карточек.
    manage_error: bool,           // Последняя команда управления завершилась ошибкой.
    permission_checked: bool,     // Проверка доступа к управлению завершена.
    can_manage: bool,             // Core подтвердил право управления каталогом.
    managing: bool,               // Показан экран загрузки и управления карточками.
    pending: bool,                // Идёт изменение каталога; закрытие временно запрещено.
    deleting: Option<Uuid>,       // Требуется подтверждение удаления этой карточки.
    selected_for_edit: Option<WorkspaceSticker>, // Карточка, открытая в редакторе.
    edit_category: StickerCategory, // Категория, выбранная в форме метаданных.
    title: Entity<TextInput>,     // Черновик названия карточки.
    alt_text: Entity<TextInput>,  // Черновик описания для доступности.
    tags: Entity<TextInput>,      // Черновик меток, разделённых запятыми.
    emoji: Entity<TextInput>,     // Черновик эмодзи, разделённых запятыми.
    load_task: Option<Task<()>>,  // Последняя загрузка, отменяемая новым запросом.
    preview_task: Option<Task<()>>, // Загрузка превью отменяется при смене страницы.
    debounce_task: Option<Task<()>>, // Задержка поиска, заменяемая новым вводом.
    catalog_revision: u64,        // Отсекает ответы от старого поиска или фильтра.
}

impl StickerPicker {
    /// Создаёт каталог для текущей беседы и сразу начинает загрузку первой страницы.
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
        let mut picker = Self {
            runtime,
            address,
            language,
            search,
            _search_updates: search_updates,
            items: Vec::new(),
            previews: HashMap::new(),
            cursor: None,
            filter: Filter::All,
            loading: false,
            error: false,
            favorite_error: false,
            pending_favorites: HashSet::new(),
            manage_error: false,
            permission_checked: false,
            can_manage: false,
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
        picker.load_catalog(None, cx);
        picker.check_permission(cx);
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

    /// Убирает старую страницу и загружает результат нового поиска или фильтра.
    fn load_catalog(&mut self, marker: Option<String>, cx: &mut Context<Self>) {
        if self.search.read(cx).text().chars().count() > MAX_QUERY_CHARS {
            self.items.clear();
            self.cursor = None;
            self.error = false;
            self.loading = false;
            cx.notify();
            return;
        }
        let query = self.search.read(cx).text().trim().to_owned();
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let revision = self.catalog_revision;
        let filter = self.filter;
        let mut request = StickerListQuery {
            q: (!query.is_empty()).then_some(query),
            page_limit: Some(PAGE_SIZE),
            page_marker: marker.clone(),
            ..Default::default()
        };
        match filter {
            Filter::All => {}
            Filter::Favorites => request.favorite = Some(true),
            Filter::Gif => request.category = Some(StickerCategory::Gif),
            Filter::Sticker => request.category = Some(StickerCategory::Sticker),
        }
        if marker.is_none() {
            self.items.clear();
            self.previews.clear();
            self.preview_task.take();
        }
        self.loading = true;
        self.error = false;
        self.load_task.take();
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        self.load_task = Some(cx.spawn(async move |_, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    let session = current_sticker_session(&services, &address)?;
                    Some(
                        services
                            .messenger
                            .stickers(&services.sync)
                            .list(&session, request)
                            .await,
                    )
                })
                .await;
            let page = reply.value.ok().flatten().and_then(Result::ok);
            let _ = target.update(cx, |picker, cx| {
                if reply.address != picker.address || picker.catalog_revision != revision {
                    return;
                }
                picker.loading = false;
                picker.error = page.is_none();
                if let Some(page) = page {
                    if marker.is_none() {
                        picker.items = page.items;
                    } else {
                        picker.items.extend(page.items);
                    }
                    picker.cursor = page.next_page_marker;
                    picker.load_previews(revision, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Перечитывает страницу после изменения поисковой строки.
    fn search_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.debounce_task.take();
        self.load_task.take();
        self.preview_task.take();
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        if query.chars().count() <= MAX_QUERY_CHARS {
            let target = cx.weak_entity();
            let timer = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(250));
            self.debounce_task = Some(cx.spawn(async move |_, cx| {
                timer.await;
                let _ = target.update(cx, |picker, cx| {
                    if picker.search.read(cx).text() == query {
                        picker.load_catalog(None, cx);
                    }
                });
            }));
        } else {
            self.items.clear();
            self.previews.clear();
            self.load_task.take();
            self.preview_task.take();
            self.cursor = None;
            self.error = false;
            self.loading = false;
        }
        cx.notify();
    }

    /// Загружает и декодирует превью карточек через авторизованный транспорт.
    fn load_previews(&mut self, revision: u64, cx: &mut Context<Self>) {
        let cards: Vec<_> = self
            .items
            .iter()
            .filter(|card| !self.previews.contains_key(&card.id))
            .cloned()
            .collect();
        if cards.is_empty() {
            return;
        }
        let runtime = self.runtime.clone();
        let address = self.address.clone();
        let target = cx.weak_entity();
        let background = cx.background_executor().clone();
        self.preview_task = Some(cx.spawn(async move |_, cx| {
            let mut cards = cards.into_iter();
            loop {
                let mut batch = FuturesUnordered::new();
                for card in cards.by_ref().take(4) {
                    let runtime = runtime.clone();
                    let address = address.clone();
                    let background = background.clone();
                    batch.push(async move {
                        let id = card.id;
                        let reply = runtime
                            .conversation(address, move |services, address| async move {
                                let session = current_sticker_session(&services, &address)?;
                                Some(
                                    services
                                        .messenger
                                        .stickers(&services.sync)
                                        .download(&session, &card)
                                        .await,
                                )
                            })
                            .await;
                        let media = reply.value.ok().flatten().and_then(Result::ok)?;
                        let image = background
                            .spawn(async move { decode_preview(media.bytes, media.format) })
                            .await?;
                        Some((reply.address, id, image))
                    });
                }
                if batch.is_empty() {
                    break;
                }
                while let Some(result) = batch.next().await {
                    let Some((reply_address, id, image)) = result else {
                        continue;
                    };
                    let _ = target.update(cx, |picker, cx| {
                        if picker.address == reply_address && picker.catalog_revision == revision {
                            if picker.previews.len() >= 64
                                && let Some(candidate) = picker.previews.keys().next().copied()
                            {
                                picker.previews.remove(&candidate);
                            }
                            picker.previews.insert(id, image);
                            cx.notify();
                        }
                    });
                }
            }
        }));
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
                picker.can_manage = reply
                    .value
                    .ok()
                    .flatten()
                    .and_then(Result::ok)
                    .unwrap_or(false);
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
        self.filter = filter;
        self.load_catalog(None, cx);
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
            let _ = target.update(cx, |picker, cx| {
                picker.pending = false;
                if reply
                    .value
                    .ok()
                    .flatten()
                    .is_some_and(|result| result.is_ok())
                {
                    cx.emit(StickerPickerEvent::Deleted(id));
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
        let mut filters = div().flex().gap_1().px_2().py_1();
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
                .when(selected, |button| button.bg(palette.card)),
            );
        }
        let mut grid = div().flex().flex_wrap().gap_1().p_2();
        for card in self.items.iter().cloned() {
            let id = card.id;
            let image = self.previews.get(&id).cloned();
            let card_for_fav = card.clone();
            let mut tile = div()
                .id(gpui::SharedString::from(format!("sticker-card-{id}")))
                .tab_index(0)
                .relative()
                .size(px(72.))
                .rounded(px(8.))
                .bg(palette.card)
                .flex()
                .items_center()
                .justify_center();
            tile = tile.child(if let Some(image) = image {
                img(ImageSource::Render(image))
                    .size(px(64.))
                    .object_fit(gpui::ObjectFit::Contain)
                    .debug_selector(move || format!("sticker-preview-{id}"))
                    .into_any_element()
            } else {
                label(palette, TextRole::Caption, card.title.clone()).into_any_element()
            });
            tile = tile
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.emit(StickerPickerEvent::Selected(id));
                    let _ = view;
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
                .bottom(px(0.))
                .right(px(0.))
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
        if self.loading {
            content = content.child(
                label(
                    palette,
                    TextRole::Caption,
                    self.language
                        .tr("desktop.messenger.stickers.catalogLoading"),
                )
                .px_3()
                .py_2(),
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
        if !self.loading && !self.error && self.items.is_empty() {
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
        if self.cursor.is_some() {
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
        } else {
            footer = footer.child(div());
        }
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().px_2().py_2().child(search))
            .child(filters)
            .child(content)
            .child(footer)
            .into_any_element()
    }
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

/// Декодирует PNG, WebP или GIF в кадр, который GPUI может показать в карточке.
fn decode_preview(bytes: Vec<u8>, format: StickerMediaFormat) -> Option<Arc<RenderImage>> {
    if bytes.len() > MAX_PREVIEW_BYTES {
        return None;
    }
    let format = match format {
        StickerMediaFormat::Gif => ImageFormat::Gif,
        StickerMediaFormat::Webp => ImageFormat::WebP,
        StickerMediaFormat::Png => ImageFormat::Png,
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PREVIEW_SIDE);
    limits.max_image_height = Some(MAX_PREVIEW_SIDE);
    limits.max_alloc = Some(MAX_PREVIEW_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut image = reader.decode().ok()?.thumbnail(160, 160).to_rgba8();
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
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
