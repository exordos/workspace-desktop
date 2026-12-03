//! Читает ширину обводок SVG и строит временные варианты толщины для галереи.

use resvg::usvg::{Group, Node, Options, Tree, WriteOptions};
use roxmltree::Document;

/// Шаг ползунка от более тонкого рисунка к более толстому. Ноль оставляет оригинал.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Weight(i8); // Число шагов относительно центра.

impl Weight {
    const LIMIT: i8 = 3;

    /// Превращает положение указателя на дорожке в ближайший шаг.
    pub(super) fn at_fraction(fraction: f32) -> Self {
        Self::at_step(((fraction * 2. - 1.) * f32::from(Self::LIMIT)).round() as i8)
    }

    /// Ограничивает шаг краями ползунка.
    pub(super) fn at_step(step: i8) -> Self {
        Self(step.clamp(-Self::LIMIT, Self::LIMIT))
    }

    /// Возвращает шаг для клавиатуры и адреса варианта SVG.
    pub(super) fn step(self) -> i8 {
        self.0
    }

    /// Возвращает положение бегунка от 0 до 1.
    pub(super) fn fraction(self) -> f32 {
        f32::from(self.0 + Self::LIMIT) / f32::from(2 * Self::LIMIT)
    }

    /// Умножает исходную ширину обводки, сохраняя различия между линиями одного SVG.
    fn stroke_scale(self) -> f32 {
        f32::from(self.stroke_percent()) / 100.
    }

    /// Возвращает ширину обводки в процентах от исходной для подписи ползунка.
    pub(super) fn stroke_percent(self) -> i16 {
        100 + i16::from(self.0) * 25
    }

    /// Возвращает примерное изменение толщины заливки в слоте шириной 24 px.
    pub(super) fn silhouette_delta(self) -> f32 {
        f32::from(self.0) * 0.5
    }
}

/// Описывает видимые обводки и заливки после применения стилей SVG.
#[derive(Default)]
pub(super) struct LineWeight {
    widths: Vec<f32>, // Разные исходные stroke-width в единицах путей SVG.
    has_fill: bool,   // Есть залитый путь, которому нужна примерка по силуэту.
}

impl LineWeight {
    /// Читает обводки, включая значения из CSS, наследования и SVG по умолчанию.
    pub(super) fn read(svg: &[u8]) -> Option<Self> {
        let tree = Tree::from_data(svg, &Options::default()).ok()?;
        let mut lines = Self::default();
        lines.read_group(tree.root());
        lines.widths.sort_unstable_by(f32::total_cmp);
        lines.widths.dedup();
        Some(lines)
    }

    /// Собирает параметры путей, которые попали в дерево отрисовки.
    fn read_group(&mut self, group: &Group) {
        for node in group.children() {
            match node {
                Node::Group(group) => self.read_group(group),
                Node::Path(path) if path.is_visible() => {
                    self.has_fill |= path.fill().is_some_and(|fill| fill.opacity().get() > 0.);
                    if let Some(stroke) = path.stroke().filter(|stroke| stroke.opacity().get() > 0.)
                    {
                        self.widths.push(stroke.width().get());
                    }
                }
                _ => {}
            }
        }
    }

    /// Показывает, что бегунок меняет силуэт заливки или смешанной иконки целиком.
    pub(super) fn adjusts_silhouette(&self) -> bool {
        self.has_fill || self.widths.is_empty()
    }

