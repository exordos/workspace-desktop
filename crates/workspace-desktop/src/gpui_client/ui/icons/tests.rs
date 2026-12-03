//! Проверяет ключи ресурсов и фактическую толщину иконок при отрисовке SVG.

use gpui::AssetSource;
use resvg::{tiny_skia, usvg};

use super::{Icon, IconWeight, WorkspaceAssets};

const OUTLINE_ICONS: [Icon; 7] = [
    Icon::MailFile,
    Icon::MailListChecks,
    Icon::MailSend,
    Icon::MessageTime,
    Icon::StatusEmojiActivities,
    Icon::StatusEmojiObjects,
    Icon::StatusEmojiSymbols,
];
const WEIGHTS: [IconWeight; 3] = [IconWeight::Light, IconWeight::Regular, IconWeight::Bold];

/// Собирает видимые обводки вместе с масштабом, применённым к каждой из них.
fn stroke_widths(group: &usvg::Group, widths: &mut Vec<f32>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(group) => stroke_widths(group, widths),
            usvg::Node::Path(path) if path.is_visible() => {
                if let Some(stroke) = path.stroke().filter(|stroke| stroke.opacity().get() > 0.) {
                    // При равномерном масштабе ширина обводки меняется на тот же множитель.
                    let (x, y) = path.abs_transform().get_scale();
                    assert!(
                        (x - y).abs() < 0.001,
                        "масштаб обводки должен быть равномерным"
                    );
                    widths.push(stroke.width().get() * x);
                }
            }
            _ => {}
        }
    }
}

/// Измеряет суммарную непрозрачность отрисованной иконки в слоте 24 × 24.
fn rendered_alpha(tree: &usvg::Tree) -> u32 {
    const SCALE: u32 = 4;
    const SIDE: u32 = 24 * SCALE;
    let mut image = tiny_skia::Pixmap::new(SIDE, SIDE).unwrap();
    let scale = SCALE as f32;
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut image.as_mut(),
    );
    image
        .pixels()
        .iter()
        .map(|pixel| u32::from(pixel.alpha()))
        .sum()
}

/// Проверяет, что кеш GPUI видит каждую толщину как отдельный ресурс иконки.
#[test]
fn outline_weights_use_distinct_resource_paths() {
    for icon in OUTLINE_ICONS {
        assert!(icon.supports_custom_weight(), "{icon:?}");
        let [light, regular, bold] = WEIGHTS.map(|weight| icon.path_with_weight(weight));
        assert_eq!(regular.as_ref(), icon.path());
        assert_ne!(light, regular, "{icon:?}");
        assert_ne!(regular, bold, "{icon:?}");
        assert_ne!(light, bold, "{icon:?}");
    }
}

/// Загружает каждый вариант и сверяет толщину его линий и видимый результат в одном слоте.
#[test]
fn outline_weights_match_the_24_unit_grid_and_render_at_distinct_widths() {
    let expected_weights = [
        (IconWeight::Light, 1.25),
        (IconWeight::Regular, 1.5),
        (IconWeight::Bold, 2.),
    ];
    for icon in OUTLINE_ICONS {
        let coverage = expected_weights.map(|(weight, expected)| {
            assert_eq!(weight.width(), expected);
            let path = icon.path_with_weight(weight);
            let svg = WorkspaceAssets
                .load(&path)
                .unwrap()
                .expect("SVG по ключу толщины должен быть доступен GPUI");
            let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).unwrap();
            assert_eq!(
                (tree.size().width(), tree.size().height()),
                (24., 24.),
                "{icon:?}, {weight:?}"
            );
            let mut widths = Vec::new();
            stroke_widths(tree.root(), &mut widths);
            assert!(!widths.is_empty(), "{icon:?} должна содержать обводку");
            for width in widths {
                assert!(
                    (width - expected).abs() < 0.005,
                    "{icon:?}, {weight:?}: ширина обводки {width}, ожидалась {expected}"
                );
            }
            rendered_alpha(&tree)
        });
        assert!(
            0 < coverage[0] && coverage[0] < coverage[1] && coverage[1] < coverage[2],
            "{icon:?}: более широкие линии должны занимать больше площади, {coverage:?}"
        );
    }
}

/// Проверяет путь и ресурс у иконок с заливкой и смешанным рисунком при любом выборе толщины.
#[test]
fn filled_and_mixed_icons_keep_the_original_resource() {
    for icon in [Icon::Copy, Icon::ComposerSpoiler, Icon::Envelope] {
        assert!(!icon.supports_custom_weight(), "{icon:?}");
        let original = WorkspaceAssets.load(icon.path()).unwrap().unwrap();
        for weight in WEIGHTS {
            let path = icon.path_with_weight(weight);
            assert_eq!(path.as_ref(), icon.path(), "{icon:?}, {weight:?}");
            let svg = WorkspaceAssets.load(&path).unwrap().unwrap();
            assert_eq!(svg, original, "{icon:?}, {weight:?}");
        }
    }
}
