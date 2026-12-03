//! Открывает эмодзи и стикеры рядом с композером. Вставляет текст или отправляет отдельный стикер.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, Corner, Deferred, Div, Entity, FocusHandle, Pixels, Subscription, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::messenger::sticker_reference::sticker_markdown;

use crate::gpui_client::{
    NextControl, PreviousControl,
    preferences::{Language, Preferences},
    stickers::{StickerPicker, StickerPickerEvent, forget_sticker_preview},
    ui::{Button, ButtonAppearance, EmojiPicker, EmojiSelection, Icon, Palette, popup},
};

use super::{Attempt, Composer, ComposerEvent, Destination, Submission, toolbar::icon_button};

const HEIGHT: Pixels = px(432.);
const PANEL_GAP: Pixels = px(8.);
const MARGIN: Pixels = px(4.);

/// Вкладка общей панели композера.
#[derive(Clone, Copy, Eq, PartialEq)]
enum MediaTab {
    Emoji,    // Локальный поиск и вставка Unicode.
    Stickers, // Каталог текущего Workspace и отправка отдельного сообщения.
}

/// Держит вкладки и привязку к кнопке текущего разговора.
pub(super) struct MediaPopup {
    emoji: Entity<EmojiPicker>, // Локальный пикер сохраняет запрос и позицию при переключении.
    stickers: Option<Entity<StickerPicker>>, // Появляется при первом открытии вкладки.
    tab: MediaTab,              // Вкладка, которую видит пользователь.
    anchor: Rc<Cell<Bounds<Pixels>>>, // Актуальные границы общей кнопки в окне.
    region: FocusHandle,        // Граница клавиатурного обхода внутри панели.
    _emoji_selection: Subscription, // Принимает выбор текущего пикера.
    sticker_selection: Option<Subscription>, // Принимает события открытого каталога.
}

impl MediaPopup {
    /// Переводит фокус к поиску активной вкладки или к форме каталога.
    fn focus_entry(&self, window: &mut Window, app: &gpui::App) {
        match self.tab {
            MediaTab::Emoji => self.emoji.read(app).focus_entry(window, app),
            MediaTab::Stickers => {
                if let Some(view) = &self.stickers {
                    view.read(app).focus_entry(window, app);
                }
            }
        }
    }

    /// Защищает незавершённое действие управления каталогом.
    fn can_leave_tab(&self, app: &gpui::App) -> bool {
        self.stickers
            .as_ref()
            .is_none_or(|view| view.read(app).can_close())
    }
}

