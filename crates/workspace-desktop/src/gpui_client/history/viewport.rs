//! Рисует виртуальную историю и восстанавливает опору по UUID после изменения состава строк.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use gpui::{
    Animation, AnyElement, App, AvailableSpace, Bounds, Div, FocusHandle, FontStyle, FontWeight,
    HighlightStyle, Hsla, ImageSource, IntoElement, ListAlignment, ListOffset, ListState,
    MouseButton, Pixels, Point, RenderOnce, SharedString, Stateful, WeakEntity, Window, canvas,
    div, ease_in_out, list, point, prelude::*, px, relative, rgb, rgba, size,
};
use uuid::Uuid;
use workspace_core::{
    messenger::{
        calls::JitsiSettings,
        encryption::ProtectedMessage,
        message_actions::PollVote,
        references::{MediaReference, WorkspaceReferenceTarget, media_references},
        sticker_reference::standalone_sticker_id,
    },
    storage::{
        DeliveryStatus, HistoryMessage, HistoryWindow, KeyResponseTarget, KeyServicePayload,
        MessageBody, OutboxEntry, SendBlock,
    },
};

use super::{
    Conversation, ReadingAnchor,
    attachments::{AttachmentKey, Cards, FILE_CARD_WIDTH, ProtectedAttachment, quote_image_key},
    calls::join_card,
    encryption::{EncryptedPresentation, HistoryEncryption},
    fragments::{FragmentRuntime, FragmentViews},
    inline_references::{
        InlineRender, InlineSelection, InlineText, MentionNames, measure_styled_text,
    },
    key_exchange::{KeyAction, KeyActionState, KeyPermission},
    media_album::{self, Tile},
    message_menu::MenuHit,
    message_poll::{self, PollControls, VoteFeedback},
    message_selection::{SelectionControls, selected_bubble_color},
    protected_body::{ProtectedLayout, ProtectedReferenceControls},
    protected_quotes::{QuotePresentation, QuoteSlot, render_quote},
    quick_actions::{
        HistoryPerson, QuickActions, QuickCommand, QuickReactions, ReactionAvatars,
        reaction_avatars, reaction_chips, reaction_participants,
    },
    reactions::ReactionControls,
    reply::{HistoryQuote, ReplyControls, Selection, byte_at, history_quote},
    source::shows_outbox,
};

#[path = "body.rs"]
pub(super) mod body;
use body::{
    Body, BodyPart, ForwardBody, MarkdownBreak, MarkdownDocument, MarkdownRun, MarkdownTokenKind,
};

#[path = "floating_avatar.rs"]
mod floating_avatar;
use floating_avatar::FloatingAvatar;

#[path = "paging.rs"]
mod paging;
pub(super) use paging::PageNeed;

#[path = "text_anchor.rs"]
mod text_anchor;
use text_anchor::{BubbleTextLayout, LineTarget, ReadingLine, measure_line};
#[path = "protected_text.rs"]
mod protected_text;
pub(in crate::gpui_client) use protected_text::GuardedText;
pub(super) use protected_text::ProtectedText;
#[path = "service_rows.rs"]
mod service_rows;
#[path = "text_rows.rs"]
mod text_rows;
use text_rows::{BubbleInput, TextRows};

use crate::gpui_client::{
    composer::ReplyText,
    preferences::Language,
    ui::{
        Avatar, BubbleContent, Button, DeliveryMark, Icon, MessageBubble, MessageMetadataSize,
        Palette, QuoteSurface, TextRole, activate, activate_click, animation::Motion,
        click_is_stationary, ellipsized_label, label, label_width, popup::tooltip,
        quote_frame_with_header, text_role,
    },
};

use crate::platform::message_time::{CalendarDate, LocalTime};

const DATE_SPACE: Pixels = px(32.);
const BOTTOM_PADDING: Pixels = px(12.);
const UNREAD_SPACE: Pixels = px(24.);
const LOCKED_MESSAGE_HEIGHT: Pixels = px(36.);
const LOCKED_MESSAGE_WIDTH: Pixels = px(480.);
const MESSAGE_SELECTION_RAIL: Pixels = px(36.);

/// Строка, которую можно рисовать после переноса снимка на поток UI.
#[derive(Clone, Eq, PartialEq)]
struct Row {
    id: Uuid,                                 // UUID сообщения или публичный UUID очереди.
    own: bool,                                // Сообщение текущего пользователя.
    author: Option<Uuid>, // UUID для группировки, неизвестные авторы не объединяются.
    topic: Uuid,          // Смена темы начинает новую группу.
    date: Option<CalendarDate>, // Местный календарный день сообщения, если он известен.
    body: Rc<Body>,       // Данные обычного тела из снимка; не зависят от координаты строки.
    encrypted: Option<EncryptedPresentation>, // Состояние E2EE; None для обычной строки.
    service: Option<KeyServiceRow>, // Видимая часть служебного сообщения без криптографического тела.
    starred: bool,                  // Личная отметка владельца на подтверждённой строке.
    poll_native: bool,              // Источник сообщения подтверждён сервером.
    poll: Option<serde_json::Value>, // Подтверждённое тело опроса для отдельного бабла.
    call: Option<Uuid>,             // UUID встречи из серверной карточки.
    retry_send: Option<Uuid>, // Канонический UUID защищённой попытки, которую можно повторить.
    plain_text: bool,         // Обычное текстовое содержимое без зависимости от других строк.
    media: Vec<MediaReference>, // Прямые вложения подтверждённой строки или очереди.
    time: RowTime,            // Время сервера или ключ пояснения очереди.
    delivery: Option<DeliveryMark>, // Состояние отправки исходящей строки.
    starts_day: bool,         // Над этой строкой виден новый день.
    unread_marker: bool,      // Над этой строкой проходит подтверждённая граница непрочитанного.
    starts_group: bool,       // Имя автора и отступ перед началом группы.
    ends_group: bool,         // Аватар собеседника рядом с последней строкой группы.
}

/// Подпись рядом с отметкой доставки.
#[derive(Clone, Eq, PartialEq)]
enum RowTime {
    Sent(Option<String>), // Местное время принятого сообщения, если оно известно.
    AwaitingPage(Option<String>), // Время принятой отправки до появления в окне истории.
    Pending(Option<&'static str>), // Пояснение сбоя или неопределённого исхода, если оно есть.
}

impl RowTime {
    /// Подставляет текст очереди на языке видимой истории.
    fn caption(&self, language: Language) -> Option<SharedString> {
        match self {
            Self::Sent(time) | Self::AwaitingPage(time) => time.clone().map(Into::into),
            Self::Pending(key) => key.map(|key| language.tr(key).into()),
        }
    }
}

/// Служебная строка истории без шифротекста, секретов и ключевого материала.
#[derive(Clone, Eq, PartialEq)]
enum KeyServiceRow {
    Request {
        key: Uuid,      // Точное поколение, к которому относится ответ.
        device: String, // Публичный UUID устройства получателя.
        name: String,   // Имя устройства из запроса.
        answered: bool, // В текущей истории виден адресованный этому запросу ответ.
    },
    Grant(KeyResponseTarget),  // Адрес размещённой выдачи без шифротекста.
    Reject(KeyResponseTarget), // Адрес подтверждённого отказа.
    Announced,                 // Опубликована смена ключа.
}

/// Готовые подписи входящего аватара и автора для всех баблов окна.
type PeerLabel = HistoryPerson;

/// Действия строки, связанные с текущим экраном и выбранным языком.
#[derive(Default)]
pub(super) struct HistoryControls {
    pub pending_reads: HashSet<Uuid>, // Строки, до которых сейчас идёт серверная отметка.
    pub read_motion: Option<Motion>,  // Общая настройка импульса, None у стенда без Core.
    pub reply: Option<ReplyControls>, // Выделение текста и меню подтверждённых строк.
    pub selection: Option<Rc<SelectionControls>>, // Отметки строк в режиме множественного выбора.
    pub show_full_quote_text: bool,   // Показывать тело цитаты с переносами.
    pub quick_reply: bool,            // Готовый обычный редактор позволяет показать быструю кнопку.
    pub quick_hidden: bool,           // Активное контекстное меню закрывает быстрые действия.
    pub polls: Option<PollControls>,  // Действия голосования и состояние запросов.
    pub reactions: Option<ReactionControls>, // Состояние реакций в текущем разговоре.
    pub people: Rc<HashMap<Uuid, HistoryPerson>>, // Публичные имена видимых участников.
    pub conversation: Option<WeakEntity<Conversation>>, // Повтор расшифровки в открытом экране.
    pub edit_protected: bool,         // Штатный редактор подтвердил защищённую запись в этой теме.
    pub key_device: Option<String>,   // Устройство активного обмена ключами.
    pub key_actions: HashMap<Uuid, KeyActionState>, // Ход действий по публичному UUID.
    pub retrying_encrypted: HashSet<Uuid>, // Строки, которые сейчас повторно расшифровываются.
    pub key_permissions: HashMap<Uuid, KeyPermission>, // Права точных запросов после проверки Core.
    pub protected: HashMap<Uuid, Arc<ProtectedLayout>>, // Безопасная структура конкретных раскрытых баблов.
    pub quotes: HashMap<QuoteSlot, QuotePresentation>, // Отдельный доступ к разрешённым оригиналам.
    pub fragments: Option<FragmentRuntime>, // Рабочая сессия для спойлеров обычного Markdown.
    pub mention_names: MentionNames,        // Уже известные имена старых упоминаний с одним UUID.
    pub jitsi: Option<Arc<JitsiSettings>>, // Проверенный сервер конференций для карточек этой истории.
    pub jitsi_location: Option<String>, // Подпись темы, канала или собеседника в карточке звонка.
    pub locale: Language,               // Язык подписей открытой истории.
}

impl Row {
    /// Сообщает, что строка уже есть на сервере и доступна для действий истории.
    fn confirmed(&self) -> bool {
        matches!(self.time, RowTime::Sent(_))
    }

    /// Допускает к выбору только опубликованные обычные сообщения, включая вложения.
    fn selectable(&self) -> bool {
        self.confirmed() && !self.id.is_nil() && self.encrypted.is_none() && self.service.is_none()
    }

    /// Возвращает высоту частей строки перед сообщением, чтобы выровнять сам пузырь.
    fn inset(&self) -> Pixels {
        let gap = if self.starts_group { px(6.) } else { px(3.) };
        gap + if self.starts_day { DATE_SPACE } else { px(0.) }
            + if self.unread_marker {
                UNREAD_SPACE
            } else {
                px(0.)
            }
    }

    /// Группирует соседние служебные события по теме, обычные сообщения ещё и по автору.
    fn joins(&self, other: &Self) -> bool {
        let same_kind = match (&self.service, &other.service) {
            (Some(_), Some(_)) => true,
            (None, None) => self.author.is_some() && self.author == other.author,
            _ => false,
        };
        same_kind
            && self.topic == other.topic
            && self.date == other.date
            && self.confirmed() == other.confirmed()
    }

    /// Возвращает автора входящей строки для загрузки фото видимой группы.
    fn avatar_author(&self) -> Option<Uuid> {
        self.author
            .filter(|id| self.service.is_none() && !self.own && !id.is_nil())
    }

    /// Использует подпись лички или подтверждённое имя автора групповой строки.
    fn author_profile<'a>(
        &self,
        peer: Option<&'a PeerLabel>,
        controls: &'a HistoryControls,
    ) -> Option<&'a HistoryPerson> {
        peer.or_else(|| controls.people.get(&self.avatar_author()?))
    }

    /// Отдаёт реакции только для подтверждённого и доступного сообщения.
    fn reactions<'a>(&self, controls: &'a HistoryControls) -> Option<&'a ReactionControls> {
        controls
            .reactions
            .as_ref()
            .filter(|_| self.reactions_readable())
    }

    /// Проверяет допуск заново, пока кадр или подписка ещё используют эту строку.
    fn reactions_readable(&self) -> bool {
        let readable = match &self.encrypted {
            None => true,
            Some(EncryptedPresentation::Ready(text)) => text.with_current(|| ()).is_some(),
            Some(EncryptedPresentation::Locked | EncryptedPresentation::Failed) => false,
        };
        self.confirmed() && self.service.is_none() && readable
    }

    /// Отбирает из кэша разговора только изображения, нужные кнопкам этой строки.
    fn reaction_avatars(
        &self,
        controls: &HistoryControls,
        images: &HashMap<Uuid, ImageSource>,
    ) -> ReactionAvatars {
        self.reactions(controls)
            .map(|reactions| reaction_avatars(reactions.groups(self.id), images, &controls.people))
            .unwrap_or_default()
    }
}

/// Проверяет карточку звонка, у которой нет колонки аватара.
fn call_invitation(row: &Row, controls: &HistoryControls) -> Option<String> {
    (row.encrypted.is_none() && row.service.is_none())
        .then(|| {
            controls
                .jitsi
                .as_ref()
                .and_then(|settings| settings.recognize_invitation(&row.body.text))
                .or_else(|| JitsiSettings::recognize_public_invitation(&row.body.text))
                .map(|link| link.as_str().to_owned())
        })
        .flatten()
}

/// Что должен показать список после принятия снимка.
pub(super) enum Position {
    Tail,                   // Перейти к последней строке.
    Around(Uuid),           // Поставить указанное сообщение в начало видимой истории.
    Unread(Uuid),           // Показать разделитель над первым непрочитанным сообщением.
    Reading,                // Сохранить верхнюю видимую строку и её смещение.
    Restore(ReadingAnchor), // Выставить сохранённую координату после открытия.
}

/// Запись для сравнения координат после нового прохода GPUI.
#[derive(Clone, Copy)]
struct Measurement {
    op_id: Uuid,           // Операция, которая поменяла список.
    anchor: ReadingAnchor, // Положение той же строки до замены снимка.
}

/// Явная цель, которую нужно поставить на место перед первым показом списка.
#[derive(Clone, Copy)]
struct MessageCenter {
    id: Uuid,    // UUID подтверждённой строки.
    op_id: Uuid, // Операция из журнала перехода.
}

/// Поправка ожидает ширину списка в первом кадре после правки.
struct EditAnchor {
    id: Uuid,            // Опорное сообщение.
    op_id: Uuid,         // Запрос, который принёс правку.
    scroll: ListOffset,  // Положение до поправки. Новый жест может его изменить.
    source: ReadingLine, // Та же строка в последнем показанном кадре.
}

/// Сохраняет тот же фрагмент при нескольких сменах ширины без прокрутки.
#[derive(Clone, Copy)]
struct ReflowAnchor {
    id: Uuid,           // Сообщение, которое человек продолжает читать.
    scroll: ListOffset, // Позиция после последней смены ширины.
    target: LineTarget, // Байтовая позиция фрагмента и высота его строки.
}

/// Разобранное тело одного UUID, которое может вернуться при перечитывании окна.
struct CachedBody {
    body: Rc<Body>,             // Обычное тело или пустой оформитель закрытой строки.
    media: Vec<MediaReference>, // Только обычные прямые вложения подтверждённой строки.
    confirmed: bool,            // История и очередь по-разному показывают вложения.
    encrypted: bool,            // Вид тела, который может поменяться после правки.
}

/// Снимок виртуального списка и реально нарисованные границы последнего кадра.
pub(super) struct Viewport {
    pub(super) sent: Vec<HistoryMessage>, // Серверные квитанции, пока их строки вне окна истории.
    rows: Rc<Vec<Row>>, // Состав списка для отложенного построения видимых элементов.
    index: Rc<HashMap<Uuid, usize>>, // Позиции источников для цитат в текущем окне.
    selection: Rc<RefCell<Selection>>, // Выделенный фрагмент в виртуальном списке.
    list: ListState,    // Позиция и размеры строк в GPUI.
    painted: Rc<RefCell<HashMap<Uuid, Bounds<Pixels>>>>, // Фактические прямоугольники строк.
    painted_text: Rc<RefCell<HashMap<Uuid, BubbleTextLayout>>>, // Разметка текста последнего кадра.
    painted_offset: Rc<Cell<Option<ListOffset>>>, // Смещение, для которого измерены прямоугольники.
    paint_revision: u64, // Номер набора измерений, даже когда список остался на том же смещении.
    unread_marker: Option<Uuid>, // UUID, полученный из подтверждённого окна истории.
    measure: Option<Measurement>, // Следующее измерение после замены снимка.
    message_center: Rc<Cell<Option<MessageCenter>>>, // Одно выставление цели до отрисовки.
    marked_message: Option<MessageCenter>, // Строка с временной отметкой перехода.
    edit_anchor: Option<EditAnchor>, // Поправка внутри текста опоры для следующего кадра.
    reflow_anchor: Rc<Cell<Option<ReflowAnchor>>>, // Опора между сменами ширины без жеста.
    ordinary_views: Rc<RefCell<TextRows>>, // Представления обычных баблов рядом с E2EE.
    service_groups: service_rows::Groups, // Раскрытие служебных строк по текущему снимку.
    service_focus: Rc<RefCell<HashMap<Uuid, FocusHandle>>>, // Фокус кнопок и строк группы.
    pub(super) fragment_views: FragmentViews, // Отдельные элементы спойлеров со своим состоянием.
    time_zone: String,  // Пояс, в котором рассчитаны даты текущих строк.
    prepared_bodies: HashMap<Uuid, CachedBody>, // Подготовка последних снимков текущего разговора.
    show_full_quote_text: bool, // Режим, для которого измерены строки с цитатами.
    selection_layout: bool, // Измерена ли история с колонкой отметок слева.
}

impl Viewport {
    /// Задаёт, на сколько логических px за пределами окна список измеряет строки.
    fn with_overdraw(overdraw: Pixels) -> Self {
        Self {
            sent: Vec::new(),
            rows: Rc::default(),
            index: Rc::default(),
            selection: Rc::default(),
            list: ListState::new(0, ListAlignment::Bottom, overdraw),
            painted: Rc::default(),
            painted_text: Rc::default(),
            painted_offset: Rc::default(),
            paint_revision: 0,
            unread_marker: None,
            measure: None,
            message_center: Rc::default(),
            marked_message: None,
            edit_anchor: None,
            reflow_anchor: Rc::default(),
            ordinary_views: Rc::default(),
            service_groups: service_rows::Groups::default(),
            service_focus: Rc::default(),
            fragment_views: FragmentViews::default(),
            time_zone: String::new(),
            prepared_bodies: HashMap::new(),
            show_full_quote_text: false,
            selection_layout: false,
        }
    }

    /// Возвращает состояние для подключения обработчика прокрутки.
    pub(super) fn list(&self) -> &ListState {
        &self.list
    }

    /// Исключает временные строки очереди из подтверждённых целей перехода.
    pub(super) fn contains_confirmed(&self, id: Uuid) -> bool {
        self.index
            .get(&id)
            .is_some_and(|&index| self.rows[index].confirmed())
    }

    /// Проверяет доступность строки для режима выбора по её публичному UUID.
    pub(super) fn can_select_message(&self, id: Uuid) -> bool {
        self.index
            .get(&id)
            .is_some_and(|&index| self.rows[index].selectable())
    }

    /// Проверяет точную цитату в подтверждённой строке тела или подписи.
    pub(super) fn has_quote_source(
        &self,
        row: Uuid,
        caption: bool,
        position: usize,
        target: Uuid,
    ) -> bool {
        if row == target {
            return false;
        }
        let Some(source) = self.index.get(&row).map(|&index| &self.rows[index]) else {
            return false;
        };
        if !source.confirmed() || source.encrypted.is_some() || source.service.is_some() {
            return false;
        }
        let parts = if caption {
            source
                .body
                .caption
                .as_ref()
                .map(|caption| caption.parts.as_slice())
        } else {
            Some(source.body.parts.as_slice())
        };
        matches!(parts.and_then(|parts| parts.get(position)), Some(BodyPart::Quote { id, .. }) if *id == target)
    }

    /// Сохраняет подтверждённый разделитель для следующего применения набора строк.
    pub(super) fn set_unread_marker(&mut self, message_id: Option<Uuid>) {
        self.unread_marker = message_id;
    }

