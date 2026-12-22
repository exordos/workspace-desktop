//! Показывает короткое временное сообщение поверх текущего содержимого окна.
//! Здесь описаны модель тоста, его четыре угловые позиции и общий хост с таймером.

use std::{collections::VecDeque, rc::Rc, time::Duration};

use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Stateful, Task, Window,
    div, prelude::*, px,
};

use super::{Button, ButtonAppearance, Icon, Palette, TextRole, label, popup};
use crate::gpui_client::{contracts::AccountSession, preferences::Preferences};

const TOAST_GAP: Pixels = px(12.);
const TOAST_MAX_WIDTH: Pixels = px(460.);
const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(5);

/// Угол, в котором хост размещает единственный активный тост.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToastPosition {
    #[default]
    TopLeft, // Вверху слева от области, выделенной для хоста.
    TopRight,     // Вверху справа от области, выделенной для хоста.
    BottomLeft,   // Внизу слева от области, выделенной для хоста.
    BottomRight,  // Внизу справа от области, выделенной для хоста.
    TopCenter,    // Вверху по центру.
    BottomCenter, // Внизу по центру.
}

/// Разделяет ключи сообщений разных владельцев.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationKey {
    MessageNavigation(u64), // Версия перехода к сообщению.
    Example(u64),           // Состояние примера галереи.
}

/// Смысл сообщения для выбора цвета карточки.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NotificationTone {
    #[default]
    Info, // Обычная информация.
    Success, // Действие завершилось успешно.
    Warning, // Состояние требует внимания.
    Error,   // Действие завершилось ошибкой.
}

/// Действие, которое тост может показать рядом с сообщением.
#[derive(Clone)]
pub struct ToastAction {
    pub label: SharedString, // Короткая подпись кнопки действия.
    pub target: Rc<dyn Fn(&mut Window, &mut App)>, // Действие, которое определяет экран.
}

/// Сообщение, его расположение, срок показа и необязательное действие.
#[derive(Clone)]
pub struct Toast {
    pub message: SharedString,   // Короткий текст, который видит пользователь.
    pub position: ToastPosition, // Угол хоста, в котором появится сообщение.
    pub action: Option<ToastAction>, // Действие сообщения или None, если кнопка не нужна.
    pub duration: Duration,      // Время показа до автоматического закрытия.
    pub key: Option<NotificationKey>, // Ключ заменяет предыдущую карточку той же операции.
    pub tone: NotificationTone,  // Смысл сообщения.
    pub session: Option<AccountSession>, // Вход, которому принадлежит сообщение, или None для окна.
    pub persistent: bool,        // Карточка остаётся до закрытия или отмены операции.
}

impl Toast {
    /// Создаёт тост со стандартным сроком показа в пять секунд.
    pub fn new(message: impl Into<SharedString>, position: ToastPosition) -> Self {
        Self {
            message: message.into(),
            position,
            action: None,
            duration: DEFAULT_TOAST_DURATION,
            key: None,
            tone: NotificationTone::Info,
            session: None,
            persistent: false,
        }
    }

    /// Добавляет действие, которое будет вызвано экраном после нажатия кнопки.
    pub fn with_action(mut self, action: ToastAction) -> Self {
        self.action = Some(action);
        self
    }

    /// Привязывает карточку к операции до её завершения или отмены.
    pub fn with_key(mut self, key: NotificationKey) -> Self {
        self.key = Some(key);
        self
    }

    /// Выбирает оформление по смыслу сообщения.
    pub fn with_tone(mut self, tone: NotificationTone) -> Self {
        self.tone = tone;
        self
    }

    /// Привязывает сообщение к конкретному входу.
    pub fn for_session(mut self, session: AccountSession) -> Self {
        self.session = Some(session);
        self
    }

    /// Оставляет карточку до явного закрытия.
    pub fn persistent(mut self) -> Self {
        self.persistent = true;
        self
    }

    /// Задаёт срок показа до автоматического закрытия.
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }
}

/// Форма сообщения внутри окна.
pub enum NotificationSpec {
    Toast(Toast), // Временная карточка или карточка с действием.
    Banner {
        key: NotificationKey,
        message: SharedString,
        tone: NotificationTone,
    }, // Состояние под шапкой.
}

/// Одна карточка с собственной ревизией и отменяемым таймером.
struct Entry {
    toast: Toast,            // Данные карточки.
    revision: u64,           // Защищает от старых действий и таймеров.
    timer: Option<Task<()>>, // Таймер видимости или ожидания.
}

/// Хранит видимые карточки и очередь окна.
pub struct ToastHost {
    banner: Option<(NotificationKey, SharedString, NotificationTone)>, // Единственное состояние окна.
    visible: Vec<Entry>,      // До двух карточек одновременно.
    pending: VecDeque<Entry>, // Ожидающие карточки в порядке поступления.
    revision: u64,            // Счётчик версий карточек.
}

