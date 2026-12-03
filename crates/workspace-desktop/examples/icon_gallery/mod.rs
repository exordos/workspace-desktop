//! Загружает SVG из checkout и показывает их в одинаковых слотах и в рамках viewBox.
//! В карточке можно примерить толщину линий и скопировать ссылку для обсуждения.

mod weight;

use std::{borrow::Cow, cell::Cell, collections::HashMap, fs, io, path::Path, rc::Rc, sync::Arc};

use gpui::{
    App, Application, AssetSource, Bounds, ClipboardItem, Context, Div, FocusHandle, KeyBinding,
    MouseButton, Pixels, Render, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowOptions, canvas, div, prelude::*, px, size, svg,
};
use roxmltree::Document;
use weight::{LineWeight, Weight};
use workspace_desktop::gpui_client::{
    Language,
    ui::{Button, Palette, TextRole, label, track_focus_input},
};

gpui::actions!(icon_gallery, [Next, Previous]);

const SLOT_WIDTH: f32 = 24.;
const SLOT: Pixels = px(SLOT_WIDTH);
const ENLARGED_SIDE: f32 = 88.;

/// Границы рисунка в исходной системе координат SVG.
struct ViewBox {
    coordinates: String, // Четыре исходных числа для подписи.
    width: f32,          // Ширина в единицах SVG.
    height: f32,         // Высота в единицах SVG.
}

impl ViewBox {
    /// Читает начало координат и размеры, проверяя, что рамку можно нарисовать.
    fn parse(value: &str) -> Option<Self> {
        let parts: Vec<_> = value
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|part| !part.is_empty())
            .collect();
        let [x, y, width, height]: [&str; 4] = parts.as_slice().try_into().ok()?;
        let [x, y, width, height] = [x, y, width, height].map(str::parse::<f32>);
        let (x, y, width, height) = (x.ok()?, y.ok()?, width.ok()?, height.ok()?);
        if ![x, y, width, height].into_iter().all(f32::is_finite) || width <= 0. || height <= 0. {
            return None;
        }
        Some(Self {
            coordinates: parts.join(" "),
            width,
            height,
        })
    }

    /// Вписывает рамку в область показа, сохраняя пропорции viewBox.
    fn preview_size(&self) -> gpui::Size<Pixels> {
        let longest = self.width.max(self.height);
        size(
            px(self.width / longest * ENLARGED_SIDE),
            px(self.height / longest * ENLARGED_SIDE),
        )
    }
}

/// Описывает один файл и его место в списке текущего checkout.
struct Entry {
    number: usize,                  // Номер в алфавитном порядке, начиная с 1.
    filename: SharedString,         // Имя файла для подписи и буфера обмена.
    enlarged: SharedString,         // Ключ увеличенного SVG в источнике ресурсов галереи.
    view_box: Option<ViewBox>,      // None, если у SVG нет пригодного viewBox.
    duplicates: Vec<usize>,         // Номера файлов с теми же байтами.
    lines: Option<Arc<LineWeight>>, // Обводки и заливки SVG. None, если файл не разобрался.
}

/// Выбирает оригинал в центре ползунка и отдельный ресурс для каждого изменённого варианта.
fn preview_path(path: &SharedString, weight: Weight) -> SharedString {
    if weight == Weight::default() {
        path.clone()
    } else {
        format!("weight/{}/{path}", weight.step()).into()
    }
}

impl Entry {
    /// Формирует ссылку на карточку, которую можно вставить в обсуждение.
    fn reference(&self) -> String {
        format!("{} {}", number_label(self.number), self.filename)
    }
}

/// Форматирует номер для карточки и ссылок из других карточек.
fn number_label(number: usize) -> String {
    format!("#{number:03}")
}

/// Держит оригиналы и подготовленные для рамки копии в памяти окна галереи.
struct GalleryAssets {
    svg: HashMap<SharedString, Vec<u8>>, // Байты оригиналов и увеличенных SVG.
    lines: HashMap<SharedString, Arc<LineWeight>>, // Способ примерки по имени файла.
}

