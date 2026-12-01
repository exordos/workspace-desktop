//! Показывает демонстрационные почтовые ящики и список писем без сетевых операций.
//! Здесь находятся локальное состояние, действия выбора и события открытия или создания письма.

#[cfg(all(test, feature = "gpui-test"))]
mod folder_tests;
pub(super) mod message_list;
pub(super) mod message_row;
pub(super) mod sidebar;
#[cfg(all(test, feature = "gpui-test"))]
mod tests;

use chrono::{Days, NaiveDate};
use std::collections::{HashMap, HashSet};

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, Subscription, Window, div,
    prelude::*, px,
};

use crate::gpui_client::{
    preferences::Language,
    ui::{
        Avatar, AvatarSize, Button, ButtonAppearance, Icon, Palette, TextInput, TextInputChanged,
        TextInputSubmitted, animation::Motion, checkbox::Checkbox,
    },
};

/// Данные выбранного демонстрационного письма для экрана чтения.
#[derive(Clone, Debug)]
pub(super) struct MailOpenRequest {
    pub id: &'static str, // Постоянный идентификатор примера.
    pub sender: String,   // Имя отправителя.
    pub address: String,  // Адрес отправителя.
    pub subject: String,  // Тема письма.
    pub preview: String,  // Короткий текст в списке.
    pub time: String,     // Подпись времени примера.
    pub body: String,     // Текст для демонстрационного чтения.
    pub read: bool,       // Письмо прочитано.
    pub starred: bool,    // Письмо добавлено в избранное.
}

/// Намерения пользователя, которые обрабатывает оболочка почты.
pub(super) enum MailInboxEvent {
    Open(MailOpenRequest), // Открыть конкретное письмо.
    Compose,               // Открыть новое письмо.
    FolderChanged,         // Открыть выбранную папку.
}

/// Папка назначения для демонстрационного переноса письма.
#[derive(Clone, Copy, Debug)]
pub(super) enum MailDestination {
    Archive, // Архив текущего ящика.
    Spam,    // Спам текущего ящика.
    Trash,   // Корзина текущего ящика.
}
/// Преобразует назначение в папку текущего демонстрационного ящика.
impl MailDestination {
    /// Возвращает номер соответствующей стандартной папки.
    fn folder(self) -> usize {
        match self {
            Self::Archive => 4,
            Self::Spam => 5,
            Self::Trash => 6,
        }
    }
}
/// Одна строка фиксированного набора и её локальные отметки.
#[derive(Clone)]
struct Sample {
    request: MailOpenRequest,    // Данные для списка и чтения.
    mailbox: usize,              // Номер ящика, к которому относится письмо.
    folder: usize,               // Номер обычной папки.
    date: NaiveDate,             // Местный календарный день письма.
    unread: bool,                // Письмо ещё не открывали.
    starred: bool,               // Письмо добавлено в избранное.
    thread_count: Option<usize>, // Число писем в цепочке или None для одиночного письма.
}

/// Одна папка ящика с её названием, значком и устойчивым фокусом.
struct MailFolder {
    title: String,      // Готовое название на языке аккаунта.
    icon: Icon,         // Значок в строке папки.
    focus: FocusHandle, // Фокус этой строки при изменении списка.
}