impl ToastHost {
    /// Создаёт пустой хост.
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            banner: None,
            visible: Vec::new(),
            pending: VecDeque::new(),
            revision: 0,
        }
    }

    /// Принимает сообщение оболочки и выбирает форму показа.
    pub fn notify(&mut self, spec: NotificationSpec, cx: &mut Context<Self>) {
        match spec {
            NotificationSpec::Toast(toast) => self.show(toast, cx),
            NotificationSpec::Banner { key, message, tone } => {
                self.banner = Some((key, message, tone));
                cx.notify();
            }
        }
    }

    /// Возвращает баннер для размещения в потоке под шапкой.
    pub fn banner(&self, palette: Palette) -> Option<Div> {
        self.banner
            .as_ref()
            .map(|(_, message, tone)| super::window_banner(palette, message.clone(), *tone))
    }

    /// Показывает карточку или ставит её в очередь.
    pub fn show(&mut self, toast: Toast, cx: &mut Context<Self>) {
        let session = &toast.session;
        let slot = toast.key.and_then(|key| {
            self.visible
                .iter()
                .position(|entry| entry.toast.key == Some(key) && &entry.toast.session == session)
        });
        let pending_slot = toast.key.and_then(|key| {
            self.pending
                .iter()
                .position(|entry| entry.toast.key == Some(key) && &entry.toast.session == session)
        });
        if let Some(index) = slot {
            self.visible.remove(index);
            self.revision = self.revision.wrapping_add(1);
            let revision = self.revision;
            let mut entry = Entry {
                toast,
                revision,
                timer: None,
            };
            if entry.toast.persistent {
                self.visible.retain(|other| !other.toast.persistent);
                self.pending.retain(|other| !other.toast.persistent);
            }
            let index = index.min(self.visible.len());
            self.activate_at(&mut entry, cx);
            self.visible.insert(index, entry);
            self.promote(cx);
            cx.notify();
            return;
        }
        if let Some(index) = pending_slot {
            self.pending.remove(index);
        }
        if toast.persistent {
            self.visible.retain(|entry| !entry.toast.persistent);
            self.pending.retain(|entry| !entry.toast.persistent);
        }
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        let entry = Entry {
            toast,
            revision,
            timer: None,
        };
        if let Some(index) = pending_slot {
            let mut entry = entry;
            self.start_wait_timer(&mut entry, cx);
            self.pending.insert(index.min(self.pending.len()), entry);
        } else if self.visible.len() < 2 {
            self.activate(entry, cx);
        } else {
            if self.pending.len() == 4 {
                self.pending.pop_front();
            }
            let mut entry = entry;
            self.start_wait_timer(&mut entry, cx);
            self.pending.push_back(entry);
        }
        self.promote(cx);
        cx.notify();
    }

    /// Заполняет свободные места ожидающими карточками.
    fn promote(&mut self, cx: &mut Context<Self>) {
        while self.visible.len() < 2 {
            let Some(entry) = self.pending.pop_front() else {
                break;
            };
            self.activate(entry, cx);
        }
    }

    /// Ограничивает ожидание временной карточки.
    fn start_wait_timer(&mut self, entry: &mut Entry, cx: &mut Context<Self>) {
        if !entry.toast.persistent {
            let revision = entry.revision;
            let timer = cx.background_executor().timer(Duration::from_secs(10));
            entry.timer = Some(cx.spawn(async move |host, cx| {
                timer.await;
                let _ = host.update(cx, |host, cx| {
                    host.pending.retain(|entry| entry.revision != revision);
                    cx.notify();
                });
            }));
        }
    }

    /// Запускает срок видимости карточки.
    fn activate(&mut self, mut entry: Entry, cx: &mut Context<Self>) {
        self.activate_at(&mut entry, cx);
        self.visible.push(entry);
    }

    /// Настраивает таймер перед размещением карточки.
    fn activate_at(&mut self, entry: &mut Entry, cx: &mut Context<Self>) {
        entry.timer.take();
        if !entry.toast.persistent {
            let revision = entry.revision;
            let timer = cx.background_executor().timer(entry.toast.duration);
            entry.timer = Some(cx.spawn(async move |host, cx| {
                timer.await;
                let _ = host.update(cx, |host, cx| host.close_revision(revision, cx));
            }));
        }
    }

    /// Закрывает конкретную версию и показывает следующую карточку.
    fn close_revision(&mut self, revision: u64, cx: &mut Context<Self>) -> bool {
        let Some(index) = self
            .visible
            .iter()
            .position(|entry| entry.revision == revision)
        else {
            return false;
        };
        self.visible.remove(index);
        self.promote(cx);
        cx.notify();
        true
    }

    /// Убирает карточки прежнего входа вместе с ожидающими сообщениями.
    pub fn retain_session(&mut self, session: Option<&AccountSession>, cx: &mut Context<Self>) {
        let matches = |entry: &Entry| {
            entry
                .toast
                .session
                .as_ref()
                .is_none_or(|owner| Some(owner) == session)
        };
        self.pending.retain(matches);
        self.visible.retain(matches);
        self.promote(cx);
        cx.notify();
    }

    /// Закрывает все карточки окна.
    pub fn dismiss(host: &Entity<Self>, app: &mut App) {
        host.update(app, |host, cx| {
            host.visible.clear();
            host.pending.clear();
            cx.notify();
        });
    }

    /// Снимает карточки указанной операции, включая очередь.
    pub fn dismiss_key(&mut self, key: NotificationKey, cx: &mut Context<Self>) {
        if self
            .banner
            .as_ref()
            .is_some_and(|(current, _, _)| *current == key)
        {
            self.banner = None;
        }
        self.pending.retain(|entry| entry.toast.key != Some(key));
        let revisions: Vec<_> = self
            .visible
            .iter()
            .filter(|entry| entry.toast.key == Some(key))
            .map(|entry| entry.revision)
            .collect();
        for revision in revisions {
            self.close_revision(revision, cx);
        }
        cx.notify();
    }

    /// Добавляет хост как absolute-слой внутри области окна, свободной от заголовка.
    ///
    /// `top` и `bottom` задают отступы от границ родительской области; передайте высоту
    /// оконной полосы и TopBar сверху, а при необходимости — высоту редактора снизу.
    pub fn frame(host: Entity<Self>, top: Pixels, bottom: Pixels) -> Div {
        div()
            .absolute()
            .top(top)
            .bottom(bottom)
            .left_0()
            .right_0()
            .child(host)
    }

    /// Рисует карточку в выбранном углу без захвата фокуса.
    fn render_toast(
        &self,
        toast: &Toast,
        revision: u64,
        palette: Palette,
        language: crate::gpui_client::i18n::Language,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut card = div()
            .id(("workspace-toast", revision))
            .debug_selector(|| "workspace-toast".into())
            .flex()
            .items_center()
            .gap_2()
            .max_w(TOAST_MAX_WIDTH)
            .min_w_0()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(match toast.tone {
                NotificationTone::Info => palette.border,
                NotificationTone::Success => palette.presence_online,
                NotificationTone::Warning => palette.presence_away,
                NotificationTone::Error => palette.danger,
            })
            .bg(palette.card)
            .shadow_md()
            .child(
                label(palette, TextRole::Label, toast.message.clone())
                    .min_w_0()
                    .max_w(px(280.))
                    .truncate(),
            );

        if let Some(action) = &toast.action {
            let target = action.target.clone();
            let entity = cx.entity().clone();
            let mut action_button = Button::new("workspace-toast-action", action.label.clone());
            action_button.appearance = ButtonAppearance::Ghost;
            let action_button = action_button
                .render(palette, None, move |window, app| {
                    let current = entity.update(app, |host, cx| host.close_revision(revision, cx));
                    if current {
                        (target)(window, app);
                    }
                })
                .debug_selector(|| "workspace-toast-action".into());
            card = card.child(action_button.flex_none());
        }

        let close_label = language.tr("common.close");
        let entity = cx.entity().clone();
        let mut close = Button::new("workspace-toast-close", "");
        close.icon = Some(Icon::Close);
        close.appearance = ButtonAppearance::Ghost;
        let card = card.child(
            close
                .render(palette, None, move |_, app| {
                    let _ = entity.update(app, |host, cx| {
                        host.close_revision(revision, cx);
                    });
                })
                .debug_selector(|| "workspace-toast-close".into())
                .tooltip(move |_, app| popup::tooltip(palette, close_label.into(), app))
                .flex_none(),
        );
        card
    }
}

