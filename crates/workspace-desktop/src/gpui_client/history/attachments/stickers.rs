//! Загружает авторизованные превью стикеров только для видимых строк истории.
//! Здесь хранятся ограниченные сущности кадров, состояния повтора и проверка входа.

use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, Pixels, Render, Stateful, Task, WeakEntity,
    Window, canvas, div, prelude::*, px,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, SessionSnapshot, SessionStatus},
    messenger::{encryption::ProtectedMessage, stickers::StickerError},
    runtime::SourceError,
};

use super::Conversation;
use crate::gpui_client::{
    contracts::{AccountSession, ConversationAddress},
    preferences::{Language, Preferences},
    runtime::{RuntimeClient, WorkerServices},
    stickers::{
        cached_sticker_preview,
        media::{FRAME_SIDE, Preview, decode_media, sticker_image},
        remember_sticker_preview, select_sticker_preview_scope, sticker_preview_revoked,
    },
    ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label},
};

const MAX_STICKERS: usize = 8;
/// Сторона области стикера в истории в логических пикселях.
pub(super) const DISPLAY_SIDE: Pixels = px(FRAME_SIDE as f32);

/// Адрес запроса истории стикера в одном разговоре.
#[derive(Clone)]
pub(super) struct Load {
    pub(super) runtime: RuntimeClient, // Авторизованный рабочий поток.
    pub(super) address: ConversationAddress, // Вход и поколение истории, запустившей запрос.
    pub(super) target: WeakEntity<Conversation>, // Экран, которому разрешён показ файла.
}

/// Различает обычный кадр и кадр, привязанный к отзываемому сообщению.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    id: Uuid,                // UUID карточки каталога.
    row: Option<Uuid>,       // UUID защищённой строки; обычные сообщения используют None.
    session: AccountSession, // Превью нельзя переносить между аккаунтами или входами.
}

/// Состояние одного превью и данные, нужные для безопасного повтора.
struct Thumbnail {
    key: Key,                             // Запрошенная карточка и место защищённого показа.
    alt: String, // Описание из проверенной карточки или локальная заглушка.
    load: Load,  // Вход, от имени которого разрешена загрузка.
    guard: Option<Arc<ProtectedMessage>>, // Кадр защищённой строки виден только при активном ключе.
    language: Language, // Локаль аккаунта для статуса и действия повтора.
    animated: bool, // Отключает движение по настройке профиля.
    image: Option<Preview>, // Готовый кадр из общего кэша или рабочей загрузки.
    status: Status, // Показывает загрузку только после промаха дискового кэша.
    task: Option<Task<()>>, // Отмена ожидания при удалении карточки.
}

/// Различает быстрый поиск на диске, сетевую загрузку и исход попытки.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    CheckingCache, // Область уже отведена, короткая проверка локальной копии ещё идёт.
    Loading,       // Копии нет, ждём запрос к каталогу.
    Ready,         // Готовое изображение можно показать сразу.
    Unavailable,   // Сервер подтвердил удаление или потерю доступа.
    Retry,         // Временный сбой, после которого можно запросить кадр ещё раз.
}

/// Различает готовый локальный кадр, промах и повреждённую копию.
enum LocalPreview {
    Ready(Preview),    // Подходит для показа без сетевой загрузки.
    Missing,           // Дисковой копии нет.
    Corrupt([u8; 32]), // Отпечаток битой копии позволяет безопасно восстановить её один раз.
}

/// Передаёт готовый сетевой кадр и описание каталога в текущую строку.
struct Loaded {
    alt: String,      // Описание из карточки каталога.
    preview: Preview, // Декодированный кадр загруженного оригинала.
}

/// Определяет, можно ли оставить прежний кадр после неудачной проверки.
enum CheckFailure {
    Revoked,     // Каталог подтвердил отказ, надо удалить кадр из истории и пикера.
    Unavailable, // Сессия больше не даёт показывать кадр из этого разговора.
    Retry,       // Временная или техническая ошибка оставляет ранее показанный кадр.
}

