//! Открывает каталог над композером и отправляет выбранный стикер отдельным сообщением.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, Corner, Deferred, Div, Entity, FocusHandle, Pixels, Subscription, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::messenger::sticker_reference::sticker_markdown;

use crate::gpui_client::{
    NextControl, PreviousControl,
    preferences::Language,
    stickers::{StickerPicker, StickerPickerEvent},
    ui::{Icon, Palette, popup},
};

use super::{Attempt, Composer, ComposerEvent, Destination, Submission, toolbar::icon_button};

const WIDTH: Pixels = px(384.);
const HEIGHT: Pixels = px(432.);
const PANEL_GAP: Pixels = px(8.);
const MARGIN: Pixels = px(4.);

/// Держит открытый каталог и привязку к кнопке текущего разговора.
pub(super) struct StickerPopup {
    view: Entity<StickerPicker>, // Каталог с собственным поиском и управлением.
    anchor: Rc<Cell<Bounds<Pixels>>>, // Актуальные границы кнопки каталога в окне.
    region: FocusHandle,         // Граница клавиатурного обхода внутри каталога.
    _selection: Subscription,    // Принимает выбор только от этого экземпляра каталога.
}

impl Composer {
    /// Проверяет закрытие каталога по состоянию. GPUI сохраняет старые отладочные границы.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_picker_open(&self) -> bool {
        self.sticker_popup.is_some()
    }

    /// Ждёт загрузки нового каталога перед нажатием кнопки управления.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_sticker_management_ready(&self, app: &gpui::App) -> bool {
        self.sticker_popup
            .as_ref()
            .is_some_and(|picker| picker.view.read(app).tested_management_ready())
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

    /// Рисует кнопку каталога и запоминает её положение после расчёта раскладки.
    pub(super) fn sticker_button(
        &self,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Div {
        let open = self.sticker_popup.is_some();
        let anchor = self
            .sticker_popup
            .as_ref()
            .map_or_else(Rc::default, |picker| picker.anchor.clone());
        let trigger_anchor = anchor.clone();
        let target = cx.weak_entity();
        let button = icon_button(
            "composer-stickers",
            language.tr("desktop.messenger.stickers.openPicker"),
            (Icon::Smile, [24.; 2]),
            palette,
            &self.sticker_focus,
            !self.can_send_sticker(),
            move |window, app| {
                let _ = target.update(app, |composer, cx| {
                    composer.toggle_stickers(trigger_anchor.clone(), window, cx);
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

    /// Создаёт каталог для открытого разговора и переводит фокус к поиску.
    fn toggle_stickers(
        &mut self,
        anchor: Rc<Cell<Bounds<Pixels>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sticker_popup.is_some() {
            self.close_stickers(window, cx);
            return;
        }
        let Some(runtime) = self
            .draft_runtime
            .clone()
            .filter(|_| self.can_send_sticker())
        else {
            return;
        };
        let language = self.language(cx);
        self.time_insert = None;
        let address = self.address.clone();
        let view = cx.new(|cx| StickerPicker::new(runtime, address, language, cx));
        let selection = cx.subscribe_in(&view, window, |composer, view, event, window, cx| {
            if composer
                .sticker_popup
                .as_ref()
                .is_some_and(|picker| &picker.view == view)
            {
                match *event {
                    StickerPickerEvent::Selected(id) => {
                        composer.sticker_popup = None;
                        composer.focus_editor(window, cx);
                        composer.submit_sticker(id, cx);
                        cx.notify();
                    }
                    StickerPickerEvent::Deleted(id) => cx.emit(ComposerEvent::StickerDeleted(id)),
                }
            }
        });
        view.read(cx).focus_entry(window, cx);
        self.sticker_popup = Some(StickerPopup {
            view,
            anchor,
            region: cx.focus_handle(),
            _selection: selection,
        });
        cx.notify();
    }

    /// Возвращает фокус к кнопке, если в каталоге сейчас можно прервать работу.
    fn close_stickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .sticker_popup
            .as_ref()
            .is_some_and(|picker| picker.view.read(cx).can_close())
        {
            self.sticker_popup = None;
            self.sticker_focus.focus(window);
            cx.notify();
        }
    }

    /// Держит обход клавиатурой внутри открытого каталога.
    fn cycle_sticker_focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.sticker_popup else {
            return;
        };
        cx.stop_propagation();
        if reverse {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        if !picker.region.contains_focused(window, cx) {
            picker.view.read(cx).focus_entry(window, cx);
        }
    }

    /// Показывает каталог поверх истории, ограничивая его свободным местом у кнопки.
    pub(super) fn render_sticker_picker(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<[Deferred; 2]> {
        let picker = self.sticker_popup.as_ref()?;
        let viewport = window.viewport_size();
        let anchor = picker.anchor.get();
        let width = WIDTH.min((viewport.width - MARGIN * 2.).max(px(0.)));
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
        let surface =
            popup::menu_surface("composer-sticker-picker", palette, viewport, width, height)
                .h(height)
                .p_0()
                .track_focus(&picker.region)
                .tab_group()
                .debug_selector(|| "composer-sticker-picker".into())
                .on_mouse_down_out(cx.listener(|composer, _, window, cx| {
                    composer.close_stickers(window, cx);
                }))
                .on_key_down(
                    cx.listener(|composer, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified()
                        {
                            cx.stop_propagation();
                            composer.close_stickers(window, cx);
                        }
                    }),
                )
                .on_action(cx.listener(|composer, _: &NextControl, window, cx| {
                    composer.cycle_sticker_focus(false, window, cx);
                }))
                .on_action(cx.listener(|composer, _: &PreviousControl, window, cx| {
                    composer.cycle_sticker_focus(true, window, cx);
                }))
                .child(picker.view.clone());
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
