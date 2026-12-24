//! Связывает почтовые компоненты с рабочей страницей и отдельной галереей.

mod attachment;
mod compose;
mod inbox;
mod live;
mod reader;
mod toolbar;

pub(super) use live::{LiveMail, LiveMailSendFeedback, MailPageSnapshot};

use std::borrow::Cow;

use gpui::{
    App, Context, Div, Entity, FocusHandle, KeyBinding, Render, Stateful, Subscription, Window,
    div, prelude::*, px,
};
gpui::actions!(mail_preview, [NextControl, PreviousControl]);
use crate::gpui_client::{
    Language,
    contracts::AccountSession,
    ui::{Palette, TopBar, TopBarAccount, TopBarSection, track_focus_input},
};
use compose::{ComposeDraft, ComposeEvent, ComposeMode, MailCompose};
use inbox::{MailInbox, MailInboxEvent};
use reader::{ComposeKind, MailReader, ReaderEvent, ReaderMessage};
use workspace_core::context::{AccountId, OwnerContext, SessionGeneration};

/// Подключает гарнитуру общей разметки почты.
pub(super) fn register_fonts(app: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/mail/Inter-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/mail/Inter-Medium.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/mail/Inter-SemiBold.ttf"
        )),
    ];
    if let Err(error) = app.text_system().add_fonts(fonts) {
        log::warn!("Не удалось загрузить шрифт почты: {error}");
    }
}

/// Размещает области почты с теми же пропорциями в рабочем окне и галерее.
fn mail_layout(sidebar: Div, main: Stateful<Div>) -> Div {
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .pt(px(4.))
        .child(div().w(px(317.)).flex_none().h_full().child(sidebar))
        .child(main)
}

/// Оставляет отступы списка и читателя и область для редактора галереи.
fn mail_main(content: Div) -> Stateful<Div> {
    div()
        .id("mail-main")
        .debug_selector(|| "mail-main".into())
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(div().size_full().pt(px(20.)).px(px(20.)).child(content))
}

/// Демо почты без сетевого аккаунта и серверных операций.
pub struct MailPreview {
    language: Language,                  // Язык подписей примера.
    top: Entity<TopBar>,                 // Общая верхняя панель Workspace.
    inbox: Entity<MailInbox>,            // Папки и список писем.
    reader: Entity<MailReader>,          // Открытое письмо.
    compose: Entity<MailCompose>,        // Независимый черновик.
    reading: bool,                       // Вместо списка показывается письмо.
    _subscriptions: Vec<Subscription>,   // Подписки живут вместе с экраном.
    previous_focus: Option<FocusHandle>, // Фокус до открытия редактора.
    was_modal: bool,                     // На предыдущем кадре редактор перекрывал сцену.
}