impl Render for ToastHost {
    /// Рисует только текущий тост; пустое состояние не оставляет фантомных кнопок.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read(cx).language;
        let group = |top: bool, cx: &mut Context<Self>| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .px_3()
                .flex()
                .flex_col()
                .gap_2()
                .when(top, |view| view.top(TOAST_GAP))
                .when(!top, |view| view.bottom(TOAST_GAP))
                .children(
                    self.visible
                        .iter()
                        .filter(|entry| {
                            matches!(
                                entry.toast.position,
                                ToastPosition::TopLeft
                                    | ToastPosition::TopRight
                                    | ToastPosition::TopCenter
                            ) == top
                        })
                        .map(|entry| {
                            let left = matches!(
                                entry.toast.position,
                                ToastPosition::TopLeft | ToastPosition::BottomLeft
                            );
                            let center = matches!(
                                entry.toast.position,
                                ToastPosition::TopCenter | ToastPosition::BottomCenter
                            );
                            div()
                                .w_full()
                                .flex()
                                .when(left, |view| view.justify_start())
                                .when(center, |view| view.justify_center())
                                .when(!left && !center, |view| view.justify_end())
                                .child(self.render_toast(
                                    &entry.toast,
                                    entry.revision,
                                    palette,
                                    language,
                                    cx,
                                ))
                        })
                        .collect::<Vec<_>>(),
                )
        };
        div()
            .absolute()
            .inset_0()
            .child(group(true, cx))
            .child(group(false, cx))
    }
}

#[cfg(all(test, feature = "gpui-test"))]
#[path = "toast/tests.rs"]
mod tests;