    /// Собирает разные ширины обводки в одну строку для карточки.
    pub(super) fn widths_label(&self, weight: Weight) -> Option<String> {
        if self.widths.is_empty() {
            return None;
        }
        let scale = if self.adjusts_silhouette() {
            1.
        } else {
            weight.stroke_scale()
        };
        Some(
            self.widths
                .iter()
                .map(|width| {
                    format!("{:.3}", width * scale)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join(" / "),
        )
    }

    /// Создаёт SVG предпросмотра с изменённой обводкой или фильтром толщины заливки.
    pub(super) fn preview(&self, original: &[u8], weight: Weight) -> Option<String> {
        let tree = Tree::from_data(original, &Options::default()).ok()?;
        let mut svg = tree.to_string(&WriteOptions::default());
        if !self.adjusts_silhouette() {
            let doc = Document::parse(&svg).ok()?;
            let edits: Vec<_> = doc
                .descendants()
                .filter(|node| {
                    node.has_tag_name("path")
                        && node
                            .attribute("stroke")
                            .is_some_and(|stroke| stroke != "none")
                })
                .map(|node| match node.attribute_node("stroke-width") {
                    Some(attribute) => {
                        let width: f32 = attribute
                            .value()
                            .parse()
                            .expect("usvg записывает ширину числом");
                        (
                            attribute.range_value(),
                            (width * weight.stroke_scale()).to_string(),
                        )
                    }
                    None => {
                        // usvg не записывает атрибут для стандартной ширины 1.
                        let end = node.range().start + "<path".len();
                        (
                            end..end,
                            format!(r#" stroke-width="{}""#, weight.stroke_scale()),
                        )
                    }
                })
                .collect();
            for (range, value) in edits.into_iter().rev() {
                svg.replace_range(range, &value);
            }
            return Some(svg);
        }

        let delta = weight.silhouette_delta();
        if delta == 0. {
            return Some(svg);
        }
        let width = tree.size().width();
        let height = tree.size().height();
        // Линия меняется с двух сторон. Радиус фильтра равен половине изменения толщины.
        let radius = delta.abs() * width / (2. * super::SLOT_WIDTH);
        let operator = if delta > 0. { "dilate" } else { "erode" };
        let start = svg.find('>')? + 1;
        let end = svg.rfind("</svg>")?;
        let filter = format!(
            r#"<defs><filter id="gallery-weight" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}"><feMorphology operator="{operator}" radius="{radius}"/></filter></defs><g filter="url(#gallery-weight)">"#,
            -radius,
            -radius,
            width + 2. * radius,
            height + 2. * radius,
        );
        svg.insert_str(end, "</g>");
        svg.insert_str(start, &filter);
        Some(svg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Измеряет суммарную непрозрачность после обычной отрисовки SVG.
    fn alpha_sum(svg: &[u8]) -> u32 {
        let tree = Tree::from_data(svg, &Options::default()).unwrap();
        let mut pixmap = resvg::tiny_skia::Pixmap::new(192, 192).unwrap();
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(8., 8.),
            &mut pixmap.as_mut(),
        );
        pixmap
            .pixels()
            .iter()
            .map(|pixel| u32::from(pixel.alpha()))
            .sum()
    }

    /// Проверяет, что бегунок меняет фактическую ширину обводки из CSS.
    #[test]
    fn stroke_width_uses_computed_svg_values() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><style>.line {stroke: black; stroke-width: 2; fill: none;}</style><path class="line" d="M4 12H20"/></svg>"#;
        let lines = LineWeight::read(svg).unwrap();
        assert!(!lines.adjusts_silhouette());
        let thicker = Weight::at_step(2);
        assert_eq!(lines.widths_label(Weight::default()).as_deref(), Some("2"));
        assert_eq!(lines.widths_label(thicker).as_deref(), Some("3"));
        assert!(alpha_sum(lines.preview(svg, thicker).unwrap().as_bytes()) > alpha_sum(svg));
    }

    /// Проверяет, что у залитой линии сдвигаются обе границы видимого рисунка.
    #[test]
    fn filled_path_can_be_thinned_and_thickened() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 11H20V13H4Z"/></svg>"#;
        let lines = LineWeight::read(svg).unwrap();
        assert!(lines.adjusts_silhouette());
        assert!(lines.widths_label(Weight::default()).is_none());
        let thinner = lines.preview(svg, Weight::at_step(-2)).unwrap();
        let thicker = lines.preview(svg, Weight::at_step(2)).unwrap();
        assert!(alpha_sum(thinner.as_bytes()) < alpha_sum(svg));
        assert!(alpha_sum(thicker.as_bytes()) > alpha_sum(svg));
    }
}