impl Render for Thumbnail {
    /// Показывает стикер или локализованный статус в области постоянной высоты.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.with_current(|| ()).is_none())
        {
            self.retire(cx);
            self.status = Status::CheckingCache;
        }
        let palette = Palette::for_window(window, cx);
        if let Some(preview) = &self.image {
            return preview_content(
                self.key.id,
                preview,
                self.animated,
                self.alt.clone(),
                self.language,
                palette,
            );
        }
        let element_id = gpui::ElementId::Uuid(self.key.id);
        let debug_id = self.key.id;
        let status = self.status;
        let mut content = sticker_space()
            .id(element_id)
            .debug_selector(move || match status {
                Status::Unavailable | Status::Retry => {
                    format!("history-sticker-unavailable-{debug_id}")
                }
                Status::Loading => format!("history-sticker-loading-{debug_id}"),
                _ => format!("history-sticker-{debug_id}"),
            });
        if status == Status::CheckingCache {
            content = content.child(Icon::Image.element(px(28.), palette.text_secondary));
        } else {
            content = content.child(placeholder_status(
                self.language,
                palette,
                status != Status::Loading,
            ));
            if status == Status::Retry {
                let mut retry = Button::new(
                    gpui::ElementId::NamedInteger(
                        "history-sticker-retry".into(),
                        self.key.id.as_u128() as u64,
                    ),
                    self.language.tr("desktop.messenger.stickers.retry"),
                );
                retry.appearance = ButtonAppearance::Ghost;
                let entry = cx.entity().downgrade();
                content = content.child(retry.render(palette, None, move |_, app| {
                    let _ = entry.update(app, |thumbnail, cx| thumbnail.retry(cx));
                }));
            }
        }
        content
    }
}

/// Очередь от давно показанных карточек к недавно показанным.
type Entries = VecDeque<(Key, Entity<Thumbnail>)>;

/// Хранит готовые кадры одного разговора и не загружает весь виртуальный список.
#[derive(Clone, Default)]
pub(super) struct Thumbnails {
    entries: Rc<RefCell<Entries>>, // Одни и те же сущности между отрисовками истории.
}

#[cfg(all(test, feature = "gpui-test"))]
impl Conversation {
    /// Проверяет, сколько строк с заданным UUID собрано для показа.
    pub(in crate::gpui_client) fn tested_sticker_row_count(&self, id: Uuid) -> usize {
        self.viewport.tested_count_rows(id)
    }

    /// Возвращает исходящие строки стикера по публичному UUID и фактическому статусу очереди.
    pub(in crate::gpui_client) fn tested_sticker_outbox(
        &self,
        id: Uuid,
    ) -> Vec<(Uuid, workspace_core::storage::DeliveryStatus)> {
        self.outbox
            .iter()
            .filter_map(|entry| {
                let markdown = entry.snapshot.body.markdown()?;
                (workspace_core::messenger::sticker_reference::standalone_sticker_id(markdown)
                    == Some(id))
                .then_some((entry.snapshot.public_id, entry.status))
            })
            .collect()
    }
}

impl Thumbnails {
    /// Останавливает кадры старого открытия, даже если следующий показ использует тот же адрес.
    pub(super) fn clear(&self, cx: &mut Context<Conversation>) {
        let entries = std::mem::take(&mut *self.entries.borrow_mut());
        for (_, entry) in entries {
            entry.update(cx, Thumbnail::retire);
        }
    }

    /// Отзывает готовые кадры и прерывает запросы удалённого стикера.
    pub(super) fn invalidate(&self, id: Uuid, cx: &mut Context<Conversation>) {
        for (key, entry) in self.entries.borrow().iter() {
            if key.id == id {
                entry.update(cx, |thumbnail, cx| {
                    thumbnail.retire(cx);
                    thumbnail.status = Status::Unavailable;
                    cx.notify();
                });
            }
        }
        cx.notify();
    }