impl Composer {
    /// Проверяет закрытие каталога по состоянию. GPUI сохраняет старые отладочные границы.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_picker_open(&self) -> bool {
        self.media_popup.is_some()
    }

    /// Проверяет активную вкладку, когда GPUI ещё помнит геометрию скрытых элементов.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_tab_active(&self) -> bool {
        self.media_popup
            .as_ref()
            .is_some_and(|picker| picker.tab == MediaTab::Stickers)
    }

    /// Читает состояние плитки текущего каталога, обходя устаревшие отладочные границы.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_picker_tile(
        &self,
        id: Uuid,
        favorites: bool,
        app: &gpui::App,
    ) -> Option<(bool, bool)> {
        self.media_popup
            .as_ref()
            .filter(|picker| picker.tab == MediaTab::Stickers)?
            .stickers
            .as_ref()?
            .read(app)
            .tested_tile(id, favorites, app)
    }

    /// Ждёт загрузки нового каталога перед нажатием кнопки управления.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_management_ready(&self, app: &gpui::App) -> bool {
        self.media_popup
            .as_ref()
            .and_then(|picker| picker.stickers.as_ref())
            .is_some_and(|view| view.read(app).tested_management_ready())
    }

    /// Проверяет, принимает ли редактор новый текст в текущем разговоре.
    fn can_insert_emoji(&self) -> bool {
        self.is_available() && self.writing.is_none() && !self.dictation.blocks_submission()
    }

    /// Проверяет, можно ли отправить стикер в текущую тему.
    fn can_send_sticker(&self) -> bool {
        self.is_available()
            && self.edit.is_none()
            && self.writing.is_none()
            && !self.dictation.blocks_submission()
            && self
                .plain_target
                .as_ref()
                .is_none_or(|target| !target.literal_markers_allowed())
    }

    /// Рисует общую кнопку и запоминает её положение после раскладки.
    pub(super) fn media_button(
        &self,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Div {
        let open = self.media_popup.is_some();
        let anchor = self
            .media_popup
            .as_ref()
            .map_or_else(Rc::default, |picker| picker.anchor.clone());
        let trigger_anchor = anchor.clone();
        let target = cx.weak_entity();
        let button = icon_button(
            "composer-stickers",
            language.tr("desktop.messenger.emoji.openPicker"),
            (Icon::Smile, [24.; 2]),
            palette,
            &self.media_focus,
            !self.can_insert_emoji(),
            move |window, app| {
                let _ = target.update(app, |composer, cx| {
                    composer.toggle_media_picker(trigger_anchor.clone(), window, cx);
                });
            },
        );
        div()
            .flex_none()
            .mb(px(4.))
            .child(button)
            .on_children_prepainted(move |children, window, app| {
                if let Some(&bounds) = children.first()
                    && anchor.replace(bounds) != bounds
                    && open
                {
                    window.defer(app, |window, _| window.refresh());
                }
            })
    }

    /// Открывает локальные эмодзи и переводит фокус к поиску.
    fn toggle_media_picker(
        &mut self,
        anchor: Rc<Cell<Bounds<Pixels>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_popup.is_some() {
            self.close_media_picker(window, cx);
            return;
        }
        if !self.can_insert_emoji() {
            return;
        }
        let language = self.language(cx);
        let usage = Preferences::read_for(cx, &self.address.route.owner)
            .emoji_usage
            .clone();
        self.time_insert = None;
        let emoji = cx.new(|cx| EmojiPicker::with_usage(language, usage, cx));
        let emoji_selection =
            cx.subscribe_in(&emoji, window, |composer, view, selection, window, cx| {
                composer.choose_emoji(view, selection, window, cx);
            });
        emoji.read(cx).focus_entry(window, cx);
        self.media_popup = Some(MediaPopup {
            emoji,
            stickers: None,
            tab: MediaTab::Emoji,
            anchor,
            region: cx.focus_handle(),
            _emoji_selection: emoji_selection,
            sticker_selection: None,
        });
        cx.notify();
    }

    /// Вставляет эмодзи в редактор и запоминает выбор владельца этого разговора.
    fn choose_emoji(
        &mut self,
        view: &Entity<EmojiPicker>,
        selection: &EmojiSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .media_popup
            .as_ref()
            .is_some_and(|picker| &picker.emoji == view && picker.tab == MediaTab::Emoji);
        if !current
            || !self.can_insert_emoji()
            || !self.editor.update(cx, |editor, cx| {
                editor.insert_picker_emoji(selection.glyph, cx)
            })
        {
            return;
        }
        if let Err(error) = Preferences::remember_emoji(cx, &self.address.route.owner, selection) {
            tracing::debug!(%error, "Не удалось записать недавние эмодзи");
        }
        view.update(cx, |view, cx| view.record_selection(selection, cx));
        if selection.keyboard {
            self.media_popup = None;
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    /// Подключает каталог при первом выборе вкладки и сохраняет его до закрытия панели.
    fn switch_media_tab(&mut self, tab: MediaTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.media_popup else {
            return;
        };
        if picker.tab == tab || !picker.can_leave_tab(cx) {
            return;
        }
        if tab == MediaTab::Stickers && !self.can_send_sticker() {
            return;
        }
        let catalog = if tab == MediaTab::Stickers && picker.stickers.is_none() {
            self.draft_runtime
                .clone()
                .map(|runtime| self.new_sticker_view(runtime, window, cx))
        } else {
            None
        };
        let picker = self
            .media_popup
            .as_mut()
            .expect("панель была открыта перед переключением");
        if let Some((view, subscription)) = catalog {
            picker.stickers = Some(view);
            picker.sticker_selection = Some(subscription);
        }
        if tab == MediaTab::Stickers && picker.stickers.is_none() {
            return;
        }
        picker.tab = tab;
        picker.focus_entry(window, cx);
        cx.notify();
    }

    /// Создаёт каталог для открытого разговора и связывает его события с отправкой.
    fn new_sticker_view(
        &self,
        runtime: super::RuntimeClient,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<StickerPicker>, Subscription) {
        let language = self.language(cx);
        let address = self.address.clone();
        let view = cx.new(|cx| StickerPicker::new(runtime, address, language, cx));
        let selection = cx.subscribe_in(&view, window, |composer, view, event, window, cx| {
            if composer
                .media_popup
                .as_ref()
                .is_some_and(|picker| picker.stickers.as_ref() == Some(view))
            {
                match *event {
                    StickerPickerEvent::Selected(id) => {
                        if !composer.can_send_sticker() || composer.editor.read(cx).composing() {
                            return;
                        }
                        composer.media_popup = None;
                        composer.focus_editor(window, cx);
                        composer.submit_sticker(id, cx);
                        cx.notify();
                    }
                    StickerPickerEvent::Unavailable(id) => {
                        cx.emit(ComposerEvent::StickerDeleted(id))
                    }
                }
            }
        });
        (view, selection)
    }

    /// Убирает подтверждённо недоступный в истории стикер из открытого и сохранённого каталога.
    pub(in crate::gpui_client) fn invalidate_catalog_sticker(
        &mut self,
        id: Uuid,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self
            .media_popup
            .as_ref()
            .and_then(|picker| picker.stickers.as_ref())
        {
            view.update(cx, |view, cx| view.remove_card(id, cx));
        } else if let Some(runtime) = &self.draft_runtime {
            forget_sticker_preview(runtime, &self.address, id, cx);
        }
    }

    /// Возвращает фокус к кнопке, если нет незавершённой операции каталога.
    fn close_media_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .media_popup
            .as_ref()
            .is_some_and(|picker| picker.can_leave_tab(cx))
        {
            self.media_popup = None;
            self.media_focus.focus(window);
            cx.notify();
        }
    }

    /// Сначала закрывает варианты оттенка, а затем саму панель.
    fn escape_media_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.media_popup.as_ref().is_some_and(|picker| {
            picker.tab == MediaTab::Emoji
                && picker.emoji.update(cx, |view, cx| view.dismiss_tones(cx))
        }) {
            return;
        }
        self.close_media_picker(window, cx);
    }

    /// Держит обход клавиатурой внутри открытой панели.
    fn cycle_media_focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.media_popup else {
            return;
        };
        cx.stop_propagation();
        if reverse {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        if !picker.region.contains_focused(window, cx) {
            picker.focus_entry(window, cx);
        }
    }

    /// Показывает вкладки и содержимое поверх истории в свободной области у кнопки.
    pub(super) fn render_media_picker(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<[Deferred; 2]> {
        let picker = self.media_popup.as_ref()?;
        let viewport = window.viewport_size();
        let anchor = picker.anchor.get();
        let width = EmojiPicker::WIDTH.min((viewport.width - MARGIN * 2.).max(px(0.)));
        let left = (anchor.center().x - width / 2.)
            .clamp(MARGIN, (viewport.width - width - MARGIN).max(MARGIN));
        let above = anchor.top();
        let below = viewport.height - anchor.bottom();
        let (corner, y) = if above >= below {
            (Corner::BottomLeft, anchor.top() - PANEL_GAP)
        } else {
            (Corner::TopLeft, anchor.bottom() + PANEL_GAP)
        };
        let height = HEIGHT.min((above.max(below) - PANEL_GAP - MARGIN).max(px(0.)));
        let tabs = self.render_media_tabs(picker, palette, cx);
        let active = match picker.tab {
            MediaTab::Emoji => picker.emoji.clone().into_any_element(),
            MediaTab::Stickers => picker.stickers.as_ref()?.clone().into_any_element(),
        };
        let surface =
            popup::menu_surface("composer-sticker-picker", palette, viewport, width, height)
                .h(height)
                .p_0()
                .flex()
                .flex_col()
                .track_focus(&picker.region)
                .tab_group()
                .debug_selector(|| "composer-sticker-picker".into())
                .on_mouse_down_out(cx.listener(|composer, _, window, cx| {
                    composer.close_media_picker(window, cx);
                }))
                .on_key_down(
                    cx.listener(|composer, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified()
                        {
                            cx.stop_propagation();
                            composer.escape_media_picker(window, cx);
                        }
                    }),
                )
                .on_action(cx.listener(|composer, _: &NextControl, window, cx| {
                    composer.cycle_media_focus(false, window, cx);
                }))
                .on_action(cx.listener(|composer, _: &PreviousControl, window, cx| {
                    composer.cycle_media_focus(true, window, cx);
                }))
                .child(tabs)
                .child(div().min_h_0().flex_1().child(active));
        let backdrop = div().w(viewport.width).h(viewport.height).occlude();
        Some([
            deferred(anchored().position(point(px(0.), px(0.))).child(backdrop)).with_priority(1),
            deferred(
                anchored()
                    .anchor(corner)
                    .position(point(left, y))
                    .snap_to_window_with_margin(MARGIN)
                    .child(surface),
            )
            .with_priority(2),
        ])
    }

    /// Рисует вкладки панели и оставляет недоступный каталог видимым.
    fn render_media_tabs(&self, picker: &MediaPopup, palette: Palette, cx: &Context<Self>) -> Div {
        let language = self.language(cx);
        let target = cx.weak_entity();
        let tabs = [
            (
                MediaTab::Emoji,
                "composer-emoji-tab",
                "desktop.messenger.emoji.tab",
            ),
            (
                MediaTab::Stickers,
                "composer-stickers-tab",
                "desktop.messenger.stickers.sticker",
            ),
        ];
        div().flex_none().px_1().pt_1().pb_1().child(
            div()
                .w_full()
                .grid()
                .grid_cols(tabs.len() as u16)
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(9.))
                .bg(palette.field)
                .children(tabs.map(|(tab, id, key)| {
                    let mut button = Button::new(id, language.tr(key));
                    button.appearance = ButtonAppearance::Ghost;
                    button.disabled = (tab == MediaTab::Stickers
                        && (self.draft_runtime.is_none() || !self.can_send_sticker()))
                        || (tab != picker.tab && !picker.can_leave_tab(cx));
                    let target = target.clone();
                    button
                        .render(palette, None, move |window, app| {
                            let _ = target.update(app, |composer, cx| {
                                composer.switch_media_tab(tab, window, cx)
                            });
                        })
                        .w_full()
                        .min_w_0()
                        .h(px(32.))
                        .rounded(px(7.))
                        .when(tab == picker.tab, |button| button.bg(palette.card_selected))
                        .debug_selector(move || id.into())
                })),
        )
    }

    /// Передаёт стикер в штатную очередь, не включая в снимок содержимое редактора.
    pub(in crate::gpui_client) fn submit_sticker(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Destination::Ready {
            topic,
            check_id,
            encrypted,
        } = self.destination
        else {
            return;
        };
        let editor = self.editor.read(cx);
        if !self.can_send_sticker() || editor.composing() {
            return;
        }
        self.start_submission(
            Submission {
                address: self.address.clone(),
                attempt: Attempt {
                    op_id: Uuid::new_v4(),
                    version: editor.version(),
                    replies_version: self.replies.revision,
                    destination_check: check_id,
                    preserve_draft: true,
                },
                topic,
                markdown: sticker_markdown(id),
                encrypted,
                fragment_new_key: None,
                edit: None,
                fragment_edit: None,
                quote_sources: Vec::new(),
                protected_sources: Vec::new(),
                draft: None,
            },
            cx,
        );
    }
}
