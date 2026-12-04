//! Показывает короткое временное сообщение поверх текущего содержимого окна.
//! Здесь описаны модель тоста, его четыре угловые позиции и общий хост с таймером.

use std::{rc::Rc, time::Duration};

use gpui::{
    App, Context, Div, Entity, IntoElement, Pixels, Render, SharedString, Stateful, Task, Window,
    div, prelude::*, px,
};

use super::{Button, ButtonAppearance, Icon, Palette, TextRole, label, popup};
use crate::gpui_client::preferences::Preferences;

const TOAST_GAP: Pixels = px(12.);
const TOAST_MAX_WIDTH: Pixels = px(460.);
const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(5);

/// Угол, в котором хост размещает единственный активный тост.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToastPosition {
    #[default]
    TopLeft, // Вверху слева от области, выделенной для хоста.
    TopRight,    // Вверху справа от области, выделенной для хоста.
    BottomLeft,  // Внизу слева от области, выделенной для хоста.
    BottomRight, // Внизу справа от области, выделенной для хоста.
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
}

impl Toast {
    /// Создаёт тост со стандартным сроком показа в пять секунд.
    pub fn new(message: impl Into<SharedString>, position: ToastPosition) -> Self {
        Self {
            message: message.into(),
            position,
            action: None,
            duration: DEFAULT_TOAST_DURATION,
        }
    }

    /// Добавляет действие, которое будет вызвано экраном после нажатия кнопки.
    pub fn with_action(mut self, action: ToastAction) -> Self {
        self.action = Some(action);
        self
    }

    /// Задаёт срок показа до автоматического закрытия.
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }
}

/// Хранит один тост и отменяемую задачу его автоматического закрытия.
pub struct ToastHost {
    toast: Option<Toast>,    // None скрывает карточку и все её кнопки.
    revision: u64, // Меняется при показе и закрытии, чтобы старый таймер не закрыл новый тост.
    timer: Option<Task<()>>, // Отмена задачи прекращает ожидание предыдущего срока показа.
}

impl ToastHost {
    /// Создаёт пустой хост для последующего показа тостов.
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            toast: None,
            revision: 0,
            timer: None,
        }
    }

    /// Показывает тост и заменяет таймер предыдущего сообщения.
    pub fn show(&mut self, toast: Toast, cx: &mut Context<Self>) {
        let duration = toast.duration;
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        self.toast = Some(toast);
        self.timer.take();
        cx.notify();
        let timer = cx.background_executor().timer(duration);
        self.timer = Some(cx.spawn(async move |host, cx| {
            timer.await;
            let _ = host.update(cx, |host, cx| {
                if host.revision == revision {
                    host.close(cx);
                }
            });
        }));
    }

    /// Закрывает сообщение сразу и отменяет его таймер.
    pub fn dismiss(host: &Entity<Self>, app: &mut App) {
        host.update(app, |host, cx| host.close(cx));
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

    /// Очищает видимое сообщение и увеличивает ревизию, обезвреживая старые таймеры.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.revision = self.revision.wrapping_add(1);
        self.timer.take();
        self.toast = None;
        cx.notify();
    }

    /// Рисует карточку в выбранном углу без захвата фокуса.
    fn render_toast(
        &self,
        toast: &Toast,
        palette: Palette,
        language: crate::gpui_client::i18n::Language,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let revision = self.revision;
        let left = matches!(
            toast.position,
            ToastPosition::TopLeft | ToastPosition::BottomLeft
        );
        let top = matches!(
            toast.position,
            ToastPosition::TopLeft | ToastPosition::TopRight
        );

        let mut card = div()
            .id("workspace-toast")
            .debug_selector(|| "workspace-toast".into())
            .absolute()
            .when(top, |card| card.top(TOAST_GAP))
            .when(!top, |card| card.bottom(TOAST_GAP))
            .when(left, |card| card.left(TOAST_GAP))
            .when(!left, |card| card.right(TOAST_GAP))
            .flex()
            .items_center()
            .gap_2()
            .max_w(TOAST_MAX_WIDTH)
            .min_w_0()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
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
                    let current = entity.update(app, |host, cx| {
                        if host.revision == revision {
                            host.close(cx);
                            true
                        } else {
                            false
                        }
                    });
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
        card.child(
            close
                .render(palette, None, move |_, app| {
                    let _ = entity.update(app, |host, cx| {
                        if host.revision == revision {
                            host.close(cx);
                        }
                    });
                })
                .debug_selector(|| "workspace-toast-close".into())
                .tooltip(move |_, app| popup::tooltip(palette, close_label.into(), app))
                .flex_none(),
        )
    }
}

impl Render for ToastHost {
    /// Рисует только текущий тост; пустое состояние не оставляет фантомных кнопок.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(toast) = self.toast.clone() else {
            return div().absolute().inset_0();
        };
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read(cx).language;
        div()
            .absolute()
            .inset_0()
            .child(self.render_toast(&toast, palette, language, cx))
    }
}

#[cfg(all(test, feature = "gpui-test"))]
#[path = "toast/tests.rs"]
mod tests;