    /// Ставит отметку и передаёт центрирование в ближайший проход разметки.
    pub(super) fn center_message(&mut self, id: Uuid, op_id: Uuid) {
        self.change_service_group(id, true, true);
        self.clear_scroll_corrections();
        let target = MessageCenter { id, op_id };
        self.marked_message = Some(target);
        self.message_center.set(Some(target));
    }

    /// Снимает отметку и отменяет ожидающее центрирование.
    pub(super) fn clear_message_mark(&mut self) {
        self.marked_message = None;
        self.message_center.set(None);
    }

    /// Сверяет таймер со всё ещё показанной отметкой операции.
    pub(super) fn has_message_mark(&self, op_id: Uuid) -> bool {
        self.marked_message.is_some_and(|mark| mark.op_id == op_id)
    }

    /// Применяет координату известной строки или ставит список на подтверждённый хвост.
    pub(super) fn restore_position(&mut self, position: Option<ReadingAnchor>) {
        self.clear_scroll_corrections();
        match position {
            Some(anchor) => {
                if let Some(&item_ix) = self.index.get(&anchor.id) {
                    let item_ix = self.service_groups.visible_index(item_ix);
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: self.rows[item_ix].inset() - anchor.y,
                    });
                }
            }
            None => self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            }),
        }
    }

    /// Освобождает поправки к прежней позиции перед явным переходом.
    fn clear_scroll_corrections(&mut self) {
        self.measure = None;
        self.edit_anchor = None;
        self.reflow_anchor.set(None);
    }

    /// Сообщает рабочей области, что история может получить точечную дельту ключа.
    pub(super) fn has_encrypted_rows(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.encrypted.is_some() || row.body.has_fragments)
    }

    /// Считает виртуальные строки с тем же публичным UUID после подтверждения отправки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_count_rows(&self, id: Uuid) -> usize {
        self.rows.iter().filter(|row| row.id == id).count()
    }

    /// Проверяет, читает ли пользователь хвост, к которому можно прикрепить новые строки.
    pub(super) fn at_tail(&self) -> bool {
        let logical = self.list.logical_scroll_top();
        logical.item_ix == self.rows.len()
            || self.paint_matches(logical)
                && self
                    .rows
                    .iter()
                    .enumerate()
                    .rfind(|(index, _)| !self.service_groups.hidden(*index))
                    .map(|(_, row)| row)
                    .and_then(|row| self.painted.borrow().get(&row.id).copied())
                    .is_some_and(|last| {
                        last.bottom() <= self.list.viewport_bounds().bottom() + px(2.)
                    })
    }

    /// Очищает список и координаты доступных раньше сообщений.
    pub(super) fn clear(&mut self) {
        self.reset_for_reopen();
        self.prepared_bodies.clear();
        self.service_groups = service_rows::Groups::default();
    }

    /// Сбрасывает позицию перед загрузкой того же разговора, оставляя сверяемый по телу кеш.
    pub(super) fn reset_for_reopen(&mut self) {
        self.selection_layout = false;
        self.sent.clear();
        self.rows = Rc::default();
        self.index = Rc::default();
        *self.selection.borrow_mut() = Selection::default();
        self.list.reset(0);
        self.painted.borrow_mut().clear();
        self.painted_text.borrow_mut().clear();
        self.painted_offset.set(None);
        self.clear_scroll_corrections();
        self.clear_message_mark();
        self.ordinary_views.borrow_mut().retain(|_| false);
        self.fragment_views.retain(|_, _, _| false);
        self.service_groups.reset_layout();
        self.service_focus.borrow_mut().clear();
    }

    /// Сверяет последний отрисованный кадр с текущим смещением списка.
    fn paint_matches(&self, offset: ListOffset) -> bool {
        self.painted_offset
            .get()
            .is_some_and(|painted| same_offset(painted, offset))
    }

    /// Берёт верхнюю видимую строку и сохраняет её смещение до замены данных.
    fn anchor(&self, index: &HashMap<Uuid, usize>) -> Option<ReadingAnchor> {
        let viewport = self.list.viewport_bounds();
        let logical = self.list.logical_scroll_top();
        let painted = self.painted.borrow();
        if let Some(row) = self.rows.get(logical.item_ix).filter(|row| {
            index.contains_key(&row.id) && !self.service_groups.hidden(logical.item_ix)
        }) {
            // Жест уже мог сдвинуть логическое смещение между двумя кадрами.
            let y = self
                .paint_matches(logical)
                .then(|| painted.get(&row.id))
                .flatten()
                .map_or(row.inset() - logical.offset_in_item, |bounds| {
                    bounds.top() - viewport.top()
                });
            return Some(ReadingAnchor { id: row.id, y });
        }
        self.rows
            .iter()
            .filter(|row| index.contains_key(&row.id))
            .find_map(|row| {
                let bounds = painted.get(&row.id)?;
                (bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()).then(|| {
                    let y = bounds.top() - viewport.top();
                    ReadingAnchor { id: row.id, y }
                })
            })
    }

    /// Проверяет, пересчитать ли сохранённые подписи и разделители в текущем поясе.
    pub(super) fn time_zone_changed(&self) -> bool {
        self.time_zone != LocalTime::system().name()
    }

    /// Возвращает опору, которую сервер сможет открыть по UUID.
    pub(super) fn saved_anchor(&self) -> Option<ReadingAnchor> {
        self.anchor(&self.index)
            .filter(|anchor| self.rows[self.index[&anchor.id]].confirmed())
    }

    /// Обновляет только изменившийся отрезок и переносит опору в его новый индекс.
    pub(super) fn replace(
        &mut self,
        history: &HistoryWindow,
        outbox: &[OutboxEntry],
        user: Option<Uuid>,
        position: Position,
        op_id: Uuid,
        encryption: Option<&HistoryEncryption>,
    ) {
        let local = LocalTime::system();
        self.time_zone = local.name().to_owned();
        let mut rows = build_rows(
            history,
            outbox,
            &self.sent,
            user,
            encryption,
            &mut self.prepared_bodies,
            &local,
        );
        if let Some(marker) = self.unread_marker
            && let Some(mut item_ix) = rows
                .iter_mut()
                .position(|row| row.id == marker && row.confirmed())
        {
            // Служебный разделитель должен оставаться доступен в свёрнутой группе.
            if rows[item_ix].service.is_some() {
                while item_ix > 0 && !rows[item_ix].starts_group {
                    item_ix -= 1;
                }
            }
            rows[item_ix].unread_marker = true;
        }
        let previous_count = self.rows.len();
        let index: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        let ordinary_position = matches!(position, Position::Reading | Position::Tail);
        let previous_tail = ordinary_position
            .then(|| self.rows.iter().rev().find(|row| row.confirmed()))
            .flatten()
            .and_then(|row| index.get(&row.id).copied());
        let target = match position {
            Position::Around(id) => Some(id),
            Position::Unread(_) | Position::Restore(_) | Position::Tail | Position::Reading => None,
        };
        let service_before = self.service_groups.layout.clone();
        self.fragment_views.retain(|id, position, reference| {
            index.get(&id).is_some_and(|&next| {
                self.index
                    .get(&id)
                    .is_some_and(|&previous| self.rows[previous].body == rows[next].body)
                    && rows[next].body.fragment(position) == Some(reference)
            })
        });
        // Допускаем краткое исчезновение соседней строки из снимка, но ограничиваем кэш одного окна.
        if self.prepared_bodies.len() > rows.len().saturating_mul(2).max(256) {
            self.prepared_bodies.retain(|id, _| index.contains_key(id));
        }
        let anchor = match position {
            Position::Reading => self.anchor(&index),
            Position::Restore(anchor) => index.contains_key(&anchor.id).then_some(anchor),
            Position::Tail | Position::Around(_) | Position::Unread(_) => None,
        };
        // Одна и та же байтовая позиция имеет смысл, пока текст и маршрут совпадают.
        if self.reflow_anchor.get().is_some_and(|reflow| {
            !matches!(position, Position::Reading)
                || !same_offset(self.list.logical_scroll_top(), reflow.scroll)
                || self.index.get(&reflow.id).map(|&ix| &self.rows[ix].body)
                    != index.get(&reflow.id).map(|&ix| &rows[ix].body)
        }) {
            self.reflow_anchor.set(None);
        }
        let source = if let (Position::Reading, Some(anchor)) = (&position, anchor) {
            self.reading_line(anchor.id, &rows[index[&anchor.id]])
        } else {
            None
        };
        let confirmed_tail = history.newer == workspace_core::storage::HistoryEdge::End
            && !history.needs_refresh
            && ordinary_position
            && self.message_center.get().is_none();
        self.service_groups.rebuild(
            &rows,
            (&self.rows, &self.index),
            previous_tail,
            target,
            confirmed_tail,
        );
        self.service_focus
            .borrow_mut()
            .retain(|id, _| index.contains_key(id));
        self.edit_anchor = None;
        let prefix = self
            .rows
            .iter()
            .zip(&rows)
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = self.rows[prefix..]
            .iter()
            .rev()
            .zip(rows[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix != self.rows.len() || prefix != rows.len() {
            self.list.splice(
                prefix..self.rows.len() - suffix,
                rows.len() - prefix - suffix,
            );
            // У неизменившейся строки высота цитаты зависит от доступной версии оригинала.
            for item in (0..prefix).chain(rows.len() - suffix..rows.len()) {
                let row = &rows[item];
                let changed = row.body.quote_sources().any(|id| {
                    let before = quote_source(id, row.id, (&self.rows, &self.index));
                    let after = quote_source(id, row.id, (&rows, &index));
                    match (before, after) {
                        (Some(a), Some(b)) => {
                            a.body != b.body || a.media != b.media || a.own != b.own
                        }
                        (None, None) => false,
                        _ => true,
                    }
                });
                if changed {
                    self.list.splice(item..item + 1, 1);
                }
            }
            self.rows = Rc::new(rows);
        }
        for group in self.service_groups.layout.iter() {
            let id = self.rows[group.range.start].id;
            if self
                .index
                .get(&id)
                .and_then(|&old| service_rows::group_at(&service_before, old))
                .is_some_and(|old| {
                    old.range.len() != group.range.len() || old.expanded() != group.expanded()
                })
            {
                self.list.splice(group.range.clone(), group.range.len());
            }
        }
        self.selection.borrow_mut().retain_current(|id| {
            let row = self.rows.get(*index.get(&id)?)?;
            (row.confirmed()
                && row.service.is_none()
                && row.encrypted.is_none()
                && !row.body.text.trim().is_empty())
            .then_some(row.body.text.as_ref())
        });
        self.index = Rc::new(index);
        let anchor = anchor.map(|mut anchor| {
            let item_ix = self.service_groups.visible_index(self.index[&anchor.id]);
            anchor.id = self.rows[item_ix].id;
            anchor
        });
        if self
            .marked_message
            .is_some_and(|mark| !self.contains_confirmed(mark.id))
        {
            self.clear_message_mark();
        }
        self.measure = anchor.map(|anchor| Measurement { op_id, anchor });
        log::debug!(
            "gpui_history op_id={op_id} event=rows_applied rows_before={previous_count} rows_after={} row_count_delta={} position={}",
            self.rows.len(),
            self.rows.len() as i64 - previous_count as i64,
            match position {
                Position::Tail => "tail",
                Position::Around(_) => "target",
                Position::Unread(_) => "unread",
                Position::Reading => "reading",
                Position::Restore(_) => "restored",
            }
        );
        match position {
            Position::Tail => self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            }),
            Position::Around(id) => {
                if let Some(&item_ix) = self.index.get(&id) {
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: self.rows[item_ix].inset(),
                    });
                }
            }
            Position::Unread(id) => {
                if let Some(&item_ix) = self.index.get(&id) {
                    let item_ix = self.service_groups.visible_index(item_ix);
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                }
            }
            Position::Reading | Position::Restore(_) => {
                if let Some(anchor) = anchor {
                    let item_ix = self.index[&anchor.id];
                    // При догрузке дата и отступ группы могут исчезнуть над тем же UUID.
                    self.list.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: self.rows[item_ix].inset() - anchor.y,
                    });
                    self.edit_anchor = source.map(|source| EditAnchor {
                        id: anchor.id,
                        op_id,
                        scroll: self.list.logical_scroll_top(),
                        source,
                    });
                }
            }
        }
    }

    /// Раскрывает или сворачивает существующую группу, удерживая текущую строку или хвост.
    fn change_service_group(&mut self, id: Uuid, open: bool, manual: bool) -> bool {
        let Some(&item_ix) = self.index.get(&id) else {
            return false;
        };
        let tail = self.at_tail();
        let offset = self.list.logical_scroll_top();
        let anchor = (!tail).then(|| self.saved_anchor()).flatten();
        let Some(range) = self.service_groups.set(&self.rows, item_ix, open, manual) else {
            return false;
        };
        let start = range.start;
        self.list.splice(range.clone(), range.len());
        let next_offset = if tail {
            ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            }
        } else if let Some(anchor) = anchor {
            let item_ix = self.index[&anchor.id];
            let item_ix = if self.service_groups.hidden(item_ix) {
                start
            } else {
                item_ix
            };
            ListOffset {
                item_ix,
                offset_in_item: self.rows[item_ix].inset() - anchor.y,
            }
        } else {
            offset
        };
        self.list.scroll_to(next_offset);
        true
    }

    /// Меняет только представления указанных UUID и сохраняет читаемую строку или хвост списка.
    pub(super) fn apply_encryption(
        &mut self,
        changes: impl IntoIterator<Item = (Uuid, EncryptedPresentation)>,
    ) -> bool {
        let tail = self.at_tail();
        let scroll = self.list.logical_scroll_top();
        let anchor = (!tail).then(|| self.saved_anchor()).flatten();
        let mut changed = false;
        for (id, presentation) in changes {
            let Some(&index) = self.index.get(&id) else {
                continue;
            };
            let row = &self.rows[index];
            if row.encrypted.is_none() || row.encrypted.as_ref() == Some(&presentation) {
                continue;
            }
            Rc::make_mut(&mut self.rows)[index].encrypted = Some(presentation);
            self.painted_text.borrow_mut().remove(&id);
            if self
                .reflow_anchor
                .get()
                .is_some_and(|anchor| anchor.id == id)
            {
                self.reflow_anchor.set(None);
            }
            self.list.splice(index..index + 1, 1);
            changed = true;
        }
        if changed {
            let offset = if tail {
                ListOffset {
                    item_ix: self.rows.len(),
                    offset_in_item: px(0.),
                }
            } else if let Some(anchor) = anchor {
                let item_ix = self.index[&anchor.id];
                ListOffset {
                    item_ix,
                    offset_in_item: self.rows[item_ix].inset() - anchor.y,
                }
            } else {
                scroll
            };
            self.list.scroll_to(offset);
        }
        changed
    }

    /// Берёт строку из показанного кадра или держит её до кадра при нескольких быстрых ответах.
    fn reading_line(&mut self, id: Uuid, next: &Row) -> Option<ReadingLine> {
        let offset = self.list.logical_scroll_top();
        if let Some(edit) = self.edit_anchor.take()
            && edit.id == id
            && same_offset(edit.scroll, offset)
        {
            return Some(edit.source);
        }
        let current = &self.rows[*self.index.get(&id)?];
        if current.body == next.body || !self.paint_matches(offset) {
            return None;
        }
        let layout = self.painted_text.borrow().get(&id)?.clone();
        ReadingLine::at_top(layout, self.list.viewport_bounds().top())
    }

    /// Возвращает общий диапазон для мыши, меню и клавиатуры.
    pub(super) fn selection(&self) -> Rc<RefCell<Selection>> {
        self.selection.clone()
    }

    /// Даёт имя известного автора из окна и каталога обычной лички.
    pub(super) fn source_author(&self, id: Uuid, peer: Option<&str>) -> Option<ReplyText> {
        self.index
            .get(&id)
            .and_then(|&index| row_author(&self.rows[index], peer))
    }

    /// Проверяет, осталась ли ссылка на оригинал в той же подтверждённой строке.
    pub(super) fn has_forward_source(&self, row: Uuid, source: Uuid) -> bool {
        self.index.get(&row).is_some_and(|&index| {
            let row = &self.rows[index];
            row.confirmed() && row.body.contains_forward(source)
        })
    }

    /// Проверяет цель у сообщения видимого разговора, включая дату в очереди отправки.
    pub(super) fn has_inline_reference(
        &self,
        row: Uuid,
        target: &WorkspaceReferenceTarget,
    ) -> bool {
        self.index.get(&row).is_some_and(|&index| {
            let row = &self.rows[index];
            (row.confirmed() || matches!(target, WorkspaceReferenceTarget::Time(_)))
                && row.body.contains_reference(target)
        })
    }

    /// Сверяет ссылку защищённого сообщения с тем же конвертом и действующим разрешением.
    pub(super) fn has_protected_inline_source(
        &self,
        row: Uuid,
        access: &Arc<ProtectedMessage>,
    ) -> bool {
        self.index.get(&row).is_some_and(|&index| {
            let row = &self.rows[index];
            row.confirmed()
                && matches!(&row.encrypted, Some(EncryptedPresentation::Ready(current)) if Arc::ptr_eq(access, current))
                && access.with_current(|| ()).is_some()
        })
    }

    /// Проверяет присутствие той же ссылки в текущем окне разговора.
    pub(super) fn has_attachment(&self, key: AttachmentKey) -> bool {
        self.attachment(key).is_some()
    }

    /// Возвращает данные только для точной карточки на той же позиции сообщения.
    pub(super) fn attachment(&self, key: AttachmentKey) -> Option<&MediaReference> {
        let &index = self.index.get(&key.message)?;
        self.rows[index]
            .media
            .get(key.position)
            .filter(|reference| reference.file_id == key.file)
    }

    /// Ищет первое фото только в доступной подтверждённой строке открытой истории.
    pub(super) fn quote_image(&self, id: Uuid) -> Option<AttachmentKey> {
        let row = &self.rows[*self.index.get(&id)?];
        if !row.confirmed() || row.encrypted.is_some() || row.service.is_some() {
            return None;
        }
        super::attachments::quote_image_key(id, &row.media)
    }

    /// Заново измеряет цитаты, в которых исчезло место недоступной миниатюры.
    pub(super) fn invalidate_quotes_of(&self, source: Uuid) {
        for row in self.rows.iter() {
            if row.body.parts.iter().any(
                |part| matches!(part, BodyPart::Quote { id, fragment: None, .. } if *id == source),
            ) {
                self.invalidate_row_height(row.id);
            }
        }
    }

    /// Проверяет, есть ли у карточки показанная строка, куда можно вернуть фокус.
    pub(super) fn has_visible_attachment(&self, key: AttachmentKey) -> bool {
        self.has_attachment(key) && self.has_visible_message(key.message)
    }

    /// Берёт правый край показанной строки для клавиатурного меню.
    pub(super) fn message_menu_anchor(&self, id: Uuid) -> Option<Point<Pixels>> {
        let bounds = self.painted.borrow().get(&id).copied()?;
        bounds
            .intersects(&self.list.viewport_bounds())
            .then(|| point(bounds.right(), bounds.center().y))
    }

    /// Проверяет, осталась ли строка видимой после закрытия защищённого просмотра.
    pub(super) fn has_visible_message(&self, id: Uuid) -> bool {
        if self
            .index
            .get(&id)
            .and_then(|&index| service_rows::group_at(&self.service_groups.layout, index))
            .is_some_and(|group| !group.expanded())
        {
            return false;
        }
        self.painted
            .borrow()
            .get(&id)
            .is_some_and(|bounds| bounds.intersects(&self.list.viewport_bounds()))
    }

    /// Обновляет отметку без пересоздания тела строки и её загрузчиков.
    pub(super) fn set_message_star(&mut self, id: Uuid, starred: bool) {
        if let Some(message) = self.sent.iter_mut().find(|message| message.id == id) {
            message.starred = Some(starred);
        }
        let Some(&index) = self.index.get(&id) else {
            return;
        };
        let row = &self.rows[index];
        if row.confirmed() && row.starred != starred {
            Rc::make_mut(&mut self.rows)[index].starred = starred;
            self.invalidate_row_height(id);
        }
    }

    /// Считывает состояние значка из текущей строки viewport, которую использует отрисовка.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_message_starred(&self, id: Uuid) -> Option<bool> {
        let row = &self.rows[*self.index.get(&id)?];
        row.confirmed().then_some(row.starred)
    }

    /// Просит GPUI заново измерить строку, сохраняя текущий индекс и смещение внутри него.
    pub(super) fn invalidate_row_height(&self, id: Uuid) {
        if let Some(&index) = self.index.get(&id) {
            let position = self.list.logical_scroll_top();
            if let Some(group) = service_rows::group_at(&self.service_groups.layout, index)
                && group.range.start != index
            {
                let start = group.range.start;
                self.list.splice(start..start + 1, 1);
            }
            self.list.splice(index..index + 1, 1);
            self.list.scroll_to(position);
        }
    }

    /// Перемеряет цитаты после переключения режима, сохраняя позицию списка или хвост.
    fn sync_quote_layout(&mut self, full: bool) {
        if self.show_full_quote_text == full {
            return;
        }
        self.show_full_quote_text = full;
        let tail = self.at_tail();
        for row in self.rows.iter() {
            if row.encrypted.is_some() || row.body.quote_sources().next().is_some() {
                self.invalidate_row_height(row.id);
            }
        }
        if tail {
            self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            });
        }
    }

    /// Закрывает устаревшие фрагменты до нового подтверждённого окна.
    pub(super) fn invalidate_fragment_row(&self, id: Uuid, cx: &mut gpui::Context<Conversation>) {
        if self
            .index
            .get(&id)
            .is_some_and(|&index| self.rows[index].body.has_fragments)
        {
            self.fragment_views.invalidate_row(id, cx);
            self.invalidate_row_height(id);
        }
    }

    /// Берёт разбивку текста из последнего кадра, когда человек остановился внутри сообщения.
    fn reflow_reading(&self, scroll: ListOffset) -> Option<ReadingLine> {
        if !self.paint_matches(scroll) {
            return None;
        }
        let row = self.rows.get(scroll.item_ix)?;
        let layout = self.painted_text.borrow().get(&row.id)?.clone();
        ReadingLine::at_top(layout, self.list.viewport_bounds().top())
    }

    /// Показывает локальные строки с управляемым содержимым отдельных баблов.
    pub(super) fn render_standalone(
        &mut self,
        palette: Palette,
        peer: String,
        accessory: impl Fn(Uuid) -> Option<AnyElement> + 'static,
    ) -> impl IntoElement {
        self.render_rows(
            palette,
            Some(peer),
            HistoryControls::default(),
            HashMap::new(),
            None,
            accessory,
        )
    }

    /// Рисует список и пишет фактическую координату опоры, когда GPUI дойдёт до её строки.
    pub(super) fn render(
        &mut self,
        palette: Palette,
        peer: Option<String>,
        controls: HistoryControls,
        images: HashMap<Uuid, ImageSource>,
        cards: Option<Cards>,
    ) -> impl IntoElement {
        self.render_rows(palette, peer, controls, images, cards, |_| None)
    }

    /// Собирает один виртуальный список для рабочего чата и окна стенда.
    fn render_rows(
        &mut self,
        palette: Palette,
        peer: Option<String>,
        controls: HistoryControls,
        images: HashMap<Uuid, ImageSource>,
        cards: Option<Cards>,
        accessory: impl Fn(Uuid) -> Option<AnyElement> + 'static,
    ) -> impl IntoElement {
        self.sync_quote_layout(controls.show_full_quote_text);
        let previous_width = self.list.viewport_bounds().size.width;
        let previous_scroll = self.list.logical_scroll_top();
        let following_tail = self.at_tail();
        let reading = (!following_tail)
            .then(|| self.reflow_reading(previous_scroll))
            .flatten();
        let selection_layout = controls.selection.is_some();
        let selection_layout_changed = self.selection_layout != selection_layout;
        self.selection_layout = selection_layout;
        if selection_layout_changed {
            // Сужение пузырей может перенести текст и изменить высоту строк вне экрана.
            let count = self.rows.len();
            self.list.splice(0..count, count);
            self.list.scroll_to(if following_tail {
                ListOffset {
                    item_ix: count,
                    offset_in_item: px(0.),
                }
            } else {
                previous_scroll
            });
        }
        let reflow_anchor = self.reflow_anchor.clone();
        let edit_anchor = self.edit_anchor.take();
        let marked_message = self.marked_message.map(|mark| mark.id);
        let message_center = self.message_center.clone();
        let memoize =
            controls.conversation.is_some() && !selection_layout && self.has_encrypted_rows();
        let ordinary_views = self.ordinary_views.clone();
        ordinary_views
            .borrow_mut()
            .retain(|id| memoize && self.index.contains_key(&id));
        self.painted.borrow_mut().clear();
        self.painted_text.borrow_mut().clear();
        self.painted_offset.set(None);
        self.paint_revision = self.paint_revision.wrapping_add(1);
        let rows = self.rows.clone();
        let row_index = self.index.clone();
        let painted = self.painted.clone();
        let painted_text = self.painted_text.clone();
        let painted_offset = self.painted_offset.clone();
        let measurement = Rc::new(RefCell::new(self.measure.take()));
        let list_state = self.list.clone();
        let locale = controls.locale;
        let controls = Rc::new(controls);
        let peer = peer.map(PeerLabel::from);
        let images = Rc::new(images);
        let service_groups = self.service_groups.layout.clone();
        let service_focus = self.service_focus.clone();
        let current_width = Rc::new(Cell::new(previous_width));
        let message = {
            let peer = peer.clone();
            let controls = controls.clone();
            let images = images.clone();
            let fragments = self.fragment_views.clone();
            let service_groups = service_groups.clone();
            Rc::new(move |row: &Row, window: &mut Window, app: &mut App| {
                let group = row_index
                    .get(&row.id)
                    .and_then(|&index| service_rows::group_at(&service_groups, index));
                let summary = group
                    .filter(|group| rows[group.range.start].id == row.id)
                    .map(|group| {
                        service_rows::summary(
                            row.id,
                            group,
                            &rows[group.range.clone()],
                            palette,
                            &controls,
                        )
                    });
                if group.is_some_and(|group| !group.expanded()) {
                    return (div().w_full().py_1().children(summary), None);
                }
                let photo = row.avatar_author().and_then(|id| images.get(&id).cloned());
                let reaction_avatars = row.reaction_avatars(&controls, &images);
                let (body, layout) = message_row(
                    row,
                    palette,
                    window,
                    peer.as_ref(),
                    (&rows, &row_index),
                    &controls,
                    photo,
                    RowBodyExtras {
                        media: cards.as_ref(),
                        accessory: accessory(row.id),
                        fragments: Some(&fragments),
                        reaction_avatars: &reaction_avatars,
                        avatar_images: &images,
                        app: Some(app),
                    },
                );
                let Some(summary) = summary else {
                    return (body, layout);
                };
                (
                    div()
                        .w_full()
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(summary)
                        .child(body),
                    None,
                )
            })
        };
        let measured_line = Rc::new(Cell::new(None::<(Uuid, Uuid, LineTarget)>));
        let correction = {
            let list = list_state.clone();
            let rows = self.rows.clone();
            let index = self.index.clone();
            let service_groups = service_groups.clone();
            let message = message.clone();
            let measured_line = measured_line.clone();
            let current_width = current_width.clone();
            let conversation = controls.conversation.clone();
            canvas(
                move |bounds, window, app| {
                    current_width.set(bounds.size.width);
                    if bounds.size.height > BOTTOM_PADDING && bounds.size.width > px(0.)
                        && let Some(center) = message_center.take()
                        && let Some(&target) = index.get(&center.id)
                    {
                        let available = size(
                            AvailableSpace::Definite(bounds.size.width),
                            AvailableSpace::MinContent,
                        );
                        let offset = centered_offset(&rows, target, bounds.size.height, |index| {
                            if service_rows::group_at(&service_groups, index)
                                .is_some_and(|group| !group.expanded() && group.range.start != index)
                            {
                                return px(0.);
                            }
                            let row = &rows[index];
                            let (element, _) = message(row, window, app);
                            row_container(row, palette, locale)
                                .child(message_row_content().child(message_selection_slot(selection_layout).child(element)))
                                .into_any_element()
                                .layout_as_root(available, window, app)
                                .height
                        });
                        list.scroll_to(offset);
                        log::debug!(
                            "gpui_history op_id={} event=message_centered anchor_uuid={} item_ix={} offset_px={}",
                            center.op_id, center.id, offset.item_ix, f32::from(offset.offset_in_item)
                        );
                        if let Some(conversation) = conversation.clone() {
                            app.defer(move |app| {
                                let _ = conversation.update(app, |view, cx| {
                                    view.start_message_mark_timer(center.op_id, cx);
                                });
                            });
                        }
                        return;
                    }
                    let scroll = list.logical_scroll_top();
                    let row = rows.get(scroll.item_ix);
                    let retained = reflow_anchor.get().filter(|anchor| {
                        same_offset(scroll, anchor.scroll)
                            && row.is_some_and(|row| row.id == anchor.id)
                    });
                    reflow_anchor.set(retained);
                    let Some(row) = row else { return };
                    let resized = bounds.size.width != previous_width || selection_layout_changed;
                    let edit = edit_anchor.filter(|edit| row.id == edit.id && same_offset(scroll, edit.scroll));
                    let (op_id, retained_target, source) = if let Some(edit) = &edit {
                        (edit.op_id, None, Some(&edit.source))
                    } else if resized && !following_tail && same_offset(scroll, previous_scroll) {
                        (Uuid::new_v4(), retained.map(|anchor| anchor.target), reading.as_ref())
                    } else {
                        return;
                    };
                    let measured = if retained_target.is_some() || source.is_some() {
                        measure_line(bounds.size.width, window, app, |text| {
                            // Пробелы и Markdown могут менять байты между исходным и видимым текстом.
                            retained_target.or_else(|| source?.target(&text.body()))
                        }, |window, app| {
                            let (message, text) = message(row, window, app);
                            (row_container(row, palette, locale)
                                .child(message_row_content().child(message_selection_slot(selection_layout).child(message))), text)
                        })
                    } else {
                        None
                    };
                    let offset_in_item = match measured {
                        Some((target, offset)) => {
                            measured_line.set(Some((row.id, op_id, target)));
                            offset
                        }
                        None if edit.is_some() => row.inset(),
                        None => return,
                    };
                    list.scroll_to(ListOffset { item_ix: scroll.item_ix, offset_in_item });
                    if resized && let Some((target, _)) = measured {
                        reflow_anchor.set(Some(ReflowAnchor {
                            id: row.id,
                            scroll: list.logical_scroll_top(),
                            target,
                        }));
                    }
                    log::debug!(
                        "gpui_history op_id={op_id} event=text_anchor_positioned anchor_uuid={} old_offset_px={} new_offset_px={} width_before_px={} width_after_px={}",
                        row.id, f32::from(scroll.offset_in_item), f32::from(offset_in_item),
                        f32::from(previous_width), f32::from(bounds.size.width)
                    );
                },
                |_, (), _, _| (),
            )
            .absolute()
            .inset_0()
        };
        let auto_collapse = self.track_service_collapse(controls.clone());
        let rows = self.rows.clone();
        let items = list(self.list.clone(), move |index, window, app| {
            let row = &rows[index];
            let id = row.id;
            let group = service_rows::group_at(&service_groups, index);
            if group.is_some_and(|group| !group.expanded() && group.range.start != index) {
                // UUID остаётся индексируемым. Свёрнутое тело и его кнопки совсем не монтируются.
                return div().h(px(0.)).into_any_element();
            }
            let focus = group.map(|_| {
                service_focus.borrow_mut().entry(id).or_insert_with(|| app.focus_handle()).clone()
            });
            let painted = painted.clone();
            let painted_text = painted_text.clone();
            let painted_offset = painted_offset.clone();
            let measurement = measurement.clone();
            let measured_line = measured_line.clone();
            let list_state = list_state.clone();
            let floating_avatar = (!row.own && row.service.is_none() && call_invitation(row, &controls).is_none()).then(|| {
                let mut avatar = Avatar::from_initials(
                    row.author_profile(peer.as_ref(), &controls).map(|person| person.initials.clone()).unwrap_or_default(),
                );
                avatar.image = row.avatar_author().and_then(|id| images.get(&id).cloned());
                FloatingAvatar { id, avatar, palette, ends_group: row.ends_group }
            });
            let (message, text_layout) = if memoize && row.plain_text {
                let photo = row.avatar_author().and_then(|id| images.get(&id).cloned());
                let bubble = ordinary_views.borrow_mut().bubble(BubbleInput {
                    row, palette, peer: peer.as_ref(), photo,
                    reaction_avatars: row.reaction_avatars(&controls, &images),
                    controls: controls.clone(), width: current_width.clone(),
                }, app);
                (bubble.element, RenderedText::Cached(bubble.layout))
            } else {
                let (message, layout) = message(row, window, app);
                (message.into_any_element(), RenderedText::Fresh(layout))
            };
            let message = message_selection_slot(selection_layout).relative().when(marked_message == Some(id), |row| {
                    row.rounded_md()
                        .bg(palette.accent.opacity(0.18))
                        .debug_selector(move || format!("history-message-mark-{id}"))
                }).child(message).children(
                    controls.read_motion.filter(|_| controls.pending_reads.contains(&id))
                        .map(|motion| read_pending_mark(id, palette, motion)),
                ).child(canvas(|_, _, _| (), move |bounds, (), _, _| {
                    painted.borrow_mut().insert(id, bounds);
                    if let Some(layout) = text_layout.layout() {
                        if let Some((_, op_id, target)) = measured_line.get().filter(|(anchor, _, _)| *anchor == id)
                            && let Some(point) = layout.layout.position_for_index(target.byte)
                        {
                            let y_after = point.y - list_state.viewport_bounds().top();
                            log::debug!("gpui_history op_id={op_id} event=text_anchor_measured anchor_uuid={id} y_before_px={} y_after_px={} delta_px={}",
                                f32::from(target.y), f32::from(y_after), f32::from(y_after - target.y));
                        }
                        painted_text.borrow_mut().insert(id, layout);
                    }
                    painted_offset.set(Some(list_state.logical_scroll_top()));
                    let mut measurement = measurement.borrow_mut();
                    if measurement.as_ref().is_some_and(|m| m.anchor.id == id)
                        && let Some(m) = measurement.take()
                    {
                        let y_after = bounds.top() - list_state.viewport_bounds().top();
                        log::debug!("gpui_history op_id={} event=anchor_measured anchor_uuid={id} y_before_px={} y_after_px={} target_inset_px={} observed_inset_px={} delta_px={}",
                            m.op_id, f32::from(m.anchor.y), f32::from(y_after), f32::from(-m.anchor.y), f32::from(-y_after), f32::from(y_after - m.anchor.y));
                    }
                }).absolute().inset_0());
            let content = message_row_content().children(floating_avatar);
            let content = match controls.selection.as_ref().filter(|_| row.selectable()) {
                Some(selection) => {
                    let checkbox = div().absolute().left(px(47.)).bottom(px(2.))
                        .child(selection.checkbox(id, selection.checked(id), palette, app));
                    selection.clickable_row(content.child(message.child(checkbox)), id, palette)
                        .into_any_element()
                }
                None => content.child(message).into_any_element(),
            };
            row_container(row, palette, locale)
                .when_some(focus, |row, focus| row.track_focus(&focus))
                .child(content)
                .into_any_element()
        }).flex_1().min_h_0().w_full().pb(BOTTOM_PADDING);
        // GPUI подготавливает детей по порядку. Сначала измеряем и выставляем опору,
        // затем сам список строит видимую область для уже исправленного смещения.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(correction)
            .child(items)
            .children(auto_collapse)
    }

    /// После кадра сворачивает нейтральные автоматические группы целиком выше окна.
    fn track_service_collapse(&self, controls: Rc<HistoryControls>) -> Option<impl IntoElement> {
        if !self.service_groups.confirmed_tail() {
            return None;
        }
        let target = controls.conversation.clone()?;
        let last_message = self
            .rows
            .iter()
            .rposition(|row| row.confirmed() && row.service.is_none())?;
        let candidates: Vec<_> = self
            .service_groups
            .layout
            .iter()
            .filter(|group| group.automatic() && group.range.end <= last_message)
            .filter(|group| {
                service_rows::status(&self.rows[group.range.clone()], &controls).is_none()
            })
            .map(|group| group.range.clone())
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let rows = self.rows.clone();
        let layout = self.service_groups.layout.clone();
        let list = self.list.clone();
        let index = self.index.clone();
        let painted = self.painted.clone();
        let focus = self.service_focus.clone();
        Some(
            canvas(
                |_, _, _| (),
                move |_, (), window, app| {
                    let viewport = list.viewport_bounds();
                    let first = painted
                        .borrow()
                        .iter()
                        .filter(|(_, bounds)| bounds.intersects(&viewport))
                        .filter_map(|(id, _)| index.get(id).copied())
                        .min();
                    let Some(first) = first else {
                        return;
                    };
                    let hidden: Vec<_> = candidates
                        .iter()
                        .filter(|range| range.end <= first)
                        .filter(|range| {
                            rows[range.start..range.end].iter().all(|row| {
                                !focus
                                    .borrow()
                                    .get(&row.id)
                                    .is_some_and(|handle| handle.contains_focused(window, app))
                            })
                        })
                        .map(|range| rows[range.start].id)
                        .collect();
                    if hidden.is_empty() {
                        return;
                    }
                    let (layout, rows, target) = (layout.clone(), rows.clone(), target.clone());
                    app.defer(move |app| {
                        let _ = target.update(app, |view, cx| {
                            if !Rc::ptr_eq(&view.viewport.rows, &rows)
                                || !Rc::ptr_eq(&view.viewport.service_groups.layout, &layout)
                            {
                                return;
                            }
                            let mut changed = false;
                            for id in hidden {
                                changed |= view.viewport.change_service_group(id, false, false);
                            }
                            if changed {
                                cx.notify();
                            }
                        });
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    /// После отрисовки истории передаёт только видимые подтверждённые строки текущего кадра.
    pub(super) fn track_read_frame(
        &self,
        conversation: WeakEntity<Conversation>,
    ) -> impl IntoElement {
        let revision = self.paint_revision;
        let rows = self.rows.clone();
        let index = self.index.clone();
        let painted = self.painted.clone();
        let list = self.list.clone();
        let service_groups = self.service_groups.layout.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, app| {
                if !window.is_window_active() {
                    return;
                }
                let viewport = list.viewport_bounds();
                let offset = list.logical_scroll_top();
                let mut visible = painted
                    .borrow()
                    .iter()
                    .filter_map(|(id, bounds)| {
                        let &index = index.get(id)?;
                        if !bounds.intersects(&viewport) || !rows[index].confirmed() {
                            return None;
                        }
                        Some(
                            service_rows::group_at(&service_groups, index)
                                .filter(|group| !group.expanded())
                                .map_or(index..index + 1, |group| group.range.clone()),
                        )
                    })
                    .flatten()
                    .map(|index| (index, rows[index].id))
                    .collect::<Vec<_>>();
                if visible.is_empty() {
                    return;
                }
                visible.sort_unstable_by_key(|&(index, _)| index);
                let handle = window.window_handle();
                app.defer(move |app| {
                    let _ = handle.update(app, |_, window, app| {
                        if window.is_window_active() {
                            let _ = conversation.update(app, |view, cx| {
                                if view.viewport.paint_revision == revision
                                    && Rc::ptr_eq(&view.viewport.rows, &rows)
                                    && Rc::ptr_eq(
                                        &view.viewport.service_groups.layout,
                                        &service_groups,
                                    )
                                    && view.viewport.paint_matches(offset)
                                    && same_offset(view.viewport.list.logical_scroll_top(), offset)
                                    && view.viewport.list.viewport_bounds() == viewport
                                {
                                    view.observe_read_frame(visible, cx);
                                }
                            });
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// Считает сборки обычного бабла средствами GPUI во время теста обновления ключа.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_bubble_renders(&self, id: Uuid, cx: &App) -> Option<usize> {
        self.ordinary_views.borrow().renders(id, cx)
    }

    /// Возвращает строки, для которых список строит разделитель непрочитанного.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_unread_markers(&self) -> Vec<Uuid> {
        self.rows
            .iter()
            .filter(|row| row.unread_marker)
            .map(|row| row.id)
            .collect()
    }

    /// Считывает идентичность подготовленного тела, чтобы проверить повторное использование на сдвиге.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_body_identity(&self, id: Uuid) -> Option<usize> {
        Some(Rc::as_ptr(&self.rows.get(*self.index.get(&id)?)?.body) as usize)
    }

    /// Проверяет состояние доступности по видимой модели, не читая сам текст.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_encryption_state(&self, id: Uuid) -> Option<&'static str> {
        match self.rows.get(*self.index.get(&id)?)?.encrypted.as_ref()? {
            EncryptedPresentation::Ready(text) if text.with_current(|| ()).is_some() => {
                Some("readable")
            }
            EncryptedPresentation::Failed => Some("failed"),
            _ => Some("locked"),
        }
    }

    /// После отрисовки строк собирает аватары тех групп, что действительно пересекли область списка.
    pub(super) fn track_visible_avatars(
        &self,
        conversation: WeakEntity<Conversation>,
        previous: &[Uuid],
        reactions: Option<ReactionControls>,
        polls: Option<PollControls>,
    ) -> impl IntoElement {
        let rows = self.rows.clone();
        let index = self.index.clone();
        let painted = self.painted.clone();
        let list_state = self.list.clone();
        let previous = previous.to_vec();
        canvas(
            |_, _, _| (),
            move |_, (), _, app| {
                let users = visible_avatar_users(
                    &rows,
                    &index,
                    &painted.borrow(),
                    list_state.viewport_bounds(),
                    reactions.as_ref(),
                    polls.as_ref(),
                );
                if users == previous {
                    return;
                }
                // Пока кадр рисовался, история могла получить другой снимок. Применяем только текущий.
                app.defer(move |app| {
                    let _ = conversation.update(app, |view, cx| {
                        if Rc::ptr_eq(&view.viewport.rows, &rows) {
                            view.update_history_avatars(users, cx);
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// Возвращает координату реально показанной строки для теста геометрии.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn y(&self, id: Uuid) -> Option<f32> {
        self.tested_bounds(id)
            .map(|bounds| f32::from(bounds.top() - self.list.viewport_bounds().top()))
    }

    /// Возвращает фактические размеры строки, полученные при последней отрисовке.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_bounds(&self, id: Uuid) -> Option<Bounds<Pixels>> {
        self.painted.borrow().get(&id).copied()
    }

    /// Возвращает координату строки текста в окне для проверки первого кадра.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_text_y(&self, id: Uuid, byte: usize) -> Option<Pixels> {
        self.tested_text_layout(id)?
            .position_for_index(byte)
            .map(|point| point.y)
    }

    /// Даёт фактические переносы текста из кадра для проверки фрагмента внутри строки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_text_layout(&self, id: Uuid) -> Option<gpui::TextLayout> {
        Some(self.painted_text.borrow().get(&id)?.layout.clone())
    }

    /// Возвращает опору чтения после показанного кадра для проверки вставки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_reading_anchor(&self) -> Option<(Uuid, f32)> {
        self.anchor(&self.index)
            .map(|row| (row.id, f32::from(row.y)))
    }

    /// Возвращает авторов видимых групп для проверки виртуализации.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_visible_avatars(&self) -> Vec<Uuid> {
        visible_avatar_users(
            &self.rows,
            &self.index,
            &self.painted.borrow(),
            self.list.viewport_bounds(),
            None,
            None,
        )
    }
}

/// Разметка обычного текста приходит из нового прохода либо из переиспользованного вида.
enum RenderedText {
    Fresh(Option<BubbleTextLayout>), // Простая строка без кеша или только что измеренная сложная строка.
    Cached(Rc<RefCell<Option<BubbleTextLayout>>>), // Разметка постоянного GPUI-вида.
}

impl RenderedText {
    /// Берёт фактическую геометрию, когда GPUI уже выполнил подготовку кадра.
    fn layout(self) -> Option<BubbleTextLayout> {
        match self {
            Self::Fresh(layout) => layout,
            Self::Cached(layout) => layout.borrow().clone(),
        }
    }
}

/// Выбирает действительную первую строку, оставляя место до центра для её соседей.
fn centered_offset(
    rows: &[Row],
    target: usize,
    height: Pixels,
    mut measure: impl FnMut(usize) -> Pixels,
) -> ListOffset {
    let inset = rows[target].inset();
    let bubble = measure(target) - inset;
    let centered_y = ((height - BOTTOM_PADDING - bubble) / 2.).max(px(0.));
    let mut item_ix = target;
    let mut offset = inset - centered_y;
    // Отрицательное смещение первой строки оставило бы пустоту перед ней в GPUI.
    while item_ix > 0 && offset < px(0.) {
        item_ix -= 1;
        offset += measure(item_ix);
    }
    ListOffset {
        item_ix,
        offset_in_item: offset.max(px(0.)),
    }
}

/// Отбирает людей по действительно видимым строкам, исключая запас за границами окна.
fn visible_avatar_users(
    rows: &[Row],
    index: &HashMap<Uuid, usize>,
    painted: &HashMap<Uuid, Bounds<Pixels>>,
    viewport: Bounds<Pixels>,
    reactions: Option<&ReactionControls>,
    polls: Option<&PollControls>,
) -> Vec<Uuid> {
    if viewport.size.height <= px(0.) || viewport.size.width <= px(0.) {
        return Vec::new();
    }
    let mut users = Vec::new();
    for (id, bounds) in painted {
        if !bounds.intersects(&viewport) {
            continue;
        }
        let Some(row) = index.get(id).and_then(|&index| rows.get(index)) else {
            continue;
        };
        users.extend(row.avatar_author());
        if let Some((controls, payload)) = polls
            .zip(row.poll.as_ref())
            .filter(|_| row.confirmed() && row.poll_native)
        {
            for question in payload
                .get("questions")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                let question_id = question.get("uuid").and_then(serde_json::Value::as_str);
                for option in question
                    .get("options")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let option_id = option.get("uuid").and_then(serde_json::Value::as_str);
                    if let Some(result) = question_id
                        .zip(option_id)
                        .and_then(|(question, option)| poll_option_key(question, option))
                        .and_then(|option| controls.inspect(row.id, payload, option))
                    {
                        users.extend(
                            result
                                .preview
                                .into_iter()
                                .take(crate::gpui_client::ui::poll::MAX_VOTER_AVATARS),
                        );
                    }
                }
            }
        }
        if let Some(reactions) = reactions.filter(|_| row.reactions_readable()) {
            users.extend(reaction_participants(reactions.groups(*id)));
        }
    }
    users.sort_unstable();
    users.dedup();
    users
}

/// Сверяет индекс и смещение, чтобы не потерять новый жест между кадрами.
fn same_offset(a: ListOffset, b: ListOffset) -> bool {
    a.item_ix == b.item_ix && a.offset_in_item == b.offset_in_item
}

/// Размещает вертикальные отступы и разделители перед содержимым строки.
fn row_container(row: &Row, palette: Palette, locale: Language) -> Div {
    div()
        .relative()
        .w_full()
        .pt(row.inset())
        .children(
            row.date
                .filter(|_| row.starts_day)
                .map(|date| date_separator(palette, date, row.id, locale)),
        )
        .children(
            row.unread_marker
                .then(|| unread_separator(row, palette, locale)),
        )
}

/// Оставляет боковые отступы внутри области наведения и клика.
fn message_row_content() -> Div {
    div().w_full().px_3()
}

/// Оставляет один и тот же отступ перед содержимым при показе и измерении строки.
fn message_selection_slot(active: bool) -> Div {
    div()
        .w_full()
        .when(active, |slot| slot.pl(MESSAGE_SELECTION_RAIL))
}

/// Рисует границу непрочитанного, оставляя сообщение адресуемой строкой списка.
fn unread_separator(row: &Row, palette: Palette, locale: Language) -> Div {
    let id = row.id;
    div()
        .absolute()
        .top(if row.starts_day { DATE_SPACE } else { px(0.) })
        .left_3()
        .right_3()
        .h(UNREAD_SPACE)
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_1().h(px(1.)).bg(palette.accent.opacity(0.35)))
        .child(label(
            palette,
            TextRole::Caption,
            locale.tr("desktop.conversation.history.unreadMessages"),
        ))
        .child(div().flex_1().h(px(1.)).bg(palette.accent.opacity(0.35)))
        .debug_selector(move || format!("history-unread-{id}"))
}

/// Подсвечивает текущую отметку одним импульсом и затем оставляет слабый цвет фона.
fn read_pending_mark(id: Uuid, palette: Palette, motion: Motion) -> AnyElement {
    motion.animate(
        div()
            .absolute()
            .inset_0()
            .rounded_md()
            .debug_selector(move || format!("history-read-pending-{id}")),
        SharedString::from(format!("read-pending-{id}")),
        1.,
        || Animation::new(std::time::Duration::from_millis(650)).with_easing(ease_in_out),
        move |mark, progress| {
            let opacity = 0.06 + (std::f32::consts::PI * progress).sin() * 0.08;
            mark.bg(palette.accent.opacity(opacity))
        },
    )
}

/// Рисует дату перед первым сообщением дня, не добавляя отдельный адрес в список.
fn date_separator(palette: Palette, date: CalendarDate, id: Uuid, locale: Language) -> Div {
    let caption = locale.tr_with(
        "desktop.conversation.history.date",
        &[
            ("year", &format!("{:04}", date.year)),
            ("month", &format!("{:02}", date.month)),
            ("day", &format!("{:02}", date.day)),
        ],
    );
    div()
        .absolute()
        .top_2()
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            label(palette, TextRole::Caption, caption)
                .px_3()
                .py_0p5()
                .rounded_full()
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .debug_selector(move || format!("history-date-{id}")),
        )
}

/// Передаёт дополнительные элементы содержимого при отрисовке одного бабла.
struct RowBodyExtras<'a> {
    media: Option<&'a Cards>,             // Карточки вложений рабочего чата.
    accessory: Option<AnyElement>, // Управляемый блок, который появляется внутри бабла на стенде.
    fragments: Option<&'a FragmentViews>, // Кэш спойлеров этого списка.
    avatar_images: &'a HashMap<Uuid, ImageSource>, // Загруженные аватары видимой истории.
    reaction_avatars: &'a ReactionAvatars, // Готовые изображения для групп этой строки.
    app: Option<&'a mut App>,      // Контекст для создания элементов видимой строки.
}

/// Собирает точный адрес варианта из строки истории.
fn poll_option_key(
    question: &str,
    option: &str,
) -> Option<workspace_core::messenger::message_actions::PollOption> {
    Some(workspace_core::messenger::message_actions::PollOption {
        question_id: question.parse().ok()?,
        option_id: option.parse().ok()?,
    })
}

/// Рисует сообщение с общим пузырём и оставляет место аватару в группе собеседника.
fn message_row(
    row: &Row,
    palette: Palette,
    window: &Window,
    peer: Option<&PeerLabel>,
    history: (&[Row], &HashMap<Uuid, usize>),
    controls: &HistoryControls,
    _photo: Option<ImageSource>,
    mut extras: RowBodyExtras<'_>,
) -> (Div, Option<BubbleTextLayout>) {
    let id = row.id;
    if let Some(service) = &row.service {
        return (
            div()
                .w_full()
                .child(key_service_row(
                    row, service, palette, peer, history, controls,
                ))
                .debug_selector(move || format!("history-message-{id}")),
            None,
        );
    }
    if let Some(poll) = &row.poll {
        use super::super::ui::poll::{
            MAX_VOTER_AVATARS, PollAction, PollBubble, PollOption, PollQuestion, PollResult,
        };
        let state = poll.get("_poll_state");
        let closed = message_poll::closed(poll, message_poll::now_utc());
        let voting = controls.polls.as_ref().filter(|_| row.confirmed());
        let can_vote =
            voting.is_some_and(|controls| controls.can_vote) && message_poll::supports_vote(poll);
        let show_all_results = closed
            || poll
                .get("results_visibility")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("always")
                == "always";
        let questions: Vec<_> = poll
            .get("questions")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|question| {
                let id = question.get("uuid")?.as_str()?;
                let text = question.get("text")?.as_str()?;
                let own = message_poll::my_options(poll, id);
                let feedback = id
                    .parse()
                    .ok()
                    .and_then(|question| voting?.feedback(row.id, question));
                let show_results = show_all_results || !own.is_empty();
                let enabled = message_poll::can_change_vote(poll, own);
                let question_state = state
                    .and_then(|state| state.get("questions"))
                    .and_then(serde_json::Value::as_array)
                    .and_then(|states| {
                        states.iter().find(|candidate| {
                            candidate
                                .get("question_uuid")
                                .and_then(serde_json::Value::as_str)
                                == Some(id)
                        })
                    });
                let participants = show_results
                    .then(|| {
                        question_state
                            .and_then(|state| state.get("voter_count"))
                            .and_then(serde_json::Value::as_u64)
                    })
                    .flatten();
                let options = question
                    .get("options")?
                    .as_array()?
                    .iter()
                    .filter_map(|option| {
                        let option_id = option.get("uuid")?.as_str()?;
                        let inspection = poll_option_key(id, option_id).and_then(|option| {
                            voting
                                .filter(|_| row.poll_native)?
                                .inspect(row.id, poll, option)
                        });
                        Some(PollOption {
                            id: option_id.to_owned().into(),
                            text: option.get("text")?.as_str()?.to_owned().into(),
                            selected: own.iter().any(|vote| vote.as_str() == Some(option_id)),
                            correctness: None,
                            enabled,
                            result: show_results
                                .then(|| {
                                    question_state
                                        .and_then(|state| state.get("option_counts"))
                                        .and_then(|counts| counts.get(option_id))
                                        .and_then(serde_json::Value::as_u64)
                                        .map(|votes| PollResult {
                                            votes,
                                            percent: participants
                                                .filter(|count| *count > 0)
                                                .map_or(0, |count| {
                                                    let count = u128::from(count);
                                                    ((u128::from(votes) * 100 + count / 2) / count)
                                                        .min(100)
                                                        as u8
                                                }),
                                        })
                                })
                                .flatten(),
                            view_voters: inspection.as_ref().is_some_and(|result| result.count > 0),
                            voters: inspection
                                .into_iter()
                                .flat_map(|result| result.preview)
                                .take(MAX_VOTER_AVATARS)
                                .map(|id| {
                                    let mut avatar = crate::gpui_client::ui::Avatar::from_initials(
                                        controls
                                            .people
                                            .get(&id)
                                            .map_or_else(SharedString::default, |person| {
                                                person.initials.clone()
                                            }),
                                    );
                                    avatar.image = extras.avatar_images.get(&id).cloned();
                                    avatar
                                })
                                .collect(),
                        })
                    })
                    .collect();
                Some(PollQuestion {
                    id: id.to_owned().into(),
                    text: text.to_owned().into(),
                    participants,
                    pending: matches!(
                        feedback,
                        Some(VoteFeedback::Sending { .. } | VoteFeedback::Reading { .. })
                    ),
                    error: None,
                    correct_answer: None,
                    reserve_correct_answer: false,
                    add_option: None,
                    options,
                })
            })
            .collect();
        let author = row.author_profile(peer, controls).map_or_else(
            || controls.locale.tr("desktop.messenger.participant").into(),
            |peer| peer.name.clone(),
        );
        let message = MessageBubble {
            author: (!row.own && row.starts_group).then_some(author),
            body: SharedString::default(),
            time: row.time.caption(controls.locale),
            own: row.own,
            delivery: row.delivery,
        };
        let show_summary = show_all_results
            || (!questions.is_empty()
                && questions
                    .iter()
                    .all(|question| question.options.iter().any(|option| option.selected)));
        let vote_error = questions.iter().any(|question| {
            matches!(
                question
                    .id
                    .parse()
                    .ok()
                    .and_then(|question| voting?.feedback(id, question)),
                Some(VoteFeedback::Failed(_))
            )
        });
        let voting = voting.cloned();
        let revision = message_poll::revision(poll);
        let bubble = PollBubble {
            id: row.id.to_string().into(),
            anonymous: poll
                .get("is_anonymous")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            multiple_answers: poll
                .get("multiple_answers")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            closed,
            read_only: false,
            can_vote,
            participants: show_summary
                .then(|| {
                    state
                        .and_then(|state| state.get("voter_count"))
                        .and_then(serde_json::Value::as_u64)
                })
                .flatten(),
            view_votes: questions
                .iter()
                .any(|question| question.options.iter().any(|option| option.view_voters)),
            status_date: None,
            error: vote_error.then(|| controls.locale.tr("poll_bubble.vote_error").into()),
            questions,
        }
        .render(
            message,
            palette,
            controls.locale,
            false,
            move |action, window, app| {
                let Some(conversation) = &voting else { return };
                match action {
                    PollAction::Vote {
                        question,
                        option,
                        selected,
                    } => {
                        if let Some(option) = poll_option_key(&question, &option) {
                            conversation.vote(
                                id,
                                PollVote {
                                    question_id: option.question_id,
                                    option_id: option.option_id,
                                    selected,
                                },
                                revision,
                                app,
                            );
                        }
                    }
                    PollAction::Voters { question, option } => {
                        if let Some(option) = poll_option_key(&question, &option) {
                            conversation.voters(id, Some(option), window, app);
                        }
                    }
                    PollAction::Overview => conversation.voters(id, None, window, app),
                    PollAction::AddOption { .. } => {}
                }
            },
        );
        let bubble = if row.starred {
            div()
                .child(bubble)
                .child(message_star_badge(palette, controls.locale))
        } else {
            bubble
        }
        .debug_selector(move || format!("history-message-{id}"));
        let bubble = match controls.reply.as_ref().filter(|_| row.confirmed()) {
            Some(reply) => div().child(reply.row(id, bubble)),
            None => bubble,
        };
        return (bubble, None);
    }
    let author = row.author_profile(peer, controls).map_or_else(
        || controls.locale.tr("desktop.messenger.participant").into(),
        |peer| peer.name.clone(),
    );
    // Время и пояснения должны читаться и на более тёмной подложке исходящего.
    let bubble_palette = if row.own {
        Palette {
            message_time: palette.text,
            ..palette
        }
    } else {
        Palette {
            message_time: palette.text_secondary,
            accent: palette.text_secondary,
            ..palette
        }
    };
    let message_selected = controls
        .selection
        .as_ref()
        .is_some_and(|selection| selection.checked(id));
    let bubble_palette = if message_selected {
        Palette {
            message: selected_bubble_color(bubble_palette.message),
            message_own: selected_bubble_color(bubble_palette.message_own),
            ..bubble_palette
        }
    } else {
        bubble_palette
    };
    let mut bubble = MessageBubble {
        author: (!row.own && row.starts_group).then_some(author),
        body: row.body.text.clone(),
        time: row.time.caption(controls.locale),
        own: row.own,
        delivery: row.delivery,
    };
    let confirmed_message = row.confirmed();
    let reactions = row.reactions(controls);
    let chips = reactions.map_or_else(Vec::new, |reactions| {
        reaction_chips(
            id,
            reactions,
            extras.reaction_avatars,
            palette,
            controls.locale,
        )
    });
    let has_reaction_chips = !chips.is_empty();
    let metadata = (!has_reaction_chips)
        .then(|| bubble.metadata_size(bubble_palette, window))
        .flatten();
    let call_link = call_invitation(row, controls);
    let is_call_bubble = call_link.is_some();
    let protected_call = match &row.encrypted {
        Some(EncryptedPresentation::Ready(access))
            if access.with_body(|markdown| {
                controls
                    .jitsi
                    .as_deref()
                    .and_then(|settings| settings.recognize_invitation(markdown))
                    .or_else(|| JitsiSettings::recognize_public_invitation(markdown))
                    .is_some()
            }) == Some(true) =>
        {
            Some(access)
        }
        _ => None,
    };
    let confirmed = controls.reply.as_ref().filter(|_| confirmed_message);
    let reply = confirmed.filter(|_| row.encrypted.is_none() && !row.body.text.trim().is_empty());
    let protected_album = match &row.encrypted {
        Some(EncryptedPresentation::Ready(text))
            if extras.media.is_some_and(Cards::shows_protected_inline)
                && text.with_current(|| ()).is_some() =>
        {
            controls.protected.get(&id).map(|layout| (text, layout))
        }
        _ => None,
    };
    let media: Vec<_> = if let Some((_, layout)) = protected_album {
        layout.album().collect()
    } else {
        row.media
            .iter()
            .enumerate()
            .filter(|(_, reference)| {
                extras
                    .media
                    .is_some_and(|cards| cards.shows_inline(reference))
            })
            .map(|(index, reference)| (index, media_album::reference_ratio(reference)))
            .collect()
    };
    let measured_ratio = match (media.as_slice(), extras.media) {
        ([(position, None)], Some(cards)) => {
            if let Some((text, layout)) = protected_album {
                layout.album_file(*position).and_then(|(file, _)| {
                    let key = AttachmentKey {
                        message: id,
                        file,
                        position: *position,
                    };
                    cards.protected_ratio(&ProtectedAttachment::direct(key, text.clone()))
                })
            } else {
                let key = AttachmentKey {
                    message: id,
                    file: row.media[*position].file_id,
                    position: *position,
                };
                cards.inline_ratio(key)
            }
        }
        _ => None,
    };
    let (rows, index) = history;
    let mut text_layout = None;
    let mut has_terminal_text = false;
    let mut readable = protected_call.is_some();
    let mut compact_placeholder = false;
    let mut standalone_sticker = false;
    let content = if is_call_bubble || protected_call.is_some() {
        None
    } else if let Some(state) = &row.encrypted {
        let text = match state {
            EncryptedPresentation::Ready(text) if text.with_current(|| ()).is_some() => {
                readable = true;
                let separate_album = protected_album.is_some() && !media.is_empty();
                let mut has_body = true;
                has_terminal_text = controls
                    .protected
                    .get(&id)
                    .is_none_or(|layout| layout.has_terminal_text());
                let protected_tail = has_terminal_text.then_some(metadata).flatten();
                let body = if let Some(layout) = controls.protected.get(&id) {
                    has_body = !separate_album || layout.has_footer();
                    standalone_sticker = layout.is_standalone_sticker();
                    layout.render(
                        id,
                        text,
                        bubble_palette,
                        row.own,
                        extras
                            .media
                            .zip(extras.app.as_deref_mut())
                            .map(|(cards, app)| (cards, app, controls.locale)),
                        separate_album,
                        protected_tail,
                        ProtectedReferenceControls {
                            conversation: controls.conversation.as_ref(),
                            language: controls.locale,
                            names: &controls.mention_names,
                        },
                        |position, palette, own, media| {
                            let slot = QuoteSlot {
                                message: id,
                                position,
                            };
                            render_quote(
                                controls.quotes.get(&slot),
                                palette,
                                own,
                                slot,
                                media,
                                controls,
                            )
                        },
                    )
                } else {
                    let protected = ProtectedText(text.clone())
                        .into_element()
                        .with_metadata(protected_tail);
                    text_role(bubble_palette, TextRole::Body)
                        .min_w_0()
                        .max_w_full()
                        .child(protected)
                };
                has_body.then(|| body.into_any_element())
            }
            _ => None,
        };
        if readable {
            text
        } else {
            compact_placeholder = true;
            Some(encrypted_placeholder(
                id,
                matches!(state, EncryptedPresentation::Failed),
                bubble_palette,
                controls,
            ))
        }
    } else if let Some(sticker_id) = standalone_sticker_id(&row.body.text) {
        standalone_sticker = true;
        let content = match (extras.media, extras.app.as_deref_mut()) {
            (Some(cards), Some(app)) => {
                cards.render_sticker(sticker_id, id, None, controls.locale, bubble_palette, app)
            }
            _ => Cards::unavailable_sticker(sticker_id, controls.locale, bubble_palette),
        };
        Some(content)
    } else if let Some(cards) = extras.media.filter(|_| !row.media.is_empty()) {
        let caption = div().flex().flex_col().min_w_0().max_w_full().gap_1();
        let prepared = row
            .body
            .caption
            .as_ref()
            .expect("подпись для строки с медиа");
        let mut files = row
            .media
            .iter()
            .enumerate()
            .filter(|(_, reference)| !cards.shows_inline(reference))
            .peekable();
        // Время остаётся после последнего элемента, если за подписью идут карточки файлов.
        has_terminal_text = files.peek().is_none()
            && prepared.parts.last().is_some_and(|part| {
                matches!(part, BodyPart::Text { .. } | BodyPart::Inline { .. })
            });
        let caption_metadata = has_terminal_text.then_some(metadata).flatten();
        let caption = if let Some(reply) = reply.filter(|_| row.body.selectable_caption()) {
            let span_count = prepared.spans.len();
            caption.children(prepared.spans.iter().enumerate().map(|(position, span)| {
                let metadata = (position + 1 == span_count)
                    .then_some(caption_metadata)
                    .flatten();
                if let Some(inline) = &span.inline {
                    inline
                        .render(
                            InlineRender {
                                id: SharedString::from(format!(
                                    "history-inline-{id}-{}",
                                    span.range.start
                                ))
                                .into(),
                                row: id,
                                palette: bubble_palette,
                                language: controls.locale,
                                conversation: controls.conversation.as_ref(),
                                names: &controls.mention_names,
                                metadata,
                                markdown: Some((
                                    &row.body.caption.as_ref().unwrap().markdown,
                                    span.range.clone(),
                                )),
                                selection: Some(InlineSelection {
                                    controls: reply,
                                    body: &row.body.text,
                                    offset: span.range.start,
                                    allowed_range: None,
                                }),
                            },
                            window,
                        )
                        .0
                } else {
                    reply.selectable_span(
                        id,
                        &row.body.text,
                        span.range.clone(),
                        span.text.clone(),
                        metadata,
                        (bubble_palette, window),
                    )
                }
            }))
        } else {
            let structured = has_visible_caption_parts(&prepared.parts, controls.locale)
                .then(|| {
                    quote_content(
                        row,
                        true,
                        bubble_palette,
                        palette.accent,
                        window,
                        caption_metadata,
                        peer,
                        (rows, index),
                        None,
                        FragmentContent::new(
                            controls,
                            extras.fragments,
                            extras.media,
                            extras.app.as_deref_mut(),
                        ),
                    )
                })
                .flatten();
            has_terminal_text &= !prepared.text.trim().is_empty();
            let content = structured.or_else(|| {
                (!prepared.text.trim().is_empty()).then(|| {
                    caption_text_content(bubble_palette, &prepared.text, caption_metadata, window)
                })
            });
            caption.children(content)
        };
        if prepared.text.trim().is_empty() && files.peek().is_none() {
            None
        } else {
            Some(
                caption
                    .children(files.map(|(position, reference)| {
                        attachment_card(
                            cards,
                            controls,
                            id,
                            position,
                            reference,
                            None,
                            bubble_palette,
                            extras
                                .app
                                .as_deref_mut()
                                .expect("контекст карточек истории"),
                        )
                    }))
                    .into_any_element(),
            )
        }
    } else {
        if let [BodyPart::Inline { text, range }] = row.body.parts.as_slice() {
            has_terminal_text = true;
            let (body, layout) = text.render(
                InlineRender {
                    id: SharedString::from(format!("history-inline-{id}-0")).into(),
                    row: id,
                    palette: bubble_palette,
                    language: controls.locale,
                    conversation: controls.conversation.as_ref(),
                    names: &controls.mention_names,
                    metadata,
                    markdown: Some((&row.body.markdown, range.clone())),
                    selection: reply.map(|controls| InlineSelection {
                        controls,
                        body: &row.body.text,
                        offset: 0,
                        allowed_range: None,
                    }),
                },
                window,
            );
            text_layout = Some(layout);
            Some(body.into_any_element())
        } else if row.body.plain() && !row.body.text.trim().is_empty() {
            has_terminal_text = true;
            let inline = InlineText::markdown(row.body.text.clone());
            let (body, layout) = inline.render(
                InlineRender {
                    id: SharedString::from(format!("history-inline-{id}-0")).into(),
                    row: id,
                    palette: bubble_palette,
                    language: controls.locale,
                    conversation: controls.conversation.as_ref(),
                    names: &controls.mention_names,
                    selection: reply.map(|controls| InlineSelection {
                        controls,
                        body: &row.body.text,
                        offset: 0,
                        allowed_range: None,
                    }),
                    metadata,
                    markdown: Some((&row.body.markdown, 0..row.body.text.len())),
                },
                window,
            );
            text_layout = Some(layout);
            Some(body.into_any_element())
        } else {
            has_terminal_text = row.body.parts.last().is_some_and(|part| {
                matches!(part, BodyPart::Text { .. } | BodyPart::Inline { .. })
            });
            let terminal_tail = has_terminal_text.then_some(metadata).flatten();
            quote_content(
                row,
                false,
                bubble_palette,
                palette.accent,
                window,
                terminal_tail,
                peer,
                (rows, index),
                reply,
                FragmentContent::new(
                    controls,
                    extras.fragments,
                    extras.media,
                    extras.app.as_deref_mut(),
                ),
            )
        }
    };
    let external_author = (row.encrypted.is_some() || standalone_sticker)
        .then(|| bubble.take_author_header(bubble_palette))
        .flatten();
    let (sticker_content, content) = if standalone_sticker {
        (content, None)
    } else {
        (None, content)
    };
    let accessory = extras.accessory.or_else(|| {
        let canonical = row.retry_send?;
        let conversation = controls.conversation.clone()?;
        Some(
            Button::new(
                (gpui::ElementId::from(id), "retry-protected-send"),
                controls.locale.tr("message.retrySend"),
            )
            .render(bubble_palette, None, move |_, cx| {
                let _ =
                    conversation.update(cx, |view, cx| view.retry_protected_send(canonical, cx));
            })
            .into_any_element(),
        )
    });
    let accessory = if row.starred {
        Some(
            div()
                .flex()
                .flex_col()
                .children(accessory)
                .child(message_star_badge(bubble_palette, controls.locale))
                .into_any_element(),
        )
    } else {
        accessory
    };
    let parts = row
        .body
        .caption
        .as_ref()
        .filter(|_| extras.media.is_some())
        .map_or(row.body.parts.as_slice(), |caption| {
            caption.parts.as_slice()
        });
    let inline_tail = has_terminal_text && metadata.is_some();
    let shared_reaction_footer =
        has_reaction_chips && !standalone_sticker && !is_call_bubble && protected_call.is_none();
    let special_reaction_footer =
        has_reaction_chips && (standalone_sticker || is_call_bubble || protected_call.is_some());
    let (content, accessory) = if shared_reaction_footer {
        let content = BubbleContent::ReactionFooter {
            content,
            reactions: chips,
        };
        (Some(content), accessory)
    } else if special_reaction_footer {
        let footer = bubble
            .reaction_footer(bubble_palette, chips)
            .into_any_element();
        let accessory = Some(match accessory {
            Some(existing) => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(existing)
                .child(footer)
                .into_any_element(),
            None => footer,
        });
        (
            content.map(|content| BubbleContent::Blocks { content }),
            accessory,
        )
    } else if content.is_some() && has_forward_cards(parts) && !inline_tail {
        (
            content.map(|content| BubbleContent::Blocks { content }),
            accessory,
        )
    } else {
        (
            content.map(|content| {
                if compact_placeholder {
                    BubbleContent::Inline(content)
                } else if inline_tail {
                    BubbleContent::InlineTail(content)
                } else {
                    BubbleContent::Blocks { content }
                }
            }),
            accessory,
        )
    };
    let commands = (!controls.quick_hidden && confirmed_message)
        .then(|| quick_command(row, controls, reply.is_some(), readable))
        .flatten()
        .into_iter()
        .collect::<Vec<_>>();
    let reserve_reaction_corner = reactions.is_some();
    let reactions = reactions
        .filter(|_| !controls.quick_hidden)
        .and_then(|reactions| {
            let target = reactions.clone();
            QuickReactions::new(reactions.quick(id), move |emoji, cx| {
                target.toggle(id, emoji, cx)
            })
        });
    let has_reactions = reactions.is_some();
    let show_quick_actions = !commands.is_empty() || has_reactions;
    let overlay = show_quick_actions.then(|| {
        div()
            .absolute()
            .inset_0()
            .debug_selector(move || format!("history-quick-bubble-{id}"))
            .child(QuickActions {
                id,
                own: row.own,
                palette,
                commands,
                reactions,
            })
            .into_any_element()
    });
    let mut bubble = if row.call.is_some() {
        let card_bubble = MessageBubble {
            author: bubble.author.clone(),
            body: SharedString::default(),
            time: (!special_reaction_footer)
                .then(|| bubble.time.clone())
                .flatten(),
            own: bubble.own,
            delivery: (!special_reaction_footer)
                .then_some(bubble.delivery)
                .flatten(),
        };
        let card = call_card(
            bubble_palette,
            &card_bubble,
            controls.locale.tr("call.messageTitle").into(),
            |_| div(),
            controls.jitsi_location.clone(),
            None,
            message_selected,
        );
        let meet = row.call.expect("UUID встречи проверен выше");
        let card = frame_call_card(card, accessory, overlay);
        #[cfg(feature = "livekit-calls")]
        let card = if row.confirmed() {
            let target = controls.conversation.clone();
            card.id((gpui::ElementId::Uuid(id), "workspace-call-card"))
                .cursor_pointer()
                .on_click(move |_, _, app| {
                    if let Some(target) = &target {
                        let _ =
                            target.update(app, |view, cx| view.open_workspace_call(id, meet, cx));
                    }
                })
                .into_any_element()
        } else {
            card.into_any_element()
        };
        #[cfg(not(feature = "livekit-calls"))]
        let card = {
            let _ = meet;
            card.into_any_element()
        };
        align_call_bubble(row.own, card)
    } else if let Some(access) = protected_call {
        let join = join_card(
            id,
            access,
            controls.jitsi.as_deref(),
            controls.conversation.as_ref(),
            bubble_palette,
            controls.locale,
            row.confirmed(),
        );
        let card_bubble = MessageBubble {
            author: bubble.author.clone(),
            body: bubble.body.clone(),
            time: (!special_reaction_footer)
                .then(|| bubble.time.clone())
                .flatten(),
            own: bubble.own,
            delivery: (!special_reaction_footer)
                .then_some(bubble.delivery)
                .flatten(),
        };
        let room = GuardedText::call_room(access.clone(), controls.jitsi.clone(), controls.locale);
        let card = call_card(
            bubble_palette,
            &card_bubble,
            controls.locale.tr("call.messageTitle").into(),
            |palette| {
                text_role(palette, TextRole::Label)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(room)
            },
            controls.jitsi_location.clone(),
            join,
            message_selected,
        );
        align_call_bubble(row.own, frame_call_card(card, accessory, overlay))
    } else if let Some(url) = call_link {
        let room = call_room_name(&url, controls.locale);
        let expected_body = row.body.text.clone();
        call_bubble(
            bubble_palette,
            row.own,
            controls.locale.tr("call.messageTitle").into(),
            room,
            controls.jitsi_location.clone(),
            row.time.caption(controls.locale),
            row.delivery,
            special_reaction_footer,
            row.confirmed(),
            id,
            expected_body,
            controls.conversation.clone(),
            accessory,
            overlay,
            message_selected,
        )
    } else if let Some(sticker) = sticker_content {
        bubble.render_standalone_media(
            (gpui::ElementId::from(id), "sticker").into(),
            bubble_palette,
            sticker,
            Cards::STICKER_SIDE,
            special_reaction_footer,
            accessory,
            overlay,
        )
    } else if let Some(cards) = extras.media.filter(|_| !media.is_empty()) {
        let corners =
            bubble.media_corners(row.ends_group, content.is_some() || accessory.is_some());
        let (album, media_width) =
            media_album::render(&media, corners, measured_ratio, |position, tile| {
                let app = extras
                    .app
                    .as_deref_mut()
                    .expect("контекст карточек истории");
                if let Some((text, layout)) = protected_album {
                    let (file, kind) = layout
                        .album_file(position)
                        .expect("позиция плитки взята из альбома");
                    let key = AttachmentKey {
                        message: id,
                        file,
                        position,
                    };
                    cards.render_protected(
                        ProtectedAttachment::direct(key, text.clone()),
                        kind,
                        Some(tile),
                        bubble_palette,
                        controls.locale,
                        app,
                    )
                } else {
                    attachment_card(
                        cards,
                        controls,
                        id,
                        position,
                        &row.media[position],
                        Some(tile),
                        bubble_palette,
                        app,
                    )
                }
            });
        let preferred_width = media_width.map(|width| {
            let has_file_footer = match protected_album {
                Some((_, layout)) => layout.has_file_footer(),
                None => row
                    .media
                    .iter()
                    .any(|reference| !cards.shows_inline(reference)),
            };
            if has_file_footer {
                width.max(FILE_CARD_WIDTH + MessageBubble::MEDIA_CAPTION_PADDING_X * 2.)
            } else {
                width
            }
        });
        bubble.render_with_media(
            bubble_palette,
            album.debug_selector(move || format!("history-media-album-{id}")),
            content,
            preferred_width,
            row.ends_group,
            accessory,
            overlay,
        )
    } else {
        bubble.render_with_content(
            bubble_palette,
            content,
            row.ends_group,
            accessory,
            overlay,
            parts
                .iter()
                .any(|part| matches!(part, BodyPart::Quote { .. }))
                || (readable
                    && controls
                        .protected
                        .get(&id)
                        .is_some_and(|layout| layout.quotes().next().is_some())),
        )
    }
    .debug_selector(move || format!("history-message-{id}"));
    if row.delivery == Some(DeliveryMark::Unknown) {
        bubble = bubble.debug_selector(|| "history-delivery-unknown".into());
    }
    if readable {
        bubble = bubble.debug_selector(move || format!("history-encrypted-{id}-readable"));
    }
    let bubble = match confirmed {
        Some(controls_row) => controls_row.row(id, bubble).into_any_element(),
        None => bubble.into_any_element(),
    };
    let message = div()
        .w_full()
        .flex()
        .items_end()
        .gap_2()
        .when(!row.own && !is_call_bubble, |view| {
            view.child(
                div()
                    .w(px(40.))
                    .flex_none()
                    .when(row.ends_group, |slot| slot.min_h(px(40.))),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                // Место для колонки остаётся у угла пузыря и при скрытой панели.
                .when(reserve_reaction_corner, |slot| {
                    if row.own {
                        slot.pl(px(20.))
                    } else {
                        slot.pr(px(20.))
                    }
                })
                .when_some(external_author, |slot, author| {
                    slot.flex().flex_col().gap_1().child(author)
                })
                .child(bubble),
        );
    let text_layout = text_layout.map(|layout| BubbleTextLayout { layout });
    (message, text_layout)
}

/// Показывает подтверждённую личную отметку у нижнего края пузыря.
fn message_star_badge(palette: Palette, language: Language) -> Stateful<Div> {
    let caption = SharedString::from(language.tr("message.starred"));
    div()
        .id("history-message-star")
        .debug_selector(|| "history-message-star".into())
        .ml_auto()
        .w(px(16.))
        .flex()
        .justify_end()
        .child(Icon::Star.element(px(14.), palette.message_time))
        .tooltip(move |_, cx| tooltip(palette, caption.clone(), cx))
}

/// Рисует карточку звонка в сообщении и оставляет метаданные справа в нижней строке.
fn call_bubble(
    palette: Palette,
    own: bool,
    title: SharedString,
    room: String,
    location: Option<String>,
    time: Option<SharedString>,
    delivery: Option<DeliveryMark>,
    metadata_in_footer: bool,
    confirmed: bool,
    id: Uuid,
    expected_body: SharedString,
    conversation: Option<WeakEntity<Conversation>>,
    accessory: Option<AnyElement>,
    overlay: Option<AnyElement>,
    selected: bool,
) -> Div {
    let card_bubble = MessageBubble {
        author: None,
        body: SharedString::default(),
        time: if metadata_in_footer { None } else { time },
        own,
        delivery: if metadata_in_footer { None } else { delivery },
    };
    let card = call_card(
        palette,
        &card_bubble,
        title,
        |palette| ellipsized_label(palette, TextRole::Label, room),
        location,
        None,
        selected,
    );
    let card = frame_call_card(card, accessory, overlay);
    let card = if confirmed {
        let mouse_target = conversation.clone();
        let mouse_body = expected_body.clone();
        card.id((gpui::ElementId::Uuid(id), "jitsi-call-card"))
            .map(|element| element.focusable())
            .tab_stop(true)
            .cursor_pointer()
            .on_click(move |_, _, app| {
                if let Some(target) = &mouse_target {
                    let body = mouse_body.clone();
                    let _ = target.update(app, |view, cx| view.join_plain_call(id, &body, cx));
                }
            })
    } else {
        card.id((gpui::ElementId::Uuid(id), "jitsi-call-card"))
    };
    align_call_bubble(own, card)
}

/// Ограничивает ширину общей карточки звонка и закрепляет над ней быстрые действия.
fn frame_call_card(card: Div, accessory: Option<AnyElement>, overlay: Option<AnyElement>) -> Div {
    div()
        .relative()
        .w(px(353.))
        .max_w(relative(0.88))
        .min_w_0()
        .flex()
        .flex_col()
        .child(card)
        .children(accessory)
        .children(overlay)
}

/// Выравнивает карточку звонка так же, как остальные входящие и исходящие сообщения.
fn align_call_bubble(own: bool, card: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .when(own, |row| row.justify_end())
        .child(card)
}

/// Рисует общую лицевую часть карточки звонка и при необходимости действие входа.
fn call_card(
    palette: Palette,
    bubble: &MessageBubble,
    title: SharedString,
    room: impl FnOnce(Palette) -> Div,
    location: Option<String>,
    join: Option<AnyElement>,
    selected: bool,
) -> Div {
    let card_palette = Palette {
        text: rgb(0xffffff).into(),
        text_secondary: rgba(0xffffff4d).into(),
        text_muted: rgba(0xffffff4d).into(),
        message_time: rgba(0xffffff80).into(),
        accent: palette.presence_online,
        danger: rgba(0xffffff80).into(),
        ..palette
    };
    let metadata = bubble.metadata(card_palette, false);
    let first_line = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap_x(px(6.))
        .child(
            label(card_palette, TextRole::Label, title)
                .text_color(palette.presence_online)
                .flex_none(),
        )
        .child(room(card_palette).min_w_0().flex_shrink());
    let location = location
        .filter(|name| !name.trim().is_empty())
        .map(|location| {
            div()
                .flex()
                .min_w_0()
                .items_start()
                .gap_x(px(6.))
                .child(
                    div()
                        .w(px(3.))
                        .h(px(16.))
                        .mt(px(2.))
                        .rounded(px(2.))
                        .bg(rgb(0xf458d2))
                        .flex_none(),
                )
                .child(
                    label(card_palette, TextRole::Caption, location)
                        .text_color(card_palette.text_muted)
                        .text_size(px(14.))
                        .line_height(px(16.))
                        .whitespace_normal()
                        .min_w_0()
                        .flex_1(),
                )
        });
    let first_line = first_line
        .child(div().flex_1().min_w_0())
        .child(Icon::Phone.element(px(18.), palette.presence_online));
    let background = rgb(0x1c2b20).into();
    let background = if selected {
        selected_bubble_color(background)
    } else {
        background
    };
    let mut card = div()
        .flex()
        .flex_col()
        .justify_between()
        .gap_y(px(4.))
        .w_full()
        .max_w_full()
        .min_h(if join.is_some() { px(108.) } else { px(76.) })
        .min_w_0()
        .p(px(12.))
        .rounded(px(8.))
        .rounded_bl(if bubble.own { px(8.) } else { px(0.) })
        .rounded_br(if bubble.own { px(0.) } else { px(8.) })
        .bg(background)
        .child(first_line)
        .children(location)
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .justify_end()
                .children(metadata),
        )
        .debug_selector(|| "history-jitsi-call-card".into());
    if let Some(join) = join {
        card = card.child(join);
    }
    card
}

/// Берёт имя комнаты из проверенного URL и заменяет разделители пробелами.
fn call_room_name(url: &str, locale: Language) -> String {
    let room = url
        .split_once("//")
        .and_then(|(_, path)| path.split_once('/').map(|(_, path)| path))
        .unwrap_or_default()
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_matches('/');
    let name = room
        .replace(['-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        locale.tr("call.untitledRoom").to_string()
    } else {
        name
    }
}

/// Соединяет плитку с открытием файла и меню изображения по её исходной позиции.
#[allow(clippy::too_many_arguments)]
fn attachment_card(
    cards: &Cards,
    controls: &HistoryControls,
    id: Uuid,
    position: usize,
    reference: &MediaReference,
    tile: Option<Tile>,
    palette: Palette,
    app: &mut App,
) -> Stateful<Div> {
    let key = AttachmentKey {
        message: id,
        file: reference.file_id,
        position,
    };
    let card = cards.render(key, reference, tile, palette, controls.locale, app);
    let Some(conversation) = controls
        .conversation
        .clone()
        .filter(|_| reference.kind == workspace_core::storage::media::MediaKind::Image)
    else {
        return card;
    };
    let original = reference
        .name
        .as_deref()
        .unwrap_or(&reference.label)
        .rsplit_once('.')
        .is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif")
        });
    card.on_mouse_down(MouseButton::Right, move |event, window, cx| {
        let _ = conversation.update(cx, |view, cx| {
            view.open_message_menu(
                id,
                event.position,
                MenuHit::Image { key, original },
                window,
                cx,
            )
        });
        cx.stop_propagation();
    })
}

/// Выбирает команду для открытого текста или запроса ключа у закрытого сообщения.
fn quick_command(
    row: &Row,
    controls: &HistoryControls,
    plain_reply: bool,
    readable: bool,
) -> Option<QuickCommand> {
    let id = row.id;
    let conversation = controls.conversation.clone()?;
    let locale = controls.locale;
    match &row.encrypted {
        Some(EncryptedPresentation::Ready(access)) if readable && controls.edit_protected => {
            let access = access.clone();
            Some(QuickCommand::on_hover(
                "reply-protected-message",
                locale.tr("message.reply"),
                move |window, cx| {
                    let _ = conversation.update(cx, |view, cx| {
                        view.reply_to_protected_body(id, access.clone(), window, cx)
                    });
                },
            ))
        }
        Some(state) if !readable && controls.key_device.is_some() => {
            let (action, name, caption) = if matches!(state, EncryptedPresentation::Failed) {
                (
                    KeyAction::Recover,
                    "recover-protected-key",
                    locale.tr("desktop.messenger.history.requestReplacementKey"),
                )
            } else {
                (
                    KeyAction::Request,
                    "request-protected-key",
                    locale.tr("e2ee.requestMessageKey"),
                )
            };
            let disabled = pending_key(controls.key_actions.get(&id));
            Some(
                QuickCommand::on_hover(name, caption, move |_, cx| {
                    let _ = conversation.update(cx, |view, cx| view.key_action(id, action, cx));
                })
                .always(Icon::ChatLock, disabled),
            )
        }
        None if plain_reply && controls.quick_reply => Some(QuickCommand::on_hover(
            "history-reply",
            locale.tr("message.reply"),
            move |window, cx| {
                let _ = conversation.update(cx, |view, cx| view.quick_reply(id, window, cx));
            },
        )),
        _ => None,
    }
}

/// Показывает безопасную заглушку, сохраняя общее оформление и UUID пузыря.
fn encrypted_placeholder(
    id: Uuid,
    failed: bool,
    palette: Palette,
    controls: &HistoryControls,
) -> AnyElement {
    let locale = controls.locale;
    let placeholder = if failed {
        let retry = controls.conversation.clone().map(|conversation| {
            let busy = controls.retrying_encrypted.contains(&id);
            encrypted_inline_action(
                (gpui::ElementId::from(id), "retry-encrypted"),
                locale.tr(if busy { "e2ee.loading" } else { "e2ee.retry" }),
                busy,
                palette,
                move |_, cx| {
                    cx.stop_propagation();
                    let _ = conversation.update(cx, |view, cx| view.retry_encrypted(id, cx));
                },
            )
            .debug_selector(move || format!("retry-encrypted-{id}"))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .min_w_0()
            .min_h(LOCKED_MESSAGE_HEIGHT)
            .child(Icon::Error.element(px(16.), palette.text_secondary))
            .child(
                label(
                    palette,
                    TextRole::Body,
                    locale.tr("e2ee.messageDecryptError"),
                )
                .text_color(palette.text_secondary),
            )
            .children(retry)
            .debug_selector(move || format!("history-encrypted-error-line-{id}"))
            .into_any_element()
    } else {
        let bar = |width| {
            div()
                .w(relative(width))
                .h(px(8.))
                .rounded_full()
                .bg(palette.text_muted.opacity(0.35))
        };
        let title = locale.tr("desktop.messenger.history.encryptedMessage");
        div()
            .id((gpui::ElementId::from(id), "encrypted-placeholder"))
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .w(LOCKED_MESSAGE_WIDTH)
            .min_w_0()
            .max_w_full()
            .h(LOCKED_MESSAGE_HEIGHT)
            .child(bar(0.92))
            .child(bar(0.65))
            .tooltip(move |_, cx| tooltip(palette, title.into(), cx))
            .debug_selector(move || format!("history-encrypted-skeleton-{id}"))
            .into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .max_w_full()
        .debug_selector(move || {
            format!(
                "history-encrypted-{id}-{}",
                if failed { "failed" } else { "locked" }
            )
        })
        .child(placeholder)
        .children(
            key_action_explanation(controls.key_actions.get(&id), locale)
                .map(|text| label(palette, TextRole::Caption, text)),
        )
        .into_any_element()
}

/// Показывает короткое действие внутри строки и оставляет поддержку Enter и пробела.
fn encrypted_inline_action(
    id: impl Into<gpui::ElementId>,
    caption: &'static str,
    disabled: bool,
    palette: Palette,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let color = if disabled {
        palette.text_muted
    } else {
        palette.text
    };
    let action = div()
        .id(id)
        .rounded(px(3.))
        .border_1()
        .border_color(gpui::transparent_black())
        .child(
            label(palette, TextRole::Body, caption)
                .underline()
                .text_color(color),
        );
    if disabled {
        // Тот же ID удерживает уже полученный фокус, а новое нажатие не запускает действие.
        action
            .map(|element| element.focusable())
            .tab_stop(false)
            .when(palette.keyboard_focus_visible(), |element| {
                element.focus(|style| style.border_color(palette.focus))
            })
    } else {
        activate(
            action.hover(|style| style.bg(palette.card_hover)),
            None,
            palette,
            run,
        )
    }
}

/// Создаёт ссылки для разрешённых действий без отдельного ряда или изменения их фокуса.
fn key_action_links(
    id: Uuid,
    actions: &[(KeyAction, &'static str)],
    palette: Palette,
    controls: &HistoryControls,
) -> Vec<Stateful<Div>> {
    let Some(conversation) = &controls.conversation else {
        return Vec::new();
    };
    let terminal = pending_key(controls.key_actions.get(&id));
    actions
        .iter()
        .copied()
        .map(|(action, caption)| {
            let target = conversation.clone();
            let name = match action {
                KeyAction::Request => "request-protected-key",
                KeyAction::Recover => "recover-protected-key",
                KeyAction::Grant => "grant-protected-key",
                KeyAction::Reject => "reject-protected-key",
            };
            encrypted_inline_action(
                (gpui::ElementId::from(id), name),
                caption,
                terminal,
                palette,
                move |_, cx| {
                    let _ = target.update(cx, |view, cx| view.key_action(id, action, cx));
                },
            )
            .debug_selector(move || format!("{name}-{id}"))
        })
        .collect()
}

/// Блокирует новый запрос до окончания уже начатой операции.
fn pending_key(status: Option<&KeyActionState>) -> bool {
    matches!(
        status,
        Some(
            KeyActionState::Running(_) | KeyActionState::Waiting(_) | KeyActionState::ReplySent(_)
        )
    )
}

/// Подписывает ход обмена ключами для строки запроса или закрытого сообщения.
fn key_action_explanation(
    status: Option<&KeyActionState>,
    locale: Language,
) -> Option<&'static str> {
    match status {
        Some(KeyActionState::Running(_)) => Some(locale.tr("message.sending")),
        Some(KeyActionState::Waiting(_)) => {
            Some(locale.tr("desktop.messenger.history.waitingForKeyReply"))
        }
        Some(KeyActionState::Rejected) => Some(locale.tr("e2ee.keyRejectTitle")),
        Some(KeyActionState::ReplySent(
            workspace_core::messenger::encryption::key_exchange::KeyRequestOutcome::Granted,
        )) => Some(locale.tr("e2ee.serviceRequestGranted")),
        Some(KeyActionState::ReplySent(
            workspace_core::messenger::encryption::key_exchange::KeyRequestOutcome::Rejected,
        )) => Some(locale.tr("desktop.messenger.history.requestDeclined")),
        Some(KeyActionState::Unavailable) => {
            Some(locale.tr("desktop.messenger.history.keyActionUnavailable"))
        }
        Some(KeyActionState::Failed) => {
            Some(locale.tr("desktop.messenger.history.keyActionFailed"))
        }
        None => None,
    }
}

/// Подписывает автора доступным именем, а при его отсутствии сокращает известный UUID.
fn service_user_name(
    row: &Row,
    peer: Option<&PeerLabel>,
    controls: &HistoryControls,
) -> SharedString {
    let Some(author) = row.author.filter(|author| !author.is_nil()) else {
        return controls.locale.tr("desktop.messenger.participant").into();
    };
    controls
        .people
        .get(&author)
        .or(peer.filter(|_| !row.own))
        .filter(|person| !person.name.trim().is_empty())
        .map_or_else(
            || format!("#{}", &author.to_string()[..8]).into(),
            |person| person.name.clone(),
        )
}

/// Называет устройство, только если в текущей теме есть точно связанный подтверждённый запрос.
fn service_response_caption(
    row: &Row,
    target: &KeyResponseTarget,
    granted: bool,
    peer: Option<&PeerLabel>,
    history: (&[Row], &HashMap<Uuid, usize>),
    controls: &HistoryControls,
) -> String {
    let locale = controls.locale;
    let author = service_user_name(row, peer, controls);
    if let Some(request) = history
        .1
        .get(&target.request_message_uuid)
        .and_then(|&index| history.0.get(index))
        .filter(|request| request.confirmed() && request.topic == row.topic)
        && let Some(KeyServiceRow::Request {
            key, device, name, ..
        }) = &request.service
        && *key == target.key_uuid
        && device == &target.recipient_device_id
        && request.author.is_some_and(|author| !author.is_nil())
    {
        let recipient = service_user_name(request, peer, controls);
        let device = service_device_name(name, locale);
        let key = match (granted, row.own, request.own) {
            (true, true, true) => "e2ee.serviceGrantSelfDevice",
            (true, true, false) => "e2ee.serviceGrantOwnToDevice",
            (true, false, true) => "e2ee.serviceGrantToOwnDevice",
            (true, false, false) => "e2ee.serviceGrantToDevice",
            (false, true, true) => "e2ee.serviceRejectSelfDevice",
            (false, true, false) => "e2ee.serviceRejectOwnToDevice",
            (false, false, true) => "e2ee.serviceRejectToOwnDevice",
            (false, false, false) => "e2ee.serviceRejectToDevice",
        };
        return locale.tr_with(
            key,
            &[
                ("name", author.as_str()),
                ("recipient", recipient.as_str()),
                ("device", device),
            ],
        );
    }

    let key = if granted {
        "e2ee.serviceGrant"
    } else {
        "e2ee.serviceRejected"
    };
    let caption = locale.tr_with(key, &[("name", author.as_str())]);
    format!(
        "{caption} {}",
        locale.tr("e2ee.serviceRecipientUnavailable")
    )
}

/// Использует публичное имя устройства из запроса, убирая пустые края.
fn service_device_name(name: &str, locale: Language) -> &str {
    let name = name.trim();
    if name.is_empty() {
        locale.tr("e2ee.serviceUnknownDevice")
    } else {
        name
    }
}

/// Выводит имя, фразу и ссылки в общем потоке без аватара и времени сообщения.
fn key_service_row(
    row: &Row,
    service: &KeyServiceRow,
    palette: Palette,
    peer: Option<&PeerLabel>,
    history: (&[Row], &HashMap<Uuid, usize>),
    controls: &HistoryControls,
) -> Div {
    let id = row.id;
    let locale = controls.locale;
    let mut actor = None;
    let mut actions = Vec::new();
    let mut explanation = None;
    let (caption, icon) = match service {
        KeyServiceRow::Request { device, name, .. } => {
            let key = if row.own {
                "e2ee.serviceRequestOwnDevice"
            } else {
                actor = Some(service_user_name(row, peer, controls));
                "e2ee.serviceRequestDevice"
            };
            if controls
                .key_device
                .as_ref()
                .is_some_and(|local| local != device)
                && let Some(permission) = controls.key_permissions.get(&id)
            {
                if permission.grant {
                    actions.push((KeyAction::Grant, locale.tr("e2ee.serviceTransferKey")));
                }
                if permission.reject {
                    actions.push((KeyAction::Reject, locale.tr("e2ee.rejectAccess")));
                }
            }
            explanation = key_action_explanation(controls.key_actions.get(&id), locale);
            (
                locale.tr_with(key, &[("device", service_device_name(name, locale))]),
                None,
            )
        }
        KeyServiceRow::Grant(target) => (
            service_response_caption(row, target, true, peer, history, controls),
            Some(Icon::Check),
        ),
        KeyServiceRow::Reject(target) => (
            service_response_caption(row, target, false, peer, history, controls),
            Some(Icon::Close),
        ),
        KeyServiceRow::Announced => (
            locale.tr("e2ee.serviceAnnounced").to_owned(),
            Some(Icon::Warning),
        ),
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .text_center()
        .gap_1()
        .py_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .when(matches!(service, KeyServiceRow::Request { .. }), |line| {
                    line.flex_wrap()
                })
                .max_w_full()
                .items_center()
                .justify_center()
                .gap_1()
                .children(icon.map(|icon| {
                    let size = if icon == Icon::Warning {
                        px(24.)
                    } else {
                        px(16.)
                    };
                    div()
                        .flex_shrink_0()
                        .child(icon.element(size, palette.accent))
                }))
                .children(actor.map(|name| label(palette, TextRole::Body, name).max_w_full()))
                .child(
                    label(palette, TextRole::Body, caption)
                        .min_w_0()
                        .max_w_full()
                        .text_color(palette.accent),
                )
                .children(key_action_links(id, &actions, palette, controls)),
        )
        .children(explanation.map(|text| label(palette, TextRole::Caption, text)))
        .debug_selector(move || format!("history-key-service-{id}"))
}

/// Выбирает подписанного автора, не выдавая имя собеседника за участника канала.
fn row_author(row: &Row, peer: Option<&str>) -> Option<ReplyText> {
    if row.own {
        Some(ReplyText::Label("common.you"))
    } else {
        peer.map(|name| ReplyText::Source(name.to_owned()))
    }
}

/// Передаёт только возможности текущего экрана и кэш видимых элементов.
struct FragmentContent<'a> {
    views: Option<&'a FragmentViews>, // Ячейки с отдельным состоянием спойлеров.
    runtime: Option<&'a FragmentRuntime>, // Действующий владелец рабочего запроса.
    app: Option<&'a mut App>,         // Контекст при создании элемента из строки списка.
    media: Option<&'a Cards>,         // Действующая загрузка миниатюр из подтверждённых сообщений.
    locale: Language,                 // Язык нейтрального заполнителя.
    show_full_quote_text: bool,       // Режим текста для открытых цитат в этом сообщении.
    conversation: Option<&'a WeakEntity<Conversation>>, // Владелец переходов к оригиналам.
    inline_index: usize, // Место текстового блока с действиями, включая вложенные пересылки.
    mention_names: &'a MentionNames, // Имена участников из снимка текущего входа.
}

impl<'a> FragmentContent<'a> {
    /// Связывает одну раскладку тела с её рабочим экраном.
    fn new(
        controls: &'a HistoryControls,
        views: Option<&'a FragmentViews>,
        media: Option<&'a Cards>,
        app: Option<&'a mut App>,
    ) -> Self {
        Self {
            views,
            runtime: controls.fragments.as_ref(),
            app,
            media,
            locale: controls.locale,
            show_full_quote_text: controls.show_full_quote_text,
            conversation: controls.conversation.as_ref(),
            inline_index: 0,
            mention_names: &controls.mention_names,
        }
    }

    /// Показывает первое фото подтверждённого оригинала через штатную загрузку вложений.
    fn quote_thumbnail(&mut self, source: &Row, palette: Palette) -> Option<AnyElement> {
        let key = quote_image_key(source.id, &source.media)?;
        self.media?
            .render_quote_thumbnail(key, palette, self.app.as_deref_mut()?)
    }

    /// Выдаёт ключ интерактивному тексту, который встраивается между карточками.
    fn inline(
        &mut self,
        row: Uuid,
        text: &InlineText,
        markdown: (&MarkdownDocument, std::ops::Range<usize>),
        palette: Palette,
        window: &Window,
        metadata: Option<MessageMetadataSize>,
        selection: Option<InlineSelection<'_>>,
    ) -> AnyElement {
        let id = SharedString::from(format!("history-inline-{row}-{}", self.inline_index));
        self.inline_index += 1;
        let input = InlineRender {
            id: id.into(),
            row,
            palette,
            language: self.locale,
            conversation: self.conversation,
            names: self.mention_names,
            selection,
            metadata,
            markdown: Some(markdown),
        };
        text.render(input, window).0.into_any_element()
    }

    /// Показывает один спойлер, скрывая адрес даже в истории без исполнительного процесса.
    fn render(
        &mut self,
        slot: (Uuid, usize),
        reference: Option<&workspace_core::messenger::encryption::fragments::FragmentReference>,
        palette: Palette,
    ) -> AnyElement {
        if let Some(views) = self.views {
            return views.element(
                slot,
                reference,
                self.runtime,
                palette,
                self.locale,
                self.app.as_deref_mut(),
            );
        }
        label(
            palette,
            TextRole::Caption,
            self.locale.tr("e2ee.secretFragment"),
        )
        .into_any_element()
    }
}

/// Измеряет простую подпись и оставляет место для метаданных у последней строки.
fn caption_text_content(
    palette: Palette,
    text: &SharedString,
    metadata: Option<MessageMetadataSize>,
    window: &Window,
) -> AnyElement {
    let mut body = text_role(palette, TextRole::Body);
    let (styled, width) = measure_styled_text(text.clone(), [], &mut body, window, metadata);
    let styled = if let Some(metadata) = metadata {
        metadata.wrap(styled, text.clone(), Vec::new())
    } else {
        styled.into_any_element()
    };
    body.w(width)
        .min_w_0()
        .max_w_full()
        .child(styled)
        .when(metadata.is_some(), |body| {
            body.debug_selector(|| "message-terminal-tail-text".into())
        })
        .into_any_element()
}

/// Проверяет, содержит ли подпись видимый текст или самостоятельную карточку.
fn has_visible_caption_parts(parts: &[BodyPart], language: Language) -> bool {
    parts.iter().any(|part| match part {
        BodyPart::Text { text, .. } => !text.trim().is_empty(),
        BodyPart::Inline { text, .. } => !text.visible(language).trim().is_empty(),
        BodyPart::Preview(_)
        | BodyPart::Fragment { .. }
        | BodyPart::Forward { .. }
        | BodyPart::Quote { .. } => true,
    })
}

/// Ставит спойлеры рядом с открытыми кусками и оставляет цитаты отдельными блоками.
fn quote_content(
    row: &Row,
    caption: bool,
    palette: Palette,
    quote_accent: Hsla,
    window: &Window,
    metadata: Option<MessageMetadataSize>,
    peer: Option<&PeerLabel>,
    (rows, index): (&[Row], &HashMap<Uuid, usize>),
    selection: Option<&ReplyControls>,
    mut fragments: FragmentContent<'_>,
) -> Option<gpui::AnyElement> {
    let blocks = if caption {
        row.body
            .caption
            .as_ref()
            .map_or(&[][..], |caption| caption.parts.as_slice())
    } else {
        row.body.parts.as_slice()
    };
    let markdown = row
        .body
        .caption
        .as_ref()
        .filter(|_| caption)
        .map_or(&row.body.markdown, |caption| &caption.markdown);
    let mut body = div()
        .flex()
        .flex_col()
        .min_w_0()
        .when(!has_forward_cards(blocks), |body| body.w_full())
        .max_w_full()
        .gap_1()
        .debug_selector(move || format!("history-quote-content-{}", row.id));
    let selection = selection.map(|controls| FlowSelection {
        row: row.id,
        controls: controls.clone(),
        body: row.body.text.clone(),
        safe_ranges: safe_selection_ranges(blocks, row.body.text.len()),
    });
    let mut flow = FragmentFlow::new(
        blocks
            .iter()
            .any(|part| matches!(part, BodyPart::Fragment { .. })),
        format!("history-body-{}", row.id).into(),
        selection,
    );
    let id = row.id;
    for (position, block) in blocks.iter().enumerate() {
        let is_terminal = position + 1 == blocks.len();
        match block {
            BodyPart::Text { text, range } => flow.markdown_text(
                text,
                range.clone(),
                markdown,
                palette,
                window,
                is_terminal.then_some(metadata).flatten(),
            ),
            BodyPart::Inline { text, range } => {
                let selection = flow.inline_selection(range.clone());
                flow.parts.push(fragments.inline(
                    id,
                    text,
                    (markdown, range.clone()),
                    palette,
                    window,
                    is_terminal.then_some(metadata).flatten(),
                    selection,
                ));
            }
            BodyPart::Preview(preview) => flow.text(
                text_role(palette, TextRole::Body),
                fragments.locale.preview_text(preview).into(),
                window,
            ),
            BodyPart::Fragment {
                slot,
                reference,
                range,
            } => flow.fragment(
                fragments.render((id, *slot), reference.as_ref(), palette),
                format!("history-fragment-flow-{id}-{slot}").into(),
                markdown_fragment_style(markdown, range.clone()),
            ),
            BodyPart::Forward {
                reference: forward, ..
            } => {
                body = flow.append_to(body).child(forward_card(
                    id,
                    position,
                    forward.as_ref(),
                    Palette {
                        accent: quote_accent,
                        ..palette
                    },
                    window,
                    &mut fragments,
                ));
            }
            BodyPart::Quote {
                id: source_id,
                author,
                fragment,
            } => {
                body = flow.append_to(body);
                let source = quote_source(*source_id, id, (rows, index));
                let author = source
                    .and_then(|source| {
                        if source.own {
                            Some(fragments.locale.tr("common.you").into())
                        } else {
                            peer.map(|peer| peer.name.clone())
                        }
                    })
                    .unwrap_or_else(|| author.clone());
                let snippet = fragment
                    .clone()
                    .filter(|text| {
                        workspace_core::messenger::encryption::fragments::fragment_display_spans(
                            text,
                        )
                        .is_empty()
                            && workspace_core::messenger::forward::forward_spans(text).is_empty()
                    })
                    .or_else(|| {
                        source.map(|source| source.body.quote_text(fragments.locale, &source.media))
                    })
                    .unwrap_or_default();
                let openable = row.confirmed()
                    && row.encrypted.is_none()
                    && row.service.is_none()
                    && *source_id != id
                    && fragments.conversation.is_some();
                let target = *source_id;
                let thumbnail = if fragment.is_none() {
                    source.and_then(|source| fragments.quote_thumbnail(source, palette))
                } else {
                    None
                };
                let quote = history_quote(
                    palette,
                    row.own,
                    HistoryQuote {
                        author,
                        snippet,
                        available: source.is_some(),
                        openable,
                        full: fragments.show_full_quote_text,
                        thumbnail,
                    },
                    fragments.locale,
                )
                .debug_selector(move || format!("history-quote-{id}-{position}"));
                let quote = match fragments.conversation.cloned().filter(|_| openable) {
                    Some(conversation) => activate_click(
                        quote
                            .id(gpui::ElementId::named_usize(
                                format!("open-history-quote-{id}-{caption}"),
                                position,
                            ))
                            .border_1()
                            .border_color(gpui::transparent_black()),
                        None,
                        palette,
                        move |event, _, cx| {
                            cx.stop_propagation();
                            if click_is_stationary(event) {
                                let _ = conversation.update(cx, |view, cx| {
                                    view.open_history_quote(id, caption, position, target, cx)
                                });
                            }
                        },
                    )
                    .into_any_element(),
                    None => quote.into_any_element(),
                };
                body = body.child(quote);
            }
        }
    }
    Some(flow.append_to(body).into_any_element())
}

/// Возвращает доступный обычный оригинал из того же подтверждённого окна истории.
fn quote_source<'a>(
    source: Uuid,
    citing: Uuid,
    (rows, index): (&'a [Row], &HashMap<Uuid, usize>),
) -> Option<&'a Row> {
    index.get(&source).map(|&index| &rows[index]).filter(|row| {
        source != citing && row.confirmed() && row.encrypted.is_none() && row.service.is_none()
    })
}

/// Отличает самостоятельные снимки от ссылок на оригинал внутри текста.
fn has_forward_cards(parts: &[BodyPart]) -> bool {
    parts
        .iter()
        .any(|part| matches!(part, BodyPart::Forward { .. }))
}

/// Рисует снимок пересылки. Спойлеры сохраняют исходные чаты и свои отдельные слоты.
fn forward_card(
    id: Uuid,
    position: usize,
    reference: Option<&ForwardBody>,
    palette: Palette,
    window: &Window,
    fragments: &mut FragmentContent<'_>,
) -> gpui::Stateful<Div> {
    let card_id = ("forward-card", position);
    let Some(reference) = reference else {
        return quote_frame_with_header(
            palette,
            QuoteSurface::Message,
            label(
                palette,
                TextRole::Caption,
                fragments.locale.tr("message.forwarded"),
            ),
            div(),
        )
        .py(px(6.))
        .gap(px(2.))
        .id(card_id);
    };
    let target = reference.id;
    let header =
        div()
            .min_w_0()
            .child(ForwardHeader::new(id, reference, palette, fragments.locale));
    let header = if let Some(conversation) = fragments.conversation.cloned() {
        let header = header
            .id((gpui::ElementId::from(target), "open-forward-original"))
            .border_1()
            .border_color(gpui::transparent_black());
        activate(header, None, palette, move |_, cx| {
            cx.stop_propagation();
            let _ = conversation.update(cx, |view, cx| view.open_forward_original(id, target, cx));
        })
        .debug_selector(move || format!("forward-original-{id}-{target}"))
        .into_any_element()
    } else {
        header.into_any_element()
    };
    let mut body = div().flex().flex_col().min_w_0().gap_1();
    let mut flow = FragmentFlow::new(
        reference
            .parts
            .iter()
            .any(|part| matches!(part, BodyPart::Fragment { .. })),
        format!("history-forward-body-{id}-{target}").into(),
        None,
    );
    for (position, part) in reference.parts.iter().enumerate() {
        match part {
            BodyPart::Text { text, range } => flow.markdown_text(
                text,
                range.clone(),
                &reference.markdown,
                palette,
                window,
                None,
            ),
            BodyPart::Inline { text, range } => flow.parts.push(fragments.inline(
                id,
                text,
                (&reference.markdown, range.clone()),
                palette,
                window,
                None,
                None,
            )),
            BodyPart::Preview(preview) => flow.text(
                text_role(palette, TextRole::Body),
                fragments.locale.preview_text(preview).into(),
                window,
            ),
            BodyPart::Fragment {
                slot,
                reference: fragment_reference,
                range,
            } => flow.fragment(
                fragments.render((id, *slot), fragment_reference.as_ref(), palette),
                format!("history-forward-fragment-flow-{id}-{slot}").into(),
                markdown_fragment_style(&reference.markdown, range.clone()),
            ),
            BodyPart::Quote { author, .. } => flow.text(
                text_role(palette, TextRole::Caption),
                author.clone(),
                window,
            ),
            BodyPart::Forward { reference, .. } => {
                body = flow.append_to(body).child(forward_card(
                    id,
                    position,
                    reference.as_ref(),
                    palette,
                    window,
                    fragments,
                ));
            }
        }
    }
    let body = flow
        .append_to(body)
        .debug_selector(move || format!("history-forward-body-{id}-{target}"));
    quote_frame_with_header(palette, QuoteSurface::Message, header, body)
        .py(px(6.))
        .gap(px(2.))
        .id(card_id)
        .debug_selector(move || format!("history-forward-{id}-{target}"))
}

/// Подписи снимка, ширина которых зависит от шрифта в окне.
#[derive(IntoElement)]
struct ForwardHeader {
    row: Uuid,                    // Идентификатор сообщения с карточкой.
    target: Uuid,                 // Идентификатор оригинала.
    author: SharedString,         // Имя автора снимка или нейтральная подпись.
    source: Option<SharedString>, // Чат, из которого сделана пересылка.
    time: Option<SharedString>,   // Местное время оригинала, если оно сохранено.
    palette: Palette,             // Цвета рамки и текста.
}

impl ForwardHeader {
    /// Готовит подписи по метаданным и языку текущего разговора.
    fn new(row: Uuid, forward: &ForwardBody, palette: Palette, locale: Language) -> Self {
        let author = forward.author.trim();
        let author = if author.is_empty() {
            locale.tr("composer.quote")
        } else {
            author
        };
        Self {
            row,
            target: forward.id,
            author: author.replace(['\n', '\r'], " ").into(),
            source: forward
                .source
                .as_ref()
                .map(|source| source.label.replace(['\n', '\r'], " ").into()),
            time: forward.source.as_ref().and_then(|source| {
                LocalTime::system()
                    .compact_stamp(&source.created_at, locale.code())
                    .map(Into::into)
            }),
            palette,
        }
    }
}

impl RenderOnce for ForwardHeader {
    /// Ставит метаданные в одну строку и сокращает подписи по границам графем.
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            row,
            target,
            author,
            source,
            time,
            palette,
        } = self;
        let role = TextRole::Caption;
        let author_palette = Palette {
            text_secondary: palette.focus,
            ..palette
        };
        let author_width = label_width(author_palette, role, &author, window);
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(6.))
            .child(
                ellipsized_label(author_palette, role, author)
                    .w(author_width)
                    .min_w_0(),
            )
            .children(source.map(|source| {
                // Ширина подписи включает внутренний отступ и акцентный разделитель.
                let width = label_width(palette, role, &source, window) + px(6.);
                ellipsized_label(palette, role, source)
                    .w(width)
                    .min_w_0()
                    .pl_1()
                    .border_l_2()
                    .border_color(palette.accent)
            }))
            .children(time.map(|time| {
                let width = label_width(palette, role, &time, window);
                ellipsized_label(palette, role, time)
                    .w(width)
                    .min_w_0()
                    .ml_auto()
                    .debug_selector(move || format!("history-forward-time-{row}-{target}"))
            }))
    }
}

/// Собирает открытый текст и спойлеры между самостоятельными блоками истории.
struct FragmentFlow {
    parts: Vec<AnyElement>,    // Элементы от предыдущей карточки до следующей.
    split_text: bool,          // Слова делятся только при соседстве со спойлерами.
    debug_scope: SharedString, // Уникальная строка для поиска разметки в GPUI-тесте.
    next_run: usize,           // Порядок видимых текстовых элементов внутри этой строки.
    selection: Option<FlowSelection>, // Выделение только в обычном диапазоне между скрытыми элементами.
}

/// Связывает drag мыши с одним безопасным непрерывным диапазоном исходного тела.
struct FlowSelection {
    row: Uuid,                                // Строка, к которой привязано выделение.
    controls: ReplyControls,                  // Состояние выделения строки истории.
    body: SharedString,                       // Исходное тело, которое позже проверит Core.
    safe_ranges: Vec<std::ops::Range<usize>>, // Видимые участки между secret и вложенными карточками.
}

impl FlowSelection {
    /// Находит участок, который целиком покрывает указанный Markdown run.
    fn allowed_range(&self, range: &std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
        self.safe_ranges
            .iter()
            .find(|safe| safe.start <= range.start && range.end <= safe.end)
            .cloned()
    }
}

/// Делит исходное тело по синтаксису, заменённому интерактивными или закрытыми карточками.
fn safe_selection_ranges(parts: &[BodyPart], length: usize) -> Vec<std::ops::Range<usize>> {
    let mut visible = parts
        .iter()
        .filter_map(|part| match part {
            BodyPart::Text { range, .. } | BodyPart::Inline { range, .. } => Some(range.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    visible.sort_by_key(|range| range.start);
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for range in visible {
        let start = range.start.min(length);
        let end = range.end.min(length);
        if start >= end {
            continue;
        }
        if let Some(previous) = ranges.last_mut()
            && previous.end == start
        {
            previous.end = end;
        } else {
            ranges.push(start..end);
        }
    }
    ranges
}

/// Объединяет стили, которые обрамляют место зашифрованного элемента.
#[derive(Default)]
struct FragmentMarkdownStyle {
    bold: bool,   // Strong применяется к надписи кнопки.
    italic: bool, // Наклон применяется к надписи кнопки.
    strike: bool, // Текстовая подпись перечёркивается.
    code: bool,   // Для подписи используется моноширинный шрифт.
}

/// Выбирает действующие стили Markdown для исходного диапазона custom элемента.
fn markdown_fragment_style(
    markdown: &MarkdownDocument,
    range: std::ops::Range<usize>,
) -> FragmentMarkdownStyle {
    markdown
        .formats_in(range)
        .fold(FragmentMarkdownStyle::default(), |mut style, format| {
            style.bold |= format.bold;
            style.italic |= format.italic;
            style.strike |= format.strike;
            style.code |= format.code;
            style
        })
}

impl FragmentFlow {
    /// Готовит поток с учётом того, есть ли в нём встраиваемые фрагменты.
    fn new(split_text: bool, debug_scope: SharedString, selection: Option<FlowSelection>) -> Self {
        Self {
            parts: Vec::new(),
            split_text,
            debug_scope,
            next_run: 0,
            selection,
        }
    }

    /// Готовит selection contract для отдельного inline renderer.
    fn inline_selection(&self, range: std::ops::Range<usize>) -> Option<InlineSelection<'_>> {
        let selection = self.selection.as_ref()?;
        let allowed_range = selection.allowed_range(&range)?;
        Some(InlineSelection {
            controls: &selection.controls,
            body: &selection.body,
            offset: range.start,
            allowed_range: Some(allowed_range),
        })
    }

    /// Измеряет обычную подпись пересылки до того, как flex-строка решит, поместится ли она.
    fn text(&mut self, mut body: Div, text: SharedString, window: &Window) {
        let index = self.next_run;
        self.next_run += 1;
        let selector = format!("history-flow-text-{}-{index}", self.debug_scope);
        let (styled, width) = measure_styled_text(text, [], &mut body, window, None);
        let text = body
            .w(width)
            .min_w_0()
            .max_w_full()
            .flex_shrink_0()
            .child(styled)
            .debug_selector(move || selector.clone())
            .into_any_element();
        self.parts.push(if self.split_text {
            // Служебная подпись остаётся отдельной строкой рядом со спойлерами.
            div().w_full().flex_none().child(text).into_any_element()
        } else {
            text
        });
    }

    /// Рисует текстовые узлы из полного разбора Markdown, вставляя слова между спойлерами.
    fn markdown_text(
        &mut self,
        source: &str,
        range: std::ops::Range<usize>,
        markdown: &MarkdownDocument,
        palette: Palette,
        window: &Window,
        metadata: Option<MessageMetadataSize>,
    ) {
        let mut runs = markdown.visible_runs_in(range.clone());
        if runs.is_empty() && !source.is_empty() {
            runs.push(MarkdownRun {
                source_range: range.clone(),
                content_range: range.clone(),
                text: source.to_owned().into(),
                bold: false,
                italic: false,
                strike: false,
                code: false,
                break_kind: None,
                kind: MarkdownTokenKind::Plain,
            });
        }
        let has_runs = !runs.is_empty();
        let last_text = runs.iter().rposition(|run| !run.text.is_empty());
        for (run_index, run) in runs.into_iter().enumerate() {
            match run.break_kind {
                Some(MarkdownBreak::Soft) => {
                    self.push_markdown_text(" ", &run, None, palette, window, 0);
                    continue;
                }
                Some(MarkdownBreak::Hard) => {
                    let index = self.next_run;
                    self.next_run += 1;
                    let selector = format!("history-markdown-break-{}-{index}", self.debug_scope);
                    self.parts.push(
                        div()
                            .w_full()
                            .h_0()
                            .debug_selector(move || selector.clone())
                            .into_any_element(),
                    );
                    continue;
                }
                Some(MarkdownBreak::Paragraph) => {
                    let index = self.next_run;
                    self.next_run += 1;
                    let selector = format!("history-markdown-break-{}-{index}", self.debug_scope);
                    self.parts.push(
                        div()
                            .w_full()
                            .h(px(6.))
                            .debug_selector(move || selector.clone())
                            .into_any_element(),
                    );
                    continue;
                }
                None => {}
            }
            let chunks = if self.split_text {
                split_whitespace_runs(&run.text)
            } else {
                vec![(0, run.text.as_ref())]
            };
            for (chunk_index, (chunk_offset, chunk)) in chunks.iter().enumerate() {
                let tail = (Some(run_index) == last_text && chunk_index + 1 == chunks.len())
                    .then_some(metadata)
                    .flatten();
                self.push_markdown_text(chunk, &run, tail, palette, window, *chunk_offset);
            }
        }
        if !has_runs {
            if let Some(metadata) = metadata {
                let fallback = MarkdownRun {
                    source_range: range.clone(),
                    content_range: range.clone(),
                    text: source.to_owned().into(),
                    bold: false,
                    italic: false,
                    strike: false,
                    code: false,
                    break_kind: None,
                    kind: MarkdownTokenKind::Plain,
                };
                self.push_markdown_text(source, &fallback, Some(metadata), palette, window, 0);
            }
        }
    }

    /// Добавляет один видимый кусок и присваивает ему последовательный test selector.
    fn push_markdown_text(
        &mut self,
        text: &str,
        run: &MarkdownRun,
        metadata: Option<MessageMetadataSize>,
        palette: Palette,
        window: &Window,
        chunk_offset: usize,
    ) {
        let index = self.next_run;
        self.next_run += 1;
        let selector = format!("history-markdown-run-{}-{index}", self.debug_scope);
        self.parts.push(render_markdown_text(
            text,
            run,
            metadata,
            palette,
            selector.into(),
            window,
            self.selection.as_ref().and_then(|selection| {
                selection.allowed_range(&run.source_range).map(|allowed| {
                    (
                        selection.row,
                        selection.controls.clone(),
                        selection.body.clone(),
                        allowed,
                    )
                })
            }),
            chunk_offset,
        ));
    }

    /// Оставляет следующий спойлер в потоке окружающего текста.
    fn fragment(
        &mut self,
        fragment: AnyElement,
        selector: SharedString,
        style: FragmentMarkdownStyle,
    ) {
        let mut wrapper = div().flex_shrink_0().max_w_full().child(fragment);
        if style.bold {
            wrapper = wrapper.font_weight(FontWeight::BOLD);
        }
        if style.italic {
            wrapper = wrapper.italic();
        }
        if style.strike {
            wrapper = wrapper.line_through();
        }
        if style.code {
            wrapper = wrapper.font_family("monospace");
        }
        self.parts.push(
            wrapper
                .debug_selector(move || selector.to_string())
                .into_any_element(),
        );
    }

    /// Собирает текстовые элементы в общую строку, сохраняя ширину колонки.
    fn append_to(&mut self, body: Div) -> Div {
        let parts = std::mem::take(&mut self.parts);
        if !parts.is_empty() {
            body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .min_w_0()
                    .w_full()
                    .children(parts),
            )
        } else {
            body
        }
    }
}

/// Разбивает видимый текст на группы пробелов и слов для вставки спойлера между ними.
fn split_whitespace_runs(text: &str) -> Vec<(usize, &str)> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut previous_whitespace = None;
    for (index, character) in text.char_indices() {
        let whitespace = character.is_whitespace();
        if previous_whitespace.is_some_and(|previous| previous != whitespace) {
            chunks.push((start, &text[start..index]));
            start = index;
        }
        previous_whitespace = Some(whitespace);
    }
    if start < text.len() {
        chunks.push((start, &text[start..]));
    }
    chunks
}

/// Рисует Markdown и выделяет место для метаданных в последнем фрагменте.
fn render_markdown_text(
    text: &str,
    run: &MarkdownRun,
    metadata: Option<MessageMetadataSize>,
    palette: Palette,
    selector: SharedString,
    window: &Window,
    selection: Option<(Uuid, ReplyControls, SharedString, std::ops::Range<usize>)>,
    chunk_offset: usize,
) -> AnyElement {
    let visible: SharedString = text.to_owned().into();
    let style = HighlightStyle {
        font_weight: run.bold.then_some(FontWeight::BOLD),
        font_style: run.italic.then_some(FontStyle::Italic),
        strikethrough: run.strike.then_some(gpui::StrikethroughStyle {
            thickness: px(1.),
            color: Some(palette.text),
        }),
        background_color: run.code.then_some(palette.surface),
        ..Default::default()
    };
    let highlights = if !text.is_empty() && (run.bold || run.italic || run.strike || run.code) {
        vec![(0..text.len(), style)]
    } else {
        Vec::new()
    };
    let mut body = text_role(palette, TextRole::Body);
    if run.code {
        body = body.font_family("monospace");
    }
    let (styled, width) = measure_styled_text(
        visible.clone(),
        highlights.iter().cloned(),
        &mut body,
        window,
        None,
    );
    let layout = styled.layout().clone();
    let mut element = body
        .when_else(
            metadata.is_some(),
            |element| {
                // Flex переносит фрагмент по ширине его текста, затем отдаёт ему остаток ряда.
                element.flex_basis(width).flex_grow()
            },
            |element| element.w(width),
        )
        .min_w_0()
        .flex_shrink_0()
        .max_w_full()
        .child(if let Some(metadata) = metadata {
            metadata.wrap(styled, visible.clone(), highlights)
        } else {
            styled.into_any_element()
        })
        .debug_selector(move || selector.to_string());
    if let Some((row, controls, body, allowed)) = selection {
        let mouse_layout = layout.clone();
        let mouse_text = visible.clone();
        let drag_layout = layout;
        let drag_text = visible;
        let click_run = run.clone();
        let drag_run = run.clone();
        let click_chunk = text.to_owned();
        let drag_chunk = click_chunk.clone();
        let click_body = body.clone();
        let drag_body = body.clone();
        let drag = controls.clone();
        let click_allowed = allowed.clone();
        let drag_allowed = allowed;
        element = element
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                let display = byte_at(&mouse_layout, &mouse_text, event.position);
                let index = markdown_source_position(
                    &click_body,
                    &click_run,
                    chunk_offset,
                    &click_chunk,
                    display,
                );
                controls.start_selection_in(
                    row,
                    body.clone(),
                    click_allowed.clone(),
                    index,
                    window,
                );
            })
            .on_mouse_move(move |event, window, _| {
                if event.dragging() {
                    let display = byte_at(&drag_layout, &drag_text, event.position);
                    let index = markdown_source_position(
                        &drag_body,
                        &drag_run,
                        chunk_offset,
                        &drag_chunk,
                        display,
                    );
                    drag.extend_selection_in(row, drag_allowed.clone(), index, window);
                }
            });
    }
    element.into_any_element()
}

/// Переводит позицию над видимым куском в границу UTF-8 исходного Markdown.
fn markdown_source_position(
    body: &str,
    run: &MarkdownRun,
    chunk_offset: usize,
    chunk: &str,
    display: usize,
) -> usize {
    let display = clamp_utf8_boundary(chunk, display);
    let run_offset = chunk_offset + display;
    if run.content_range.len() == run.text.len() {
        return run
            .content_range
            .start
            .saturating_add(run_offset)
            .min(run.content_range.end);
    }
    let visible_chars = run
        .text
        .get(..run_offset)
        .map_or(0, |text| text.chars().count());
    let Some(source) = body.get(run.content_range.clone()) else {
        return run.content_range.start;
    };
    source
        .char_indices()
        .nth(visible_chars)
        .map_or(run.content_range.end, |(offset, _)| {
            run.content_range.start + offset
        })
}

/// Поднимает произвольный byte offset к началу ближайшего UTF-8 символа.
fn clamp_utf8_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset = offset.saturating_sub(1);
    }
    offset
}