    /// Возвращает готовую сущность или ставит заглушку, которая начнёт запрос при показе.
    pub(super) fn render(
        &self,
        id: Uuid,
        protected: Option<(Uuid, Arc<ProtectedMessage>)>,
        language: Language,
        load: Load,
        palette: Palette,
        app: &mut App,
    ) -> AnyElement {
        if sticker_preview_revoked(&load.runtime, &load.address, id, app) {
            self.entries.borrow_mut().retain(|(key, entry)| {
                if key.id != id {
                    return true;
                }
                entry.update(app, Thumbnail::retire);
                false
            });
            return unavailable(id, language, palette);
        }
        let key = Key {
            id,
            row: protected.as_ref().map(|(row, _)| *row),
            session: AccountSession {
                owner: load.address.route.owner.clone(),
                generation: load.address.generation,
            },
        };
        let protected = protected.map(|(_, access)| access);
        let animated = Preferences::animations_enabled(app);
        let mut entries = self.entries.borrow_mut();
        entries.retain(|(stored, entry)| {
            if stored.session == key.session {
                return true;
            }
            entry.update(app, Thumbnail::retire);
            false
        });
        if let Some(index) = entries.iter().position(|(stored, _)| stored == &key)
            && let Some((_, entry)) = entries.remove(index)
        {
            let matching_guard = match (entry.read(app).guard.as_ref(), protected.as_ref()) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            };
            if matching_guard && entry.read(app).animated == animated {
                let thumbnail = entry.read(app);
                if thumbnail.image.is_none()
                    && thumbnail.status != Status::Unavailable
                    && let Some(preview) = self.cached_preview(&load, id, protected.as_deref(), app)
                {
                    entry.update(app, |thumbnail, cx| {
                        thumbnail.task.take();
                        thumbnail.image = Some(preview);
                        thumbnail.start(cx);
                        cx.notify();
                    });
                }
                entries.push_back((key, entry.clone()));
                return entry.into_any_element();
            }
            entry.update(app, Thumbnail::retire);
        }
        // Первая отрисовка сразу показывает готовый кадр текущего профиля, даже до создания Thumbnail.
        let cached = self.cached_preview(&load, id, protected.as_deref(), app);
        if let Some(preview) = &cached
            && (!animated || preview.motion_decoded)
        {
            return preview_content(id, preview, animated, String::new(), language, palette)
                .into_any_element();
        }
        let frame = match cached {
            Some(preview) => {
                preview_content(id, &preview, animated, String::new(), language, palette)
            }
            None => sticker_space()
                .id(gpui::ElementId::Uuid(id))
                .child(Icon::Image.element(px(28.), palette.text_secondary)),
        };
        frame
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, app| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        let address_load = load.clone();
                        let address_target = load.target.clone();
                        let access_guard = protected.clone();
                        app.defer(move |app| {
                            let _ = address_target.update(app, |view, cx| {
                                if view.has_access()
                                    && view.address == address_load.address
                                    && access_guard
                                        .as_ref()
                                        .is_none_or(|guard| guard.with_current(|| ()).is_some())
                                {
                                    view.attachments.sticker_thumbs.start(
                                        key,
                                        address_load,
                                        access_guard,
                                        language,
                                        animated,
                                        cx,
                                    );
                                }
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// Запускает одну попытку только после проверки текущего адреса и защищённого ключа.
    fn start(
        &self,
        key: Key,
        load: Load,
        guard: Option<Arc<ProtectedMessage>>,
        language: Language,
        animated: bool,
        cx: &mut Context<Conversation>,
    ) {
        if sticker_preview_revoked(&load.runtime, &load.address, key.id, cx) {
            return;
        }
        let oldest = {
            let mut entries = self.entries.borrow_mut();
            if entries.iter().any(|(stored, _)| stored == &key) {
                return;
            }
            if entries.len() < MAX_STICKERS {
                None
            } else if let Some(index) = entries
                .iter()
                .position(|(_, entry)| entry.read(cx).task.is_none())
            {
                entries.remove(index)
            } else {
                // Одновременно выполняется ограниченное число запросов. Завершение кадра обновит список.
                return;
            }
        };
        if let Some((_, oldest)) = oldest {
            oldest.update(cx, Thumbnail::retire);
        }
        select_sticker_preview_scope(&load.runtime, &load.address, cx);
        let image = self.cached_preview(&load, key.id, guard.as_deref(), cx);
        let cache_key = key.clone();
        let entry = cx.new(|cx: &mut Context<Thumbnail>| {
            let mut thumbnail = Thumbnail {
                key,
                alt: String::new(),
                load,
                guard,
                language,
                animated,
                image,
                status: Status::CheckingCache,
                task: None,
            };
            thumbnail.start(cx);
            thumbnail
        });
        self.entries.borrow_mut().push_back((cache_key, entry));
        cx.notify();
    }

    /// Использует общий кадр только у владельца разговора и с действующим ключом защищённой строки.
    fn cached_preview(
        &self,
        load: &Load,
        id: Uuid,
        guard: Option<&ProtectedMessage>,
        app: &App,
    ) -> Option<Preview> {
        if guard.is_some_and(|guard| guard.with_current(|| ()).is_none()) {
            return None;
        }
        cached_sticker_preview(&load.runtime, &load.address, id, app)
    }
}

impl Thumbnail {
    /// Показывает готовый кадр памяти или диска и обращается к серверу только на промахе.
    fn start(&mut self, cx: &mut Context<Self>) {
        let load = self.load.clone();
        let id = self.key.id;
        let animated = self.animated;
        let has_image = self.image.is_some();
        if let Some(preview) = &self.image {
            self.status = Status::Ready;
            if !animated || preview.motion_decoded {
                return;
            }
        } else {
            self.status = Status::CheckingCache;
        }

        self.task = Some(cx.spawn(async move |entry, cx| {
            let result = match load.read_cached(id, animated).await {
                Ok(LocalPreview::Ready(preview)) => Some(Ok(Loaded {
                    preview,
                    alt: String::new(),
                })),
                Ok(_) if has_image => None,
                Ok(miss) => {
                    let visible = entry.update(cx, |thumbnail, cx| {
                        if !thumbnail.can_update(cx) {
                            return false;
                        }
                        thumbnail.status = Status::Loading;
                        cx.notify();
                        true
                    });
                    if !visible.unwrap_or(false) {
                        return;
                    }
                    let failed_digest = match miss {
                        LocalPreview::Corrupt(digest) => Some(digest),
                        _ => None,
                    };
                    Some(load.fetch(id, animated, failed_digest).await)
                }
                Err(error) => Some(Err(error)),
            };
            let revoked = matches!(&result, Some(Err(CheckFailure::Revoked)));
            let applied = entry.update(cx, |thumbnail, cx| {
                if !thumbnail.can_update(cx) {
                    return false;
                }
                thumbnail.task.take();
                match result {
                    Some(Ok(loaded)) => {
                        remember_sticker_preview(
                            &load.runtime,
                            &load.address,
                            id,
                            loaded.preview.clone(),
                            cx,
                        );
                        thumbnail.clear_image(cx);
                        thumbnail.image = Some(loaded.preview);
                        thumbnail.alt = loaded.alt;
                        thumbnail.status = Status::Ready;
                    }
                    Some(Err(CheckFailure::Revoked | CheckFailure::Unavailable)) => {
                        thumbnail.clear_image(cx);
                        thumbnail.status = Status::Unavailable;
                    }
                    Some(Err(CheckFailure::Retry)) if thumbnail.image.is_none() => {
                        thumbnail.status = Status::Retry;
                    }
                    _ => {}
                }
                cx.notify();
                true
            });
            if applied.unwrap_or(false) {
                let _ = load.target.update(cx, |view, cx| {
                    if view.address == load.address && view.has_access() {
                        if revoked {
                            view.attachments.invalidate_sticker(id, cx);
                            if let Some(sending) = &view.sending {
                                sending.view.update(cx, |composer, cx| {
                                    composer.invalidate_catalog_sticker(id, cx);
                                });
                            } else {
                                crate::gpui_client::stickers::forget_sticker_preview(
                                    &load.runtime,
                                    &load.address,
                                    id,
                                    cx,
                                );
                            }
                        }
                        // Освободился слот для других видимых строк.
                        cx.notify();
                    }
                });
            }
        }));
    }

    /// Проверяет, что запрос ещё принадлежит открытому экрану и действующему защищённому ключу.
    fn can_update(&self, cx: &App) -> bool {
        self.task.is_some()
            && !sticker_preview_revoked(&self.load.runtime, &self.load.address, self.key.id, cx)
            && self
                .guard
                .as_ref()
                .is_none_or(|guard| guard.with_current(|| ()).is_some())
            && self.load.target.upgrade().is_some_and(|view| {
                let view = view.read(cx);
                view.has_access() && view.address == self.load.address
            })
    }

    /// Повторяет загрузку из той же активной истории после явного нажатия.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self
            .guard
            .as_ref()
            .is_some_and(|guard| guard.with_current(|| ()).is_none())
        {
            self.retire(cx);
            self.status = Status::CheckingCache;
            cx.notify();
            return;
        }
        self.task.take();
        self.start(cx);
        cx.notify();
    }

    /// Отменяет ожидание и освобождает кадр при удалении сущности из ограниченного кэша.
    fn retire(&mut self, cx: &mut Context<Self>) {
        self.task.take();
        self.clear_image(cx);
    }

    /// Освобождает текстуру старого кадра после завершения текущей отрисовки.
    fn clear_image(&mut self, cx: &mut Context<Self>) {
        if let Some(preview) = self.image.take()
            && Arc::strong_count(&preview.image) == 1
        {
            cx.defer(move |app| app.drop_image(preview.image, None));
        }
    }
}

impl Load {
    /// Читает и декодирует локальную копию в том же входе до любых запросов каталога.
    async fn read_cached(&self, id: Uuid, animated: bool) -> Result<LocalPreview, CheckFailure> {
        self.runtime
            .conversation(self.address.clone(), move |services, address| async move {
                let session = current_session(&services, &address)?;
                let api = services.messenger.stickers(&services.sync);
                let Some(media) = api
                    .open_cached(&session, id)
                    .await
                    .map_err(sticker_failure)?
                else {
                    return Ok(LocalPreview::Missing);
                };
                tokio::task::spawn_blocking(move || {
                    let digest: [u8; 32] = Sha256::digest(&media.bytes).into();
                    match decode_media(media, animated, None) {
                        Ok(Some(preview)) => LocalPreview::Ready(preview),
                        _ => LocalPreview::Corrupt(digest),
                    }
                })
                .await
                .map_err(|_| CheckFailure::Retry)
            })
            .await
            .for_current(Some(&self.address))
            .and_then(Result::ok)
            .unwrap_or(Err(CheckFailure::Retry))
    }

    /// Получает карточку только на промахе и восстанавливает повреждённую копию один раз.
    async fn fetch(
        &self,
        id: Uuid,
        animated: bool,
        failed_digest: Option<[u8; 32]>,
    ) -> Result<Loaded, CheckFailure> {
        self.runtime
            .conversation(self.address.clone(), move |services, address| async move {
                let session = current_session(&services, &address)?;
                let api = services.messenger.stickers(&services.sync);
                let card = api.get(&session, id).await.map_err(sticker_failure)?;
                let media = match failed_digest {
                    Some(digest) => api.recover_cached(&session, &card, digest).await,
                    None => api.download(&session, &card).await,
                }
                .map_err(sticker_failure)?;
                let preview =
                    tokio::task::spawn_blocking(move || decode_media(media, animated, None))
                        .await
                        .map_err(|_| CheckFailure::Retry)?
                        .ok()
                        .flatten()
                        .ok_or(CheckFailure::Retry)?;
                Ok(Loaded {
                    alt: card.alt_text,
                    preview,
                })
            })
            .await
            .for_current(Some(&self.address))
            .and_then(Result::ok)
            .unwrap_or(Err(CheckFailure::Retry))
    }
}

/// Берёт действующее поколение аккаунта, для которого открыт разговор.
fn current_session(
    services: &WorkerServices,
    address: &ConversationAddress,
) -> Result<SessionSnapshot, CheckFailure> {
    let session = services.auth.snapshot().into_iter().find(|session| {
        session.context == address.route.owner && session.generation == address.generation
    });
    let Some(session) = session else {
        return Err(CheckFailure::Unavailable);
    };
    match session.status {
        SessionStatus::Active => Ok(session),
        SessionStatus::Restoring | SessionStatus::TemporarilyUnavailable => {
            Err(CheckFailure::Retry)
        }
        SessionStatus::ReauthenticationRequired | SessionStatus::SigningOut => {
            Err(CheckFailure::Unavailable)
        }
    }
}

/// Отличает подтверждённую потерю доступа от сбоя, который можно переждать.
fn sticker_failure(error: StickerError) -> CheckFailure {
    match error {
        StickerError::Unavailable
        | StickerError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
            CheckFailure::Revoked
        }
        StickerError::Auth(
            AuthError::SessionUnavailable
            | AuthError::ReauthenticationRequired
            | AuthError::LogoutPending,
        ) => CheckFailure::Unavailable,
        _ => CheckFailure::Retry,
    }
}

/// Рисует готовые байты одинаково при первом показе, в ожидающей строке и после подтверждения.
fn preview_content(
    id: Uuid,
    preview: &Preview,
    animated: bool,
    alt: String,
    language: Language,
    palette: Palette,
) -> Stateful<Div> {
    sticker_space()
        .id(gpui::ElementId::Uuid(id))
        .debug_selector(move || format!("history-sticker-{id}"))
        .child(
            sticker_image(preview.image.clone(), "history-sticker-image", animated)
                .max_w_full()
                .max_h_full()
                .object_fit(gpui::ObjectFit::Contain)
                .debug_selector(move || format!("history-sticker-image-{id}")),
        )
        .tooltip(move |_, app| {
            crate::gpui_client::ui::popup::tooltip(
                palette,
                if alt.trim().is_empty() {
                    language.tr("desktop.messenger.stickers.altFallback").into()
                } else {
                    alt.clone().into()
                },
                app,
            )
        })
}

/// Сохраняет место в ленте при загрузке, оставляя фон стикера прозрачным.
fn sticker_space() -> Div {
    div()
        .relative()
        .size(DISPLAY_SIDE)
        .max_w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
}

/// Показывает статус загрузки или недоступности рядом со значком.
fn placeholder_status(language: Language, palette: Palette, failed: bool) -> Div {
    let text = if failed {
        "desktop.messenger.stickers.unavailable"
    } else {
        "desktop.messenger.stickers.loading"
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .px_2()
        .text_center()
        .child(Icon::Image.element(px(28.), palette.text_secondary))
        .child(label(palette, TextRole::Caption, language.tr(text)))
}

/// Показывает стикер без доступа к загрузке в той же области истории.
pub(super) fn unavailable(id: Uuid, language: Language, palette: Palette) -> AnyElement {
    sticker_space()
        .id(gpui::ElementId::Uuid(id))
        .debug_selector(move || format!("history-sticker-unavailable-{id}"))
        .child(placeholder_status(language, palette, true))
        .into_any_element()
}