impl AssetSource for GalleryAssets {
    /// Возвращает исходный SVG или создаёт выбор ползунка для кеша GPUI.
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if let Some((step, source)) = path
            .strip_prefix("weight/")
            .and_then(|path| path.split_once('/'))
        {
            let original = source.strip_prefix("enlarged/").unwrap_or(source);
            return Ok(self.svg.get(source).map(|svg| {
                let preview = step.parse::<i8>().ok().and_then(|step| {
                    self.lines
                        .get(original)?
                        .preview(svg, Weight::at_step(step))
                });
                Cow::Owned(preview.map_or_else(|| svg.clone(), String::into_bytes))
            }));
        }
        Ok(self.svg.get(path).cloned().map(Cow::Owned))
    }

    /// Перечисляет ключи ресурсов в указанной папке.
    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        Ok(self
            .svg
            .keys()
            .filter(|key| {
                prefix.is_empty()
                    || key.as_ref() == prefix
                    || key
                        .strip_prefix(prefix)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
            .cloned()
            .collect())
    }
}

/// Читает все SVG в папке, назначает номера и связывает побайтово одинаковые файлы.
fn read_catalog(directory: &Path) -> io::Result<(Vec<Entry>, GalleryAssets)> {
    let mut paths = Vec::new();
    for file in fs::read_dir(directory)? {
        let path = file?.path();
        if path.extension().is_some_and(|extension| extension == "svg") && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort_unstable();

    let mut entries = Vec::with_capacity(paths.len());
    let mut assets = HashMap::new();
    let mut line_weights = HashMap::new();
    for (index, path) in paths.into_iter().enumerate() {
        let filename = SharedString::from(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
        let original = fs::read(&path)?;
        let lines = LineWeight::read(&original).map(Arc::new);
        if let Some(lines) = &lines {
            line_weights.insert(filename.clone(), Arc::clone(lines));
        }
        let enlarged = SharedString::from(format!("enlarged/{filename}"));
        let mut view_box = None;
        if let Some((frame, preview)) = enlarged_svg(&original) {
            assets.insert(enlarged.clone(), preview.into_bytes());
            view_box = Some(frame);
        }
        assets.insert(filename.clone(), original);
        entries.push(Entry {
            number: index + 1,
            filename,
            enlarged,
            view_box,
            duplicates: Vec::new(),
            lines,
        });
    }

    let mut files_by_contents: HashMap<&[u8], Vec<usize>> = HashMap::new();
    for entry in &entries {
        files_by_contents
            .entry(&assets[&entry.filename])
            .or_default()
            .push(entry.number);
    }
    for entry in &mut entries {
        entry.duplicates.extend(
            files_by_contents[assets[&entry.filename].as_slice()]
                .iter()
                .copied()
                .filter(|number| *number != entry.number),
        );
    }
    Ok((
        entries,
        GalleryAssets {
            svg: assets,
            lines: line_weights,
        },
    ))
}

/// Подгоняет viewport копии под viewBox, сохраняя исходные координаты и рисунок.
fn enlarged_svg(original: &[u8]) -> Option<(ViewBox, String)> {
    let original = std::str::from_utf8(original).ok()?;
    let document = Document::parse(original).ok()?;
    let root = document.root_element();
    let view_box = ViewBox::parse(root.attribute("viewBox")?)?;
    let mut dimensions: Vec<_> = ["width", "height"]
        .into_iter()
        .filter_map(|name| root.attribute_node(name).map(|attribute| attribute.range()))
        .collect();
    dimensions.sort_unstable_by_key(|range| range.start);

    let mut preview = original.to_owned();
    for range in dimensions.into_iter().rev() {
        preview.replace_range(range, "");
    }
    let tag_start = root.range().start;
    let name_end =
        preview[tag_start..].find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')?;
    preview.insert_str(
        tag_start + name_end,
        &format!(
            r#" width="{}" height="{}""#,
            view_box.width, view_box.height
        ),
    );
    Some((view_box, preview))
}

/// Хранит фильтр и подтверждение последнего копирования в открытом окне.
struct Gallery {
    entries: Vec<Entry>,                          // Полный список в порядке номеров.
    language: Language,                           // Язык окна без подключения к аккаунту.
    duplicates_only: bool,                        // Видны только карточки с подтверждённым дублем.
    last_copied: Option<usize>,                   // Номер последней скопированной карточки.
    weight_editor: Option<usize>,                 // Номер карточки с раскрытым ползунком.
    weight_focus: FocusHandle,                    // Фокус единственного открытого ползунка.
    preview_weights: HashMap<usize, Weight>,      // Изменённые предпросмотры по номерам карточек.
    weight_drag: Option<(usize, Bounds<Pixels>)>, // Карточка и границы дорожки до отпускания мыши.
}

impl Gallery {
    /// Готовит новое окно с исходным видом иконок.
    fn new(entries: Vec<Entry>, language: Language, cx: &mut Context<Self>) -> Self {
        Self {
            entries,
            language,
            duplicates_only: false,
            last_copied: None,
            weight_editor: None,
            weight_focus: cx.focus_handle(),
            preview_weights: HashMap::new(),
            weight_drag: None,
        }
    }

    /// Показывает оригинал, увеличенный viewBox и кнопку копирования ссылки.
    fn card(&self, entry: &Entry, palette: Palette, cx: &Context<Self>) -> Div {
        let target = cx.entity().downgrade();
        let number = entry.number;
        let reference = entry.reference();
        let copy_key = if self.last_copied == Some(number) {
            "icon_gallery.copied"
        } else {
            "icon_gallery.copy"
        };
        let copy = Button::new(("copy-icon", number), self.language.tr(copy_key));
        let weight = self
            .preview_weights
            .get(&number)
            .copied()
            .unwrap_or_default();
        let editing = self.weight_editor == Some(number);
        let edit_key = if editing {
            "icon_gallery.hide_weight"
        } else {
            "icon_gallery.weight"
        };
        let mut edit = Button::new(("edit-weight", number), self.language.tr(edit_key));
        edit.disabled = entry.lines.is_none();
        let width_label = match &entry.lines {
            Some(lines) => match lines.widths_label(weight) {
                Some(widths) => format!("stroke-width {widths}"),
                None => self.language.tr("icon_gallery.filled_width").to_owned(),
            },
            None => self.language.tr("icon_gallery.unknown_width").to_owned(),
        };
        let editor_target = target.clone();
        let duplicate_ids = entry
            .duplicates
            .iter()
            .map(|number| number_label(*number))
            .collect::<Vec<_>>()
            .join(", ");

        div()
            .w(px(250.))
            .max_w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(palette.border)
            .bg(palette.card)
            .child(label(palette, TextRole::Label, entry.reference()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(100.))
                    .bg(palette.field)
                    .rounded_md()
                    .child(
                        div()
                            .w(px(85.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_r_1()
                            .border_color(palette.border)
                            .child(preview_frame(
                                preview_path(&entry.filename, weight),
                                size(SLOT, SLOT),
                                palette,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(entry.view_box.as_ref().map(|frame| {
                                preview_frame(
                                    preview_path(&entry.enlarged, weight),
                                    frame.preview_size(),
                                    palette,
                                )
                            })),
                    ),
            )
            .child(label(
                palette,
                TextRole::Caption,
                match &entry.view_box {
                    Some(frame) => format!("viewBox {}", frame.coordinates),
                    None => self.language.tr("icon_gallery.missing_view_box").to_owned(),
                },
            ))
            .child(label(palette, TextRole::Caption, width_label))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        copy.render(palette, None, move |_, app| {
                            app.write_to_clipboard(ClipboardItem::new_string(reference.clone()));
                            let _ = target.update(app, |gallery, cx| {
                                gallery.last_copied = Some(number);
                                cx.notify();
                            });
                        })
                        .flex_none(),
                    )
                    .child(
                        edit.render(palette, None, move |_, app| {
                            let _ = editor_target.update(app, |gallery, cx| {
                                gallery.weight_editor = if editing { None } else { Some(number) };
                                gallery.weight_drag = None;
                                cx.notify();
                            });
                        })
                        .debug_selector(|| format!("weight-editor-{number}")),
                    ),
            )
            .when(!duplicate_ids.is_empty(), |card| {
                card.child(label(
                    palette,
                    TextRole::Caption,
                    self.language
                        .tr_with("icon_gallery.duplicate", &[("ids", &duplicate_ids)]),
                ))
            })
            .when(editing, |card| {
                card.children(
                    entry
                        .lines
                        .as_ref()
                        .map(|lines| self.weight_slider(number, lines, weight, palette, cx)),
                )
            })
    }

    /// Сохраняет шаг для конкретной карточки и убирает настройку после сброса.
    fn set_weight(&mut self, number: usize, weight: Weight, cx: &mut Context<Self>) {
        if self
            .preview_weights
            .get(&number)
            .copied()
            .unwrap_or_default()
            == weight
        {
            return;
        }
        if weight == Weight::default() {
            self.preview_weights.remove(&number);
        } else {
            self.preview_weights.insert(number, weight);
        }
        cx.notify();
    }

    /// Пересчитывает шаг по горизонтальной координате указателя на дорожке.
    fn set_weight_from_pointer(
        &mut self,
        number: usize,
        bounds: Bounds<Pixels>,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let fraction = (x - bounds.left()) / bounds.size.width;
        self.set_weight(number, Weight::at_fraction(fraction.clamp(0., 1.)), cx);
    }

    /// Рисует шкалу предпросмотра, поддерживающую клик, перетаскивание и стрелки.
    fn weight_slider(
        &self,
        number: usize,
        lines: &LineWeight,
        weight: Weight,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let bounds = Rc::new(Cell::new(None));
        let measured = Rc::clone(&bounds);
        let target = cx.entity().downgrade();
        let adjustment = if lines.adjusts_silhouette() {
            self.language.tr_with(
                "icon_gallery.silhouette_delta",
                &[("delta", &format!("{:+.1}", weight.silhouette_delta()))],
            )
        } else {
            format!("{}%", weight.stroke_percent())
        };
        let drag = cx.listener(move |gallery, event: &gpui::MouseDownEvent, window, cx| {
            if let Some(bounds) = measured.get() {
                window.focus(&gallery.weight_focus);
                gallery.weight_drag = Some((number, bounds));
                gallery.set_weight_from_pointer(number, bounds, event.position.x, cx);
                cx.stop_propagation();
            }
        });
        let keyboard = cx.listener(move |gallery, event: &gpui::KeyDownEvent, _, cx| {
            let current = gallery
                .preview_weights
                .get(&number)
                .copied()
                .unwrap_or_default()
                .step();
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => current - 1,
                "right" | "up" => current + 1,
                "home" => -i8::MAX,
                "end" => i8::MAX,
                _ => return,
            };
            gallery.set_weight(number, Weight::at_step(next), cx);
            cx.stop_propagation();
        });

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(("weight-slider", number))
                    .debug_selector(|| format!("weight-slider-{number}"))
                    .relative()
                    .h(px(24.))
                    .w_full()
                    .cursor_pointer()
                    .track_focus(&self.weight_focus)
                    .tab_stop(true)
                    .focus(|style| style.bg(palette.accent_soft).rounded_md())
                    .on_mouse_down(MouseButton::Left, drag)
                    .on_key_down(keyboard)
                    .child(
                        div()
                            .absolute()
                            .left_2()
                            .right_2()
                            .top(px(10.))
                            .h(px(4.))
                            .bg(palette.text_muted)
                            .rounded_full()
                            .child(
                                div()
                                    .absolute()
                                    .top(px(-3.))
                                    .left(gpui::relative(0.5))
                                    .w(px(1.))
                                    .h(px(10.))
                                    .bg(palette.border),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(-4.))
                                    .left(gpui::relative(weight.fraction()))
                                    .ml(px(-6.))
                                    .size(px(12.))
                                    .rounded_full()
                                    .bg(palette.accent),
                            ),
                    )
                    .child(
                        canvas(
                            move |geometry, _, _| bounds.set(Some(geometry)),
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .left_2()
                        .right_2()
                        .top_0()
                        .bottom_0(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(label(palette, TextRole::Caption, adjustment))
                    .child(
                        Button::new(
                            ("weight-reset", number),
                            self.language.tr("icon_gallery.reset_weight"),
                        )
                        .render(palette, None, move |_, app| {
                            let _ = target.update(app, |gallery, cx| {
                                gallery.set_weight(number, Weight::default(), cx)
                            });
                        })
                        .debug_selector(|| format!("weight-reset-{number}")),
                    ),
            )
    }
}

/// Рисует обводку снаружи области SVG, чтобы сохранить точный размер слота.
fn preview_frame(path: SharedString, dimensions: gpui::Size<Pixels>, palette: Palette) -> Div {
    let stroke = px(2.);
    let horizontal = || div().w_full().h(stroke).flex_none().bg(palette.text_muted);
    let vertical = || {
        div()
            .w(stroke)
            .h(dimensions.height)
            .flex_none()
            .bg(palette.text_muted)
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(dimensions.width + stroke * 2.)
        .child(horizontal())
        .child(
            div()
                .flex()
                .child(vertical())
                .child(
                    svg()
                        .path(path)
                        .w(dimensions.width)
                        .h(dimensions.height)
                        .flex_none()
                        .text_color(palette.text),
                )
                .child(vertical()),
        )
        .child(horizontal())
}

impl Render for Gallery {
    /// Рисует заголовок с фильтром и прокручиваемую сетку карточек.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_mode(window.appearance().into()).with_window_input(window, cx);
        let target = cx.entity().downgrade();
        let visible = self
            .entries
            .iter()
            .filter(|entry| !self.duplicates_only || !entry.duplicates.is_empty());
        let count = self.language.tr_with(
            "icon_gallery.count",
            &[
                ("visible", &visible.clone().count().to_string()),
                ("total", &self.entries.len().to_string()),
            ],
        );
        let filter_key = if self.duplicates_only {
            "icon_gallery.show_all"
        } else {
            "icon_gallery.only_duplicates"
        };
        let filter = Button::new("duplicate-filter", self.language.tr(filter_key));

        div()
            .relative()
            .id("icon-gallery")
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .child(track_focus_input(cx))
            .on_action(|_: &Next, window, _| window.focus_next())
            .on_action(|_: &Previous, window, _| window.focus_prev())
            .on_mouse_move(cx.listener(|gallery, event: &gpui::MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some((number, bounds)) = gallery.weight_drag {
                        gallery.set_weight_from_pointer(number, bounds, event.position.x, cx);
                    }
                } else {
                    gallery.weight_drag = None;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|gallery, _, _, _| {
                    gallery.weight_drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|gallery, _, _, _| {
                    gallery.weight_drag = None;
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .px_5()
                    .py_3()
                    .bg(palette.surface)
                    .border_b_1()
                    .border_color(palette.border)
                    .child(label(
                        palette,
                        TextRole::Heading,
                        self.language.tr("icon_gallery.title"),
                    ))
                    .child(label(
                        palette,
                        TextRole::Body,
                        self.language.tr("icon_gallery.help"),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(filter.render(palette, None, move |_, app| {
                                let _ = target.update(app, |gallery, cx| {
                                    gallery.duplicates_only = !gallery.duplicates_only;
                                    gallery.weight_drag = None;
                                    cx.notify();
                                });
                            }))
                            .child(label(palette, TextRole::Caption, count)),
                    ),
            )
            .child(
                div()
                    .id(if self.duplicates_only {
                        "duplicates"
                    } else {
                        "all-icons"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_5()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap_3()
                            .when(
                                self.duplicates_only && visible.clone().next().is_none(),
                                |grid| {
                                    grid.child(label(
                                        palette,
                                        TextRole::Body,
                                        self.language.tr("icon_gallery.no_duplicates"),
                                    ))
                                },
                            )
                            .children(visible.map(|entry| self.card(entry, palette, cx))),
                    ),
            )
    }
}

/// Открывает каталог SVG из исходников текущего checkout.
pub fn run() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
    let (entries, assets) = read_catalog(&directory).expect("Не удалось прочитать папку иконок");
    let language = if std::env::args().any(|arg| arg == "--en") {
        Language::available()
            .find(|language| language.code() == "en")
            .unwrap_or(Language::Ru)
    } else {
        Language::Ru
    };

    Application::new()
        .with_assets(assets)
        .run(move |app: &mut App| {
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
            let bounds = Bounds::centered(None, size(px(1120.), px(820.)), app);
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(340.), px(340.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(language.tr("icon_gallery.title").into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |_, app| app.new(|cx| Gallery::new(entries, language, cx)),
            )
            .expect("Не удалось открыть галерею иконок");
            app.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет общую рамку и центрирование по пикселям реального SVG, включая обводки.
    #[test]
    fn icon_assets_share_view_box_and_visible_padding() {
        use resvg::{tiny_skia, usvg};

        const SCALE: u32 = 12;
        const SIDE: u32 = 24 * SCALE;
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let (entries, assets) = read_catalog(&directory).unwrap();
        assert!(!entries.is_empty());

        for entry in entries {
            let filename = &entry.filename;
            let view_box = entry
                .view_box
                .as_ref()
                .expect("у каждой иконки есть viewBox");
            assert_eq!(view_box.coordinates, "0 0 24 24", "{filename}");
            let original = assets.load(filename).unwrap().unwrap();
            let tree = usvg::Tree::from_data(&original, &usvg::Options::default()).unwrap();
            assert_eq!(
                (tree.size().width(), tree.size().height()),
                (24., 24.),
                "{filename}"
            );

            let mut image = tiny_skia::Pixmap::new(SIDE, SIDE).unwrap();
            let scale = SCALE as f32;
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(scale, scale),
                &mut image.as_mut(),
            );
            let [left, top, right, bottom] = image
                .pixels()
                .iter()
                .enumerate()
                .filter(|(_, pixel)| pixel.alpha() >= 16)
                .fold(
                    [SIDE, SIDE, 0, 0],
                    |[left, top, right, bottom], (index, _)| {
                        let (x, y) = (index as u32 % SIDE, index as u32 / SIDE);
                        [left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1)]
                    },
                );
            assert!(left < right && top < bottom, "{filename} должна быть видна");
            let longest = (right - left).max(bottom - top) as f32 / scale;
            assert!(
                (longest - 20.).abs() <= 0.25,
                "{filename} занимает {longest:.2} вместо 20"
            );
            assert!(
                (left + right).abs_diff(SIDE) <= 3 && (top + bottom).abs_diff(SIDE) <= 3,
                "{filename} не по центру рабочей области"
            );
        }
    }

    /// Проверяет, что после отбора дублей ссылки сохраняют номера из полного списка.
    #[test]
    fn catalog_numbers_distinct_filenames_and_links_exact_duplicates() {
        let directory = tempfile::tempdir().unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"/>"#;
        fs::write(directory.path().join("z.svg"), svg).unwrap();
        fs::write(directory.path().join("a.svg"), svg).unwrap();
        fs::write(directory.path().join("middle.svg"), format!("{svg}\n")).unwrap();
        fs::write(directory.path().join("LICENSE"), svg).unwrap();

        let (entries, assets) = read_catalog(directory.path()).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].reference(), "#001 a.svg");
        assert_eq!(entries[0].duplicates, [3]);
        assert!(entries[1].duplicates.is_empty());
        assert_eq!(entries[2].reference(), "#003 z.svg");
        assert_eq!(entries[2].duplicates, [1]);
        assert_eq!(
            assets.load("a.svg").unwrap().unwrap().as_ref(),
            svg.as_bytes()
        );
    }

    /// Проверяет рамку для прямоугольного viewBox, смещённого относительно viewport.
    #[test]
    fn enlarged_preview_uses_view_box_dimensions_and_preserves_its_origin() {
        let svg = br#"<svg width='24px' height='20px' viewBox='-2, 3, 10, 5'><rect width='2' height='3'/></svg>"#;
        let (frame, preview) = enlarged_svg(svg).unwrap();
        assert_eq!(frame.coordinates, "-2 3 10 5");
        assert_eq!(frame.preview_size(), size(px(88.), px(44.)));
        let doc = Document::parse(&preview).unwrap();
        let root = doc.root_element();
        assert_eq!(root.attribute("viewBox"), Some("-2, 3, 10, 5"));
        assert_eq!(root.attribute("width"), Some("10"));
        assert_eq!(root.attribute("height"), Some("5"));
        assert_eq!(
            root.first_element_child().unwrap().attribute("width"),
            Some("2")
        );
    }

    /// Проверяет, что галерея подставляет новый SVG для обоих размеров и возвращает оригинал на нуле.
    #[test]
    fn adjusted_assets_keep_both_preview_sizes() {
        let directory = tempfile::tempdir().unwrap();
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 12 18"><path d="M4 8H8V10H4Z"/></svg>"#;
        fs::write(directory.path().join("filled.svg"), svg).unwrap();
        let (entries, assets) = read_catalog(directory.path()).unwrap();
        let entry = &entries[0];
        for (path, dimensions) in [
            (&entry.filename, ("24", "24")),
            (&entry.enlarged, ("12", "18")),
        ] {
            let key = preview_path(path, Weight::at_step(-2));
            let preview = assets.load(&key).unwrap().unwrap();
            let doc = Document::parse(std::str::from_utf8(preview.as_ref()).unwrap()).unwrap();
            let root = doc.root_element();
            assert_eq!(root.attribute("width"), Some(dimensions.0));
            assert_eq!(root.attribute("height"), Some(dimensions.1));
            assert!(
                root.descendants()
                    .any(|node| node.attribute("operator") == Some("erode"))
            );
        }
        let key = preview_path(&entry.filename, Weight::default());
        assert_eq!(assets.load(&key).unwrap().unwrap().as_ref(), svg);
    }

    /// Открывает шкалу кликом, проверяет перетаскивание и сбрасывает вид карточки.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn slider_changes_one_card_with_pointer_and_keyboard(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 11H20V13H4Z"/></svg>"#;
        fs::write(directory.path().join("first.svg"), svg).unwrap();
        fs::write(directory.path().join("second.svg"), svg).unwrap();
        let (entries, _) = read_catalog(directory.path()).unwrap();
        let (gallery, ui) = cx.add_window_view(|_, cx| Gallery::new(entries, Language::Ru, cx));
        let modifiers = gpui::Modifiers::none();
        ui.run_until_parked();
        let edit = ui.debug_bounds("weight-editor-1").unwrap();
        ui.simulate_click(edit.center(), modifiers);
        ui.run_until_parked();
        let slider = ui.debug_bounds("weight-slider-1").unwrap();
        let right = gpui::point(slider.right() - px(2.), slider.center().y);
        ui.simulate_mouse_down(slider.center(), MouseButton::Left, modifiers);
        ui.simulate_mouse_move(right, MouseButton::Left, modifiers);
        ui.simulate_mouse_up(right, MouseButton::Left, modifiers);
        ui.run_until_parked();
        ui.read(|app| {
            assert_eq!(gallery.read(app).preview_weights[&1].step(), 3);
            assert!(!gallery.read(app).preview_weights.contains_key(&2));
        });
        ui.simulate_keystrokes("left");
        ui.read(|app| assert_eq!(gallery.read(app).preview_weights[&1].step(), 2));
        let reset = ui.debug_bounds("weight-reset-1").unwrap();
        ui.simulate_click(reset.center(), modifiers);
        ui.read(|app| assert!(gallery.read(app).preview_weights.is_empty()));
    }
}