/// Состояние боковой панели, поиска и выбора демонстрационной почты.
pub(super) struct MailInbox {
    language: Language,                            // Язык аккаунта для всех подписей.
    search: Entity<TextInput>,                     // Поле поиска по видимому набору.
    folder_input: Entity<TextInput>,               // Имя новой локальной папки.
    _subscriptions: Vec<Subscription>, // Подписки поддерживают обновление экрана при вводе.
    expanded: [bool; 4],               // Раскрытые группы двух ящиков.
    mailbox: usize,                    // Текущий ящик.
    folder: usize,                     // Текущая папка внутри ящика.
    folders: Vec<Vec<MailFolder>>,     // Все папки каждого ящика в порядке отображения.
    creating_for: Option<usize>,       // Ящик формы создания или None, если форма закрыта.
    unread_only: bool,                 // Оставить только непрочитанные письма.
    advanced: bool,                    // Показываются дополнительные локальные фильтры.
    starred_only: bool,                // Оставить только избранные письма.
    selecting: bool,                   // Включён режим выбора нескольких строк.
    selected: HashSet<&'static str>,   // Выбранные стабильные ID текущего списка.
    samples: Vec<Sample>,              // Демонстрационные письма с изменяемыми отметками.
    today: NaiveDate,                  // Местный день демонстрационного набора для группировки.
    compose_focus: FocusHandle,        // Фокус создания письма.
    mailbox_focus: Vec<FocusHandle>,   // Фокус заголовков ящиков.
    add_focus: Vec<FocusHandle>,       // Фокус создания папки в каждом ящике.
    save_focus: FocusHandle,           // Фокус сохранения новой папки.
    filter_focus: Vec<FocusHandle>,    // Фокус фильтров списка.
    clear_focus: FocusHandle,          // Фокус очистки поиска.
    advanced_focus: FocusHandle,       // Фокус раскрытия фильтров.
    mode_focus: FocusHandle,           // Фокус режима выбора.
    starred_focus: FocusHandle,        // Фокус фильтра избранного.
    select_all_focus: FocusHandle,     // Фокус выбора всех видимых строк.
    bulk_focus: Vec<FocusHandle>,      // Фокус массовых действий.
    row_focus: HashMap<&'static str, FocusHandle>, // Фокус по постоянному ID письма.
}

impl EventEmitter<MailInboxEvent> for MailInbox {}

impl MailInbox {
    /// Создаёт независимое состояние демонстрационного списка.
    pub(super) fn new(language: Language, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextInput::new("mail-search", language.tr("mail.inbox.search"), false, cx).unframed()
        });
        let folder_input = cx.new(|cx| {
            TextInput::new(
                "mail-folder-name",
                language.tr("mail.inbox.folderName"),
                false,
                cx,
            )
        });
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&search, |this, _, _: &TextInputChanged, cx| {
            this.selected.clear();
            cx.notify();
        }));
        subscriptions.push(
            cx.subscribe(&folder_input, |this, _, _: &TextInputSubmitted, cx| {
                this.create_folder(cx);
            }),
        );
        let samples = samples();
        let focus = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
        let row_focus = samples
            .iter()
            .map(|sample| (sample.request.id, focus(cx)))
            .collect();
        Self {
            language,
            search,
            folder_input,
            _subscriptions: subscriptions,
            expanded: [true, true, false, false],
            mailbox: 0,
            folder: 0,
            folders: (0..4)
                .map(|_| {
                    [
                        ("mail.inbox.inbox", Icon::MailInbox),
                        ("mail.inbox.starred", Icon::MailStar),
                        ("mail.inbox.sent", Icon::MailSend),
                        ("mail.inbox.drafts", Icon::MailDraft),
                        ("mail.inbox.archive", Icon::MailInventory),
                        ("mail.inbox.spam", Icon::MailReport),
                        ("mail.inbox.trash", Icon::MailDelete),
                    ]
                    .into_iter()
                    .map(|(key, icon)| MailFolder {
                        title: language.tr(key).to_owned(),
                        icon,
                        focus: focus(cx),
                    })
                    .collect()
                })
                .collect(),
            creating_for: None,
            unread_only: false,
            advanced: false,
            starred_only: false,
            selecting: false,
            selected: HashSet::new(),
            samples,
            today: fixture_today(),
            compose_focus: focus(cx),
            mailbox_focus: (0..4).map(|_| focus(cx)).collect(),
            add_focus: (0..4).map(|_| focus(cx)).collect(),
            save_focus: focus(cx),
            filter_focus: (0..2).map(|_| focus(cx)).collect(),
            clear_focus: focus(cx),
            advanced_focus: focus(cx),
            mode_focus: focus(cx),
            starred_focus: focus(cx),
            select_all_focus: focus(cx),
            bulk_focus: (0..6).map(|_| focus(cx)).collect(),
            row_focus,
        }
    }

    /// Возвращает письма текущей папки, подходящие под локальные фильтры.
    fn visible(&self, app: &App) -> Vec<Sample> {
        let query = self.search.read(app).text().trim().to_lowercase();
        self.samples
            .iter()
            .filter(|sample| {
                sample.mailbox == self.mailbox
                    && (if self.folder == 1 {
                        sample.starred
                    } else {
                        sample.folder == self.folder
                    })
                    && (!self.unread_only || sample.unread)
                    && (!self.starred_only || sample.starred)
                    && (query.is_empty()
                        || format!(
                            "{} {} {} {}",
                            sample.request.sender,
                            sample.request.address,
                            sample.request.subject,
                            sample.request.preview
                        )
                        .to_lowercase()
                        .contains(&query))
            })
            .cloned()
            .collect()
    }

    /// Переключает папку и убирает выбор, относящийся к предыдущему списку.
    fn select_folder(&mut self, mailbox: usize, folder: usize, cx: &mut Context<Self>) {
        self.creating_for = None;
        self.folder_input.update(cx, |input, cx| input.clear(cx));
        self.mailbox = mailbox;
        self.folder = folder;
        self.selecting = false;
        self.selected.clear();
        cx.emit(MailInboxEvent::FolderChanged);
        cx.notify();
    }

    /// Создаёт непустую папку в активном ящике и открывает её.
    fn create_folder(&mut self, cx: &mut Context<Self>) {
        let Some(mailbox) = self.creating_for else {
            return;
        };
        let name = self.folder_input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.folders[mailbox].push(MailFolder {
            title: name,
            icon: Icon::Folder,
            focus: cx.focus_handle().tab_stop(true),
        });
        let folder = self.folders[mailbox].len() - 1;
        self.select_folder(mailbox, folder, cx);
    }

    /// Открывает письмо или меняет его выбор в зависимости от режима.
    fn activate_message(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.selecting {
            if !self.selected.insert(id) {
                self.selected.remove(id);
            }
        } else if let Some(sample) = self
            .samples
            .iter_mut()
            .find(|sample| sample.request.id == id)
        {
            sample.request.read = !sample.unread;
            sample.request.starred = sample.starred;
            cx.emit(MailInboxEvent::Open(sample.request.clone()));
        }
        cx.notify();
    }

    /// Применяет отметки, изменённые в экране чтения.
    pub(super) fn set_marks(
        &mut self,
        id: &str,
        read: bool,
        starred: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(sample) = self
            .samples
            .iter_mut()
            .find(|sample| sample.request.id == id)
        {
            sample.unread = !read;
            sample.starred = starred;
            sample.request.read = read;
            sample.request.starred = starred;
            cx.notify();
        }
    }

    /// Перемещает одно письмо в папку его ящика и убирает старый выбор.
    pub(super) fn move_message(
        &mut self,
        id: &str,
        destination: MailDestination,
        cx: &mut Context<Self>,
    ) {
        if let Some(sample) = self
            .samples
            .iter_mut()
            .find(|sample| sample.request.id == id)
        {
            sample.folder = destination.folder();
            self.selected.remove(sample.request.id);
            cx.notify();
        }
    }
}