impl MailPreview {
    /// Выбирает язык и тему только для этого процесса галереи.
    pub fn configure(app: &mut App, language: Language, dark: Option<bool>) {
        use crate::gpui_client::preferences::{
            Preferences,
            appearance::{ThemeChoice, ThemePalette},
        };
        register_fonts(app);
        let _ = Preferences::update(app, |values| {
            values.language = language;
            values.appearance.palette = ThemePalette::OrangeWarm;
            values.appearance.theme = match dark {
                Some(true) => ThemeChoice::Dark,
                Some(false) => ThemeChoice::Light,
                None => ThemeChoice::System,
            };
        });
    }
    /// Подключает обход клавиатурных элементов окна.
    pub fn bind_keys(app: &mut App) {
        app.bind_keys([
            KeyBinding::new("tab", NextControl, None),
            KeyBinding::new("shift-tab", PreviousControl, None),
        ]);
    }
    /// Сохраняет существующий черновик и восстанавливает его при новом запросе.
    fn show_compose(&mut self, mode: ComposeMode, cx: &mut Context<Self>) {
        self.compose.update(cx, |compose, cx| {
            if compose.is_visible() {
                compose.restore(cx);
            } else {
                compose.open(mode, self.language, cx);
            }
        });
    }
    /// Создаёт сцену с изолированными демонстрационными данными.
    pub fn new(language: Language, cx: &mut Context<Self>) -> Self {
        let top = cx.new(TopBar::new);
        top.update(cx, |top, cx| {
            top.use_mail_preview_sections();
            top.set_section(TopBarSection::Mail, cx);
            top.set_accounts(
                vec![TopBarAccount {
                    session: AccountSession {
                        owner: OwnerContext {
                            account_id: AccountId("demo".into()),
                            server: "https://workspace.test".into(),
                            organization_id: "demo".into(),
                            project_id: "demo".into(),
                            user_id: "demo".into(),
                        },
                        generation: SessionGeneration(1),
                    },
                    label: "Workspace".into(),
                    status: None,
                    detail: "workspace.test · demo".into(),
                    selected: true,
                    unread: None,
                }],
                cx,
            );
        });
        let inbox = cx.new(|cx| MailInbox::new(language, cx));
        let reader = cx.new(|cx| MailReader::new(language, cx));
        let compose = cx.new(|cx| MailCompose::closed(language, cx));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&inbox, |_, _, cx| cx.notify()));
        subscriptions.push(cx.subscribe(&inbox, |this, _, event, cx| match event {
            MailInboxEvent::Open(message) => {
                let message = ReaderMessage {
                    id: message.id.into(),
                    author: message.sender.clone(),
                    address: message.address.clone(),
                    subject: message.subject.clone(),
                    time: message.time.clone(),
                    body: if message.id == "demo-2" {
                        this.language.tr("mail.reader.invitation_body").to_owned()
                    } else {
                        message.body.clone()
                    },
                    read: message.read,
                    starred: message.starred,
                };
                this.reader
                    .update(cx, |reader, cx| reader.open(message, cx));
                this.reading = true;
                cx.notify();
            }
            MailInboxEvent::Compose => {
                this.show_compose(ComposeMode::New, cx);
                cx.notify();
            }
            MailInboxEvent::FolderChanged => {
                this.reading = false;
                cx.notify();
            }
        }));
        subscriptions.push(cx.subscribe(&reader, |this, _, event, cx| {
            match event {
                ReaderEvent::Change(_)
                | ReaderEvent::RetryChange
                | ReaderEvent::PermanentDelete(_)
                | ReaderEvent::DownloadAttachment(_)
                | ReaderEvent::ResolveAttachment(_) => {}
                ReaderEvent::Back => {
                    this.reading = false;
                    cx.notify();
                }
                ReaderEvent::Move { id, destination } => {
                    this.inbox
                        .update(cx, |inbox, cx| inbox.move_message(id, *destination, cx));
                    this.reading = false;
                    cx.notify();
                }
                ReaderEvent::StateChanged { id, read, starred } => this
                    .inbox
                    .update(cx, |inbox, cx| inbox.set_marks(id, *read, *starred, cx)),
                ReaderEvent::Compose(request) => {
                    let message = &request.message;
                    let forward = request.kind == ComposeKind::Forward;
                    let draft = ComposeDraft {
                        to: if forward {
                            vec![]
                        } else {
                            vec![message.address.clone()]
                        },
                        cc: if request.kind == ComposeKind::ReplyAll {
                            vec!["team@example.com".into()]
                        } else {
                            vec![]
                        },
                        bcc: Vec::new(),
                        subject: format!(
                            "{}{}",
                            if forward { "Fwd: " } else { "Re: " },
                            message.subject
                        ),
                        body: format!("\n\n{}\n{}", message.author, message.body),
                    };
                    let mode = match request.kind {
                        ComposeKind::Reply => ComposeMode::Reply(draft),
                        ComposeKind::ReplyAll => ComposeMode::ReplyAll(draft),
                        ComposeKind::Forward => ComposeMode::Forward(draft),
                    };
                    this.show_compose(mode, cx);
                    cx.notify();
                }
            }
        }));
        subscriptions.push(cx.subscribe(&compose, |_, _, _: &ComposeEvent, cx| cx.notify()));
        Self {
            language,
            top,
            inbox,
            reader,
            compose,
            reading: false,
            _subscriptions: subscriptions,
            previous_focus: None,
            was_modal: false,
        }
    }
}