/// Готовит историю, подтверждённые отправки за её краем и очередь у подтверждённого хвоста.
fn build_rows(
    history: &HistoryWindow,
    outbox: &[OutboxEntry],
    sent: &[HistoryMessage],
    user: Option<Uuid>,
    encryption: Option<&HistoryEncryption>,
    prepared: &mut HashMap<Uuid, CachedBody>,
    local: &LocalTime,
) -> Vec<Row> {
    let mut rows: Vec<_> = history
        .messages
        .iter()
        .map(|message| (message, true))
        .chain(sent.iter().map(|message| (message, false)))
        .map(|(message, in_history)| {
            let own = user.is_some() && message.metadata.author_id == user;
            let (encrypted, text) = match &message.body {
                MessageBody::Markdown(text) => (None, text.as_str()),
                MessageBody::Poll(_) | MessageBody::Call(_) => (None, ""),
                MessageBody::Encrypted { .. } => {
                    let state = encryption
                        .and_then(|encryption| encryption.presentation(message.id))
                        .cloned()
                        .unwrap_or(EncryptedPresentation::Locked);
                    (Some(state), "")
                }
                MessageBody::KeyService { .. } => (None, ""),
            };
            let service = match &message.body {
                MessageBody::KeyService { payload, .. } => Some(match payload {
                    KeyServicePayload::Request {
                        key_uuid,
                        device_id,
                        device_name,
                        ..
                    } => KeyServiceRow::Request {
                        key: *key_uuid,
                        device: device_id.clone(),
                        name: device_name.clone(),
                        answered: false,
                    },
                    KeyServicePayload::Grant { target, .. } => KeyServiceRow::Grant(target.clone()),
                    KeyServicePayload::Reject(target) => KeyServiceRow::Reject(target.clone()),
                    KeyServicePayload::Announced { .. } => KeyServiceRow::Announced,
                }),
                MessageBody::Poll(_) => None,
                _ => None,
            };
            let stamp = local.history_stamp(&message.metadata.created_at);
            let (body, media) =
                prepare_row_body(prepared, message.id, text, in_history, encrypted.is_some());
            // Стикеру нужен доступ к загрузчику медиа, которого нет у кешированной строки текста.
            let plain_text = in_history
                && encrypted.is_none()
                && service.is_none()
                && media.is_empty()
                && body.plain()
                && !matches!(&message.body, MessageBody::Poll(_) | MessageBody::Call(_))
                && standalone_sticker_id(text).is_none();
            let time = stamp.as_ref().map(|local| local.short_time());
            Row {
                id: message.id,
                own,
                author: message.metadata.author_id,
                topic: message.topic_id,
                date: stamp.as_ref().map(|local| local.date),
                body,
                encrypted,
                service,
                starred: in_history && message.starred == Some(true),
                poll_native: message.metadata.native_source == Some(true),
                poll: match &message.body {
                    MessageBody::Poll(payload) => Some(payload.clone()),
                    _ => None,
                },
                call: match &message.body {
                    MessageBody::Call(id) => Some(*id),
                    _ => None,
                },
                retry_send: None,
                plain_text,
                media,
                time: if in_history {
                    RowTime::Sent(time)
                } else {
                    RowTime::AwaitingPage(time)
                },
                delivery: own.then_some(DeliveryMark::Sent),
                starts_day: false,
                unread_marker: false,
                starts_group: false,
                ends_group: false,
            }
        })
        .collect();
    if shows_outbox(history, sent) {
        let mut seen: HashSet<_> = rows.iter().map(|row| row.id).collect();
        rows.extend(
            outbox
                .iter()
                .filter(|entry| seen.insert(entry.snapshot.public_id))
                .map(|entry| {
                    let id = entry.snapshot.public_id;
                    let encrypted = entry.snapshot.body.markdown().is_none();
                    let state = encrypted.then(|| {
                        encryption
                            .and_then(|scope| scope.presentation(id))
                            .cloned()
                            .unwrap_or(EncryptedPresentation::Locked)
                    });
                    let retry_send = (encrypted
                        && matches!(
                            entry.status,
                            DeliveryStatus::Unknown
                                | DeliveryStatus::Blocked(_)
                                | DeliveryStatus::Rejected(_)
                        ))
                    .then_some(entry.snapshot.canonical_id);
                    let (body, media) = prepare_row_body(
                        prepared,
                        entry.snapshot.public_id,
                        entry.snapshot.body.markdown().unwrap_or_default(),
                        false,
                        encrypted,
                    );
                    Row {
                        id,
                        own: true,
                        author: user,
                        topic: entry.snapshot.topic_id,
                        date: None,
                        body,
                        encrypted: state,
                        service: None,
                        starred: false,
                        poll_native: false,
                        poll: None,
                        call: None,
                        retry_send,
                        plain_text: false,
                        media,
                        time: RowTime::Pending(delivery_caption_key(entry.status)),
                        delivery: Some(match entry.status {
                            DeliveryStatus::Waiting | DeliveryStatus::Sending => {
                                DeliveryMark::Pending
                            }
                            DeliveryStatus::Unknown => DeliveryMark::Unknown,
                            DeliveryStatus::Blocked(_) | DeliveryStatus::Rejected(_) => {
                                DeliveryMark::Failed
                            }
                        }),
                        starts_day: false,
                        unread_marker: false,
                        starts_group: false,
                        ends_group: false,
                    }
                }),
        );
    }
    service_rows::reconcile_answers(&mut rows);
    for ix in 0..rows.len() {
        let previous = ix.checked_sub(1).and_then(|previous| rows.get(previous));
        let current = &rows[ix];
        let starts_day =
            current.date.is_some() && previous.is_none_or(|row| row.date != current.date);
        let starts_group = previous.is_none_or(|row| !row.joins(current));
        let ends_group = rows.get(ix + 1).is_none_or(|row| !row.joins(current));
        let current = &mut rows[ix];
        current.starts_day = starts_day;
        current.starts_group = starts_group;
        current.ends_group = ends_group;
    }
    rows
}