/// Готовит несколько писем с разными группами и состояниями для галереи.
fn samples() -> Vec<Sample> {
    let mut samples: Vec<Sample> = [("demo-1", "Анна Смирнова", "anna@example.com", "Обновление проекта", "Здравствуйте! Делюсь последними новостями по проекту.", "12:45", 0, true, true),
     ("demo-2", "Иван Петров", "ivan@example.com", "Встреча на этой неделе", "Добрый день! Давайте обсудим детали встречи.", "10:20", 0, true, false),
     ("demo-3", "Команда Workspace", "team@example.com", "Материалы и документы", "Подготовили материалы для совместной работы.", "Вчера", 1, false, false),
     ("demo-4", "Мария", "maria@example.com", "Очень длинная тема письма для проверки отображения в узкой области списка и переполнения текста", "Дополнительные сведения о письме и его содержимом.", "Пн", 2, false, true),
     ("demo-5", "Support", "support@example.com", "Welcome", "Your account is ready.", "09:00", 0, true, false)]
        .into_iter().enumerate().map(|(index, (id, sender, address, subject, preview, time, group, unread, starred))| Sample { request: MailOpenRequest { id, sender: sender.into(), address: address.into(), subject: subject.into(), preview: preview.into(), time: time.into(), body: preview.into(), read: !unread, starred }, mailbox: usize::from(index == 4), folder: 0, date: fixture_today().checked_sub_days(Days::new(match group { 0 => 0, 1 => 1, _ => 4 })).unwrap(), unread, starred, thread_count: None }).collect();
    // Архив первого ящика повторяет плотность и группы писем из макета.
    let archive = [
        (
            "archive-01",
            "Алексей Смирнов",
            "Дизайн-ревью Workspace",
            "Собрал повестку на завтрашнее дизайн-ревью",
            "10:24",
            0,
            Some(2),
            true,
            true,
        ),
        (
            "archive-02",
            "Дарья Волкова",
            "Обновление проекта",
            "Подготовила материалы для обсуждения",
            "09:42",
            0,
            Some(15),
            false,
            false,
        ),
        (
            "archive-03",
            "Иван Петров",
            "Встреча команды",
            "Отправляю детали встречи",
            "09:15",
            0,
            None,
            false,
            false,
        ),
        (
            "archive-04",
            "Мария Орлова",
            "Документы",
            "Все документы готовы к проверке",
            "08:30",
            0,
            Some(3),
            false,
            false,
        ),
        (
            "archive-05",
            "Ольга Соколова",
            "Новые материалы",
            "Посмотрите обновлённые материалы",
            "Вчера",
            1,
            None,
            false,
            false,
        ),
        (
            "archive-06",
            "Команда Workspace",
            "План на неделю",
            "Собрали задачи на следующую неделю",
            "Вчера",
            1,
            Some(6),
            false,
            true,
        ),
        (
            "archive-07",
            "Андрей Морозов",
            "Комментарии к проекту",
            "Добавил несколько комментариев",
            "Вчера",
            1,
            None,
            false,
            false,
        ),
        (
            "archive-08",
            "Елена Павлова",
            "Согласование",
            "Подтверждаю согласованные изменения",
            "Вчера",
            1,
            None,
            false,
            false,
        ),
        (
            "archive-09",
            "Николай Иванов",
            "Итоги встречи",
            "Делюсь итогами нашей встречи",
            "Пн",
            2,
            None,
            false,
            false,
        ),
        (
            "archive-10",
            "Светлана Кузнецова",
            "Рабочие вопросы",
            "Спасибо за ответы и помощь",
            "Пн",
            2,
            None,
            false,
            false,
        ),
    ];
    samples.extend(archive.into_iter().map(
        |(id, sender, subject, preview, time, group, thread_count, unread, starred)| {
            Sample {
                request: MailOpenRequest {
                    id,
                    sender: sender.into(),
                    address: "archive@example.com".into(),
                    subject: subject.into(),
                    preview: preview.into(),
                    time: time.into(),
                    body: preview.into(),
                    read: !unread,
                    starred,
                },
                mailbox: 0,
                folder: 4,
                date: fixture_today()
                    .checked_sub_days(Days::new(match group {
                        0 => 0,
                        1 => 1,
                        _ => 4,
                    }))
                    .unwrap(),
                unread,
                starred,
                thread_count,
            }
        },
    ));
    // Отдельный ящик содержит достаточно строк для проверки прокрутки в обычном окне.
    let ids = [
        "scroll-01",
        "scroll-02",
        "scroll-03",
        "scroll-04",
        "scroll-05",
        "scroll-06",
        "scroll-07",
        "scroll-08",
        "scroll-09",
        "scroll-10",
        "scroll-11",
        "scroll-12",
        "scroll-13",
        "scroll-14",
        "scroll-15",
        "scroll-16",
        "scroll-17",
        "scroll-18",
        "scroll-19",
        "scroll-20",
        "scroll-21",
        "scroll-22",
        "scroll-23",
        "scroll-24",
    ];
    samples.extend(ids.into_iter().enumerate().map(|(index, id)| {
        let unread = index % 3 == 0;
        Sample {
            request: MailOpenRequest {
                id,
                sender: "Projects Team".into(),
                address: "projects@example.com".into(),
                subject: format!("Project update {}", index + 1),
                preview: "Notes and materials for the next meeting.".into(),
                time: "10:30".into(),
                body: "Notes and materials for the next meeting.".into(),
                read: !unread,
                starred: false,
            },
            mailbox: 2,
            folder: 0,
            date: fixture_today()
                .checked_sub_days(Days::new((index / 8) as u64))
                .unwrap(),
            unread,
            starred: false,
            thread_count: None,
        }
    }));
    samples
}

/// Возвращает опорный календарный день фиксированных данных галереи.
fn fixture_today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 28).expect("верная дата примера")
}

/// Сравнивает местные календарные дни, не длительность между моментами.
fn day_group(date: NaiveDate, today: NaiveDate) -> usize {
    if date >= today {
        0
    } else if today.signed_duration_since(date).num_days() == 1 {
        1
    } else {
        2
    }
}
