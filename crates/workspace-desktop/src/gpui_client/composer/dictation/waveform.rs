//! Хранит уровни микрофона и рисует узкую дорожку голосовой волны.
//! Сначала описан буфер RMS, затем его фильтр, геометрия столбиков и отрисовка GPUI Canvas.

use std::{collections::VecDeque, time::Instant};

use gpui::{Bounds, IntoElement, canvas, div, fill, point, prelude::*, px, rgb, size};

const SAMPLE_COUNT: usize = 512;
const LANE_HEIGHT: f32 = 40.;
const BAR_WIDTH: f32 = 2.;
const BAR_GAP: f32 = 2.;
const BAR_PITCH: f32 = BAR_WIDTH + BAR_GAP;
const HORIZONTAL_INSET: f32 = 8.;
const QUIET_HEIGHT: f32 = 2.;
const MAX_BAR_HEIGHT: f32 = 27.;
const RMS_FLOOR: f32 = 0.008;
const RMS_CEILING: f32 = 0.08;
const TRANSITION_MILLIS: u64 = 50;
const TRANSITION_EPSILON: f32 = 0.1;

/// Хранит последние уровни микрофона, которые образуют волну от старых значений к новым.
#[derive(Default)]
pub(super) struct Waveform {
    levels: VecDeque<f32>, // Отфильтрованные RMS-уровни, от старых к новым.
    last_level: f32,       // Последний уровень для сглаживания коротких скачков.
    transition: Option<Transition>, // Короткий переход последнего уровня и сдвига истории.
}

/// Хранит время и амплитуды короткого перехода между аудиоблоками.
#[derive(Clone, Copy)]
struct Transition {
    started_at: Instant, // Время начала перехода.
    from: f32,           // Уровень на первом кадре.
    to: f32,             // Уровень после завершения перехода.
}

impl Waveform {
    /// Добавляет измерение и сглаживает резкие перепады громкости между соседними блоками.
    pub(super) fn push(&mut self, level: f32) {
        let now = Instant::now();
        let from = self.display_level_at(now);
        let level = if level.is_finite() {
            level.clamp(0., 1.)
        } else {
            0.
        };
        // Быстрее реагируем на начало речи и мягче затухаем между слогами.
        let smoothing = if level > self.last_level { 0.62 } else { 0.34 };
        self.last_level += (level - self.last_level) * smoothing;
        self.levels.push_back(self.last_level);
        while self.levels.len() > SAMPLE_COUNT {
            self.levels.pop_front();
        }
        let new_shape = bar_height(self.last_level);
        let history_moves_visibly = self
            .levels
            .iter()
            .rev()
            .skip(1)
            .any(|previous| (bar_height(*previous) - new_shape).abs() > TRANSITION_EPSILON);
        self.transition = ((bar_height(from) - new_shape).abs() > TRANSITION_EPSILON
            || history_moves_visibly)
            .then_some(Transition {
                started_at: now,
                from,
                to: self.last_level,
            });
    }

    /// Убирает историю после остановки или отмены записи.
    pub(super) fn clear(&mut self) {
        self.levels.clear();
        self.last_level = 0.;
        self.transition = None;
    }

    /// Завершает переход, сохраняя текущую высоту последнего столбика.
    pub(super) fn freeze(&mut self, now: Instant) {
        let level = self.display_level_at(now);
        self.last_level = level;
        if let Some(latest) = self.levels.back_mut() {
            *latest = level;
        }
        self.transition = None;
    }

    /// Рисует штрихи шириной 2 pt и шагом 4 pt по центру всей доступной полосы.
    pub(super) fn element(&self, animate: bool) -> impl IntoElement + 'static {
        let levels: Vec<f32> = if animate {
            self.levels.iter().copied().collect()
        } else {
            Vec::new()
        };
        let transition = self.transition.filter(|_| animate);
        let color = rgb(0x626262);
        div()
            .id("composer-dictation-waveform")
            .w_full()
            .h(px(LANE_HEIGHT))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let heights = bar_heights(f32::from(bounds.size.width), &levels, animate);
                        let Some(latest_index) = heights.len().checked_sub(1) else {
                            return;
                        };
                        let progress = transition
                            .map(|transition| transition_progress(transition, Instant::now()))
                            .unwrap_or(1.);
                        if progress < 1. {
                            window.request_animation_frame();
                        }
                        let shift = (1. - progress) * BAR_PITCH;
                        let latest_height = transition.map_or_else(
                            || {
                                levels
                                    .last()
                                    .copied()
                                    .map(bar_height)
                                    .unwrap_or(QUIET_HEIGHT)
                            },
                            |transition| {
                                bar_height(
                                    transition.from + (transition.to - transition.from) * progress,
                                )
                            },
                        );
                        let middle = bounds.origin.y + bounds.size.height * 0.5;
                        let first_sample =
                            heights_len(f32::from(bounds.size.width)).saturating_sub(levels.len());
                        for (index, height) in heights.into_iter().enumerate() {
                            let is_latest = index == latest_index;
                            let height = if animate && is_latest {
                                latest_height
                            } else {
                                height
                            };
                            let x = bounds.origin.x
                                + px(HORIZONTAL_INSET
                                    + index as f32 * BAR_PITCH
                                    + if is_latest || index < first_sample {
                                        0.
                                    } else {
                                        shift
                                    });
                            let top = middle - px(height / 2.);
                            let bar = Bounds {
                                origin: point(x, top),
                                size: size(px(BAR_WIDTH), px(height)),
                            };
                            window.paint_quad(fill(bar, color).corner_radii(px(BAR_WIDTH / 2.)));
                        }
                    },
                )
                .size_full(),
            )
            .debug_selector(|| "composer-dictation-waveform".into())
    }

    /// Возвращает текущую переходную амплитуду для непрерывного следующего измерения.
    fn display_level_at(&self, now: Instant) -> f32 {
        self.transition.map_or(self.last_level, |transition| {
            let progress = transition_progress(transition, now);
            transition.from + (transition.to - transition.from) * progress
        })
    }
}

