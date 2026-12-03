//! Открывает поиск и сетку эмодзи из рабочего клиента без аккаунта и сети.

use gpui::{
    App, Application, Bounds, Context, Entity, KeyBinding, Render, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};
use workspace_desktop::gpui_client::{
    Language,
    ui::{EmojiPicker, EmojiSelection, Palette, TextRole, WorkspaceAssets, label},
};

gpui::actions!(emoji_gallery, [Next, Previous]);

/// Показывает рабочую сетку и выбранный текст в окне галереи.
struct Gallery {
    picker: Entity<EmojiPicker>, // Экземпляр с теми же данными, что и композер.
    text: String,                // Последовательности, которые получил бы редактор.
}

impl Render for Gallery {
    /// Рисует выбор эмодзи на всю доступную высоту и выводит результат под сеткой.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_mode(window.appearance().into()).with_window_input(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .bg(palette.surface)
            .text_color(palette.text)
            .on_action(|_: &Next, window, _| window.focus_next())
            .on_action(|_: &Previous, window, _| window.focus_prev())
            .child(
                div()
                    .w_full()
                    .max_w(EmojiPicker::WIDTH)
                    .min_h_0()
                    .flex_1()
                    .bg(palette.card)
                    .child(self.picker.clone()),
            )
            .child(label(palette, TextRole::Label, self.text.clone()).p_2())
    }
}

/// Запускает рабочий выбор эмодзи на любой платформе, где работает GPUI.
pub fn run() {
    Application::new()
        .with_assets(WorkspaceAssets)
        .run(|app: &mut App| {
            EmojiPicker::bind_keys(app);
            app.bind_keys([
                KeyBinding::new("tab", Next, None),
                KeyBinding::new("shift-tab", Previous, None),
            ]);
            app.on_window_closed(|app| {
                if app.windows().is_empty() {
                    app.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(384.), px(490.)), app);
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, app| {
                    app.new(|cx| {
                        let picker = cx.new(|cx| EmojiPicker::new(Language::Ru, cx));
                        picker.read(cx).focus_entry(window, cx);
                        cx.subscribe(
                            &picker,
                            |view: &mut Gallery, picker, event: &EmojiSelection, cx| {
                                view.text.push_str(event.glyph);
                                picker.update(cx, |picker, cx| picker.record_selection(event, cx));
                                cx.notify();
                            },
                        )
                        .detach();
                        Gallery {
                            picker,
                            text: String::new(),
                        }
                    })
                },
            )
            .expect("Не удалось открыть галерею эмодзи");
            app.activate(true);
        });
}