impl Render for MailPreview {
    /// Размещает общую шапку, папки и выбранную область почты.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let viewport_height = window.viewport_size().height;
        let overlay_top = ((viewport_height - px(700.)) / 2. - px(125.)).max(px(12.));
        let modal = self.compose.read(cx).is_visible() && !self.compose.read(cx).is_minimized();
        if modal && !self.was_modal {
            self.previous_focus = window.focused(cx);
        }
        if !modal && self.was_modal {
            if let Some(focus) = self.previous_focus.take() {
                window.focus(&focus);
            }
        }
        self.was_modal = modal;
        let sidebar = MailInbox::render_sidebar(&self.inbox, palette, window, cx);
        let main = if self.reading {
            div().size_full().child(self.reader.clone())
        } else {
            MailInbox::render_list(&self.inbox, palette, window, cx)
        };
        div()
            .id("mail-preview")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family("Inter")
            .bg(palette.background)
            .text_color(palette.text)
            .child(track_focus_input(cx))
            .on_action(|_: &NextControl, window, _| window.focus_next())
            .on_action(|_: &PreviousControl, window, _| window.focus_prev())
            .child(self.top.clone())
            .child(mail_layout(
                sidebar,
                mail_main(main).when(self.compose.read(cx).is_visible(), |main| {
                    main.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(modal, |layer| {
                                layer
                                    .when(viewport_height >= px(825.), |layer| {
                                        layer.items_start().pt(overlay_top)
                                    })
                                    .bg(palette.background.opacity(0.5))
                                    .occlude()
                            })
                            .when(!modal, |layer| layer.items_end().justify_end().p(px(12.)))
                            .child(self.compose.clone()),
                    )
                }),
            ))
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, size};

    /// Открытие письма, ответ и возврат сохраняют экран списка и его геометрию.
    #[gpui::test]
    fn opens_message_and_returns_to_list(cx: &mut TestAppContext) {
        let (preview, ui) = cx.add_window_view(|_, cx| MailPreview::new(Language::Ru, cx));
        ui.simulate_resize(size(px(1280.), px(860.)));
        ui.run_until_parked();
        let sidebar = ui
            .debug_bounds("mail-sidebar")
            .expect("боковая панель почты");
        let main = ui.debug_bounds("mail-main").expect("область писем");
        assert!(main.origin.x >= sidebar.origin.x + sidebar.size.width);
        assert!(
            main.size.width > px(500.),
            "основная область не должна быть вытеснена панелью"
        );
        let row = ui
            .debug_bounds("mail-row-demo-1")
            .expect("первая строка письма");
        ui.simulate_click(row.center(), Modifiers::none());
        ui.run_until_parked();
        assert!(ui.debug_bounds("mail-reader").is_some());
        let reply = ui.debug_bounds("reader-reply").expect("кнопка ответа");
        ui.simulate_click(reply.center(), Modifiers::none());
        ui.run_until_parked();
        ui.read(|app| assert!(preview.read(app).compose.read(app).is_visible()));
        let close = ui
            .debug_bounds("mail-compose-close")
            .expect("закрытие редактора");
        ui.simulate_click(close.center(), Modifiers::none());
        ui.run_until_parked();
        let back = ui.debug_bounds("reader-back").expect("возврат к списку");
        ui.simulate_click(back.center(), Modifiers::none());
        ui.run_until_parked();
        assert!(ui.debug_bounds("mail-row-demo-1").is_some());
        ui.read(|app| assert!(!preview.read(app).reading));
    }

    /// Проверяет разметку областей почты при ширине кадра макета.
    #[gpui::test]
    fn reference_width_keeps_sidebar_and_reader_insets(cx: &mut TestAppContext) {
        let (_, ui) = cx.add_window_view(|_, cx| MailPreview::new(Language::Ru, cx));
        ui.simulate_resize(size(px(1920.), px(1080.)));
        ui.run_until_parked();
        let sidebar = ui.debug_bounds("mail-sidebar").expect("боковая панель");
        let main = ui.debug_bounds("mail-main").expect("область письма");
        let top = ui
            .debug_bounds("workspace-top-bar")
            .expect("верхняя панель");
        let chats = ui.debug_bounds("workspace-top-bar-chats").expect("чаты");
        let calendar = ui
            .debug_bounds("workspace-top-bar-calendar")
            .expect("календарь");
        let mail = ui.debug_bounds("workspace-top-bar-mail").expect("почта");
        assert_eq!(chats.size.width, px(40.));
        assert_eq!(calendar.size.width, px(40.));
        assert_eq!(mail.size.width, px(64.));
        assert_eq!(
            calendar.origin.x - chats.origin.x - chats.size.width,
            px(20.)
        );
        assert_eq!(
            mail.origin.x - calendar.origin.x - calendar.size.width,
            px(20.)
        );
        assert!(ui.debug_bounds("workspace-top-bar-contacts").is_none());
        assert_eq!(sidebar.origin.x, px(0.));
        assert_eq!(sidebar.size.width, px(317.));
        assert_eq!(main.origin.x, px(317.));
        assert_eq!(main.origin.y, sidebar.origin.y);
        assert_eq!(main.origin.y, top.origin.y + top.size.height + px(4.));
        let row = ui.debug_bounds("mail-row-demo-1").expect("строка письма");
        ui.simulate_click(row.center(), Modifiers::none());
        ui.run_until_parked();
        let reader = ui.debug_bounds("mail-reader").expect("открытое письмо");
        assert_eq!(reader.origin.x, px(337.));
        assert_eq!(reader.origin.y, main.origin.y + px(20.));
    }
}