/// Ограничивает прогресс перехода промежутком от нуля до единицы.
fn transition_progress(transition: Transition, now: Instant) -> f32 {
    (now.duration_since(transition.started_at).as_secs_f32() / (TRANSITION_MILLIS as f32 / 1_000.))
        .clamp(0., 1.)
}

/// Вычисляет число физических штрихов, помещающихся между горизонтальными отступами.
fn heights_len(width: f32) -> usize {
    let usable_width = (width - HORIZONTAL_INSET * 2.).max(0.);
    ((usable_width + BAR_GAP) / BAR_PITCH).floor() as usize
}

/// Рассчитывает видимые столбики и сохраняет порядок истории слева направо.
fn bar_heights(width: f32, levels: &[f32], animate: bool) -> Vec<f32> {
    let count = heights_len(width);
    if count == 0 {
        return Vec::new();
    }

    // При выключенном движении сигнал не меняет кадр: остаётся ровная линия точек.
    let mut heights = vec![QUIET_HEIGHT; count];
    if !animate || levels.is_empty() {
        return heights;
    }

    let visible_count = levels.len().min(count);
    let first_visible = levels.len() - visible_count;
    let first_slot = count - visible_count;
    for (slot, level) in (first_slot..count).zip(levels[first_visible..].iter().copied()) {
        heights[slot] = bar_height(level);
    }
    heights
}

/// Преобразует RMS в высоту: уровни 0.02–0.04 занимают заметную часть полосы, пики выше 0.08 насыщаются.
fn bar_height(level: f32) -> f32 {
    let level = if level.is_finite() {
        level.clamp(0., 1.)
    } else {
        0.
    };
    let signal = ((level - RMS_FLOOR) / (RMS_CEILING - RMS_FLOOR)).clamp(0., 1.);
    QUIET_HEIGHT + signal.sqrt() * (MAX_BAR_HEIGHT - QUIET_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Нулевая громкость остаётся центральными точками, а речь заметно растит полосы.
    #[test]
    fn rms_level_shapes_centered_bars() {
        assert_eq!(bar_height(0.), QUIET_HEIGHT);
        assert_eq!(bar_height(0.005), QUIET_HEIGHT);
        assert!((12. ..15.).contains(&bar_height(0.02)));
        assert!((17. ..20.).contains(&bar_height(0.04)));
        assert!((23. ..26.).contains(&bar_height(0.07)));
        assert!(bar_height(0.02) < bar_height(0.04));
        assert!(bar_height(0.04) < bar_height(0.07));
        assert_eq!(bar_height(0.09), MAX_BAR_HEIGHT);
        assert_eq!(bar_height(1.), MAX_BAR_HEIGHT);
    }

    /// Сглаживание не мешает обычным уровням занять заметную высоту после начала речи.
    #[test]
    fn sustained_speech_level_grows_past_the_quiet_dots() {
        let mut waveform = Waveform::default();
        for _ in 0..8 {
            waveform.push(0.03);
        }

        let height = bar_height(waveform.last_level);
        assert!(height > 15., "ожидалась заметная высота, получено {height}");
        assert!(height < MAX_BAR_HEIGHT, "нужен запас до полной высоты");
    }

    /// Отключённая анимация даёт одинаковые точки при разной громкости и узкой ширине.
    #[test]
    fn disabled_motion_keeps_narrow_waveform_as_even_dots() {
        let width = 32.;
        let quiet = bar_heights(width, &[0.; 40], false);
        let loud = bar_heights(width, &[1.; 40], false);

        assert_eq!(quiet.len(), 4);
        assert_eq!(quiet, loud);
        assert!(quiet.iter().all(|height| *height == QUIET_HEIGHT));
    }

    /// Короткий буфер заполняется справа; самые новые измерения остаются справа.
    #[test]
    fn new_samples_advance_from_right_and_old_samples_leave_the_visible_window() {
        let heights = bar_heights(32., &[0.04, 0.22], true);

        assert_eq!(heights.len(), 4);
        assert_eq!(heights[0], QUIET_HEIGHT);
        assert_eq!(heights[1], QUIET_HEIGHT);
        assert!(heights[2] < heights[3]);
    }

    /// Фильтр не пропускает NaN и после очистки начинает новую дорожку с тишины.
    #[test]
    fn push_sanitizes_input_and_clear_resets_filter() {
        let mut waveform = Waveform::default();
        waveform.push(f32::NAN);
        waveform.push(1.);
        assert!(waveform.levels.iter().all(|level| level.is_finite()));
        assert!(waveform.last_level > 0.);

        waveform.clear();
        assert!(waveform.levels.is_empty());
        assert_eq!(waveform.last_level, 0.);
    }

    /// Остановка фиксирует текущую амплитуду и убирает запросы кадров.
    #[test]
    fn freeze_ends_transition_without_changing_the_current_bar() {
        let mut waveform = Waveform::default();
        waveform.push(0.5);
        let now = waveform.transition.unwrap().started_at
            + std::time::Duration::from_millis(TRANSITION_MILLIS / 2);
        let level = waveform.display_level_at(now);

        waveform.freeze(now);

        assert!(waveform.transition.is_none());
        assert_eq!(waveform.last_level, level);
        assert_eq!(waveform.levels.back().copied(), Some(level));
    }
}