/// Переиспользует разбор того же UUID, тела и вида строки после новой страницы или события.
fn prepare_row_body(
    cache: &mut HashMap<Uuid, CachedBody>,
    id: Uuid,
    text: &str,
    confirmed: bool,
    encrypted: bool,
) -> (Rc<Body>, Vec<MediaReference>) {
    if let Some(previous) = cache.get(&id).filter(|row| {
        row.confirmed == confirmed && row.encrypted == encrypted && row.body.text.as_ref() == text
    }) {
        return (previous.body.clone(), previous.media.clone());
    }
    let media = if !encrypted {
        media_references(text)
    } else {
        Vec::new()
    };
    let body = Rc::new(Body::new(text, &media));
    cache.insert(
        id,
        CachedBody {
            body: body.clone(),
            media: media.clone(),
            confirmed,
            encrypted,
        },
    );
    (body, media)
}

/// Даёт пояснение к сбою или неизвестному исходу. При отправке хватает значка часов.
fn delivery_caption_key(status: DeliveryStatus) -> Option<&'static str> {
    match status {
        DeliveryStatus::Waiting | DeliveryStatus::Sending => None,
        DeliveryStatus::Unknown => Some("desktop.messenger.history.deliveryUnknown"),
        DeliveryStatus::Blocked(SendBlock::AccessLost) => {
            Some("desktop.messenger.history.deliveryNoAccess")
        }
        DeliveryStatus::Blocked(SendBlock::EncryptionUnavailable) => {
            Some("desktop.messenger.history.deliveryPlaintextUnavailable")
        }
        DeliveryStatus::Rejected(_) => Some("desktop.messenger.history.deliveryRejected"),
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    /// Очередь и отправка отображают значок без подписи, а сбои сохраняют пояснение.
    #[test]
    fn pending_delivery_has_no_caption() {
        for status in [DeliveryStatus::Waiting, DeliveryStatus::Sending] {
            assert!(
                RowTime::Pending(delivery_caption_key(status))
                    .caption(Language::Ru)
                    .is_none()
            );
        }
        for status in [DeliveryStatus::Unknown, DeliveryStatus::Rejected(Some(400))] {
            assert!(
                RowTime::Pending(delivery_caption_key(status))
                    .caption(Language::Ru)
                    .is_some()
            );
        }
    }

    /// Выделяемые участки останавливаются на обеих сторонах каждого secret fragment.
    #[test]
    fn safe_selection_ranges_exclude_secret_source_ranges() {
        let parts = [
            BodyPart::Text {
                text: "До ".into(),
                range: 0..5,
            },
            BodyPart::Fragment {
                slot: 0,
                reference: None,
                range: 5..13,
            },
            BodyPart::Text {
                text: " после".into(),
                range: 13..24,
            },
        ];

        assert_eq!(safe_selection_ranges(&parts, 24), vec![0..5, 13..24]);
    }

    /// Переводит указатель по кириллице только на границы символов исходного Markdown.
    #[test]
    fn markdown_selection_maps_utf8_boundaries() {
        let text: SharedString = "привет".into();
        let run = MarkdownRun {
            source_range: 0..text.len(),
            content_range: 0..text.len(),
            text: text.clone(),
            bold: false,
            italic: false,
            strike: false,
            code: false,
            break_kind: None,
            kind: MarkdownTokenKind::Plain,
        };

        assert_eq!(markdown_source_position(&text, &run, 4, "ивет", 2), 6);
        assert_eq!(markdown_source_position(&text, &run, 4, "ивет", 1), 4);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod time_tests {
    use super::*;
    use crate::gpui_client::conversation::history_fixtures::fixture_rows;
    use workspace_core::storage::{HistoryEdge, HistoryScope, HistoryTime};

    /// Группирует сообщения по полуночи читателя и сохраняет серверный порядок строк.
    #[test]
    fn groups_history_by_the_readers_day() {
        let scope = HistoryScope {
            stream_id: Uuid::from_u128(2001),
            topic_id: Some(Uuid::from_u128(2002)),
        };
        let mut messages = fixture_rows(scope, 1, 3);
        for (message, utc) in messages.iter_mut().zip([
            "2026-12-31T20:59:00Z",
            "2026-12-31T21:00:00Z",
            "2027-01-01T00:01:00Z",
        ]) {
            message.metadata.author_id = Some(Uuid::from_u128(900));
            message.metadata.created_at = HistoryTime::parse(utc).unwrap();
        }
        let history = HistoryWindow {
            id: 1,
            scope,
            messages,
            older: HistoryEdge::End,
            newer: HistoryEdge::End,
            needs_refresh: false,
        };
        let local = LocalTime::for_test("Europe/Moscow");
        let rows = build_rows(&history, &[], &[], None, None, &mut HashMap::new(), &local);
        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [1, 2, 3].map(Uuid::from_u128)
        );
        assert_eq!(
            rows.iter().map(|row| row.starts_day).collect::<Vec<_>>(),
            [true, true, false]
        );
        assert!(rows[1].starts_group);
        assert!(!rows[2].starts_group);
        for (row, time) in rows.iter().zip(["23:59", "00:00", "03:01"]) {
            assert_eq!(row.time.caption(Language::Ru).unwrap().as_ref(), time);
        }
    }
}
