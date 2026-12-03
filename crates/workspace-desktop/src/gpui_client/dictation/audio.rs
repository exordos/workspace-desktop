//! Хранит ограниченный фрагмент аудио для прогрева модели и повторного распознавания.
//! Сначала приведены типы окна и кольцевого буфера, затем потоковый пересчёт частоты и тесты.

use std::collections::VecDeque;

pub(super) const SAMPLE_RATE: u32 = 16_000;
const AUDIO_BUFFER_SECONDS: usize = 60;

/// Недавний монофрагмент с его позицией в полной записи.
pub(super) struct AudioWindow {
    pub(super) start_sample: u64, // Индекс первого образца от начала записи.
    pub(super) samples: Vec<f32>, // Моноаудио 16 кГц для локальной модели.
}

/// Хранит до минуты звука, чтобы сохранить начало, пока проверяется и загружается модель.
pub(super) struct AudioRing {
    samples: VecDeque<f32>,        // Последние образцы в формате 16 кГц.
    start_sample: u64,             // Индекс первого образца от начала записи.
    capacity: usize,               // Максимальное число образцов в буфере.
    resampler: StreamingResampler, // Сохраняет фазу между соседними блоками микрофона.
}

impl AudioRing {
    /// Готовит ограниченный буфер для частоты системного микрофона.
    pub(super) fn new(input_rate: u32) -> Self {
        Self {
            samples: VecDeque::with_capacity(SAMPLE_RATE as usize * AUDIO_BUFFER_SECONDS),
            start_sample: 0,
            capacity: SAMPLE_RATE as usize * AUDIO_BUFFER_SECONDS,
            resampler: StreamingResampler::new(input_rate.max(1)),
        }
    }

    /// Добавляет монообразцы и удаляет старые данные после достижения предела памяти.
    pub(super) fn push_mono(&mut self, samples: &[f32]) {
        self.samples.extend(self.resampler.push(samples));
        while self.samples.len() > self.capacity {
            self.samples.pop_front();
            self.start_sample = self.start_sample.saturating_add(1);
        }
    }

    /// Копирует последний отрезок, чтобы распознавание не блокировало микрофон.
    pub(super) fn snapshot(&self, max_samples: usize) -> AudioWindow {
        let skip = self.samples.len().saturating_sub(max_samples);
        AudioWindow {
            start_sample: self.start_sample.saturating_add(skip as u64),
            samples: self.samples.iter().skip(skip).copied().collect(),
        }
    }

    /// Копирует только новые образцы. При потере звука возвращает индекс начала буфера.
    #[cfg(feature = "gigaam-dictation")]
    pub(super) fn snapshot_since(&self, position: u64) -> Result<AudioWindow, u64> {
        let skip = position
            .checked_sub(self.start_sample)
            .ok_or(self.start_sample)?;
        Ok(AudioWindow {
            start_sample: position,
            samples: self.samples.iter().skip(skip as usize).copied().collect(),
        })
    }

    /// Возвращает индекс первого сохранённого образца для проверки потери буфера прогрева.
    pub(super) fn start_sample(&self) -> u64 {
        self.start_sample
    }

    /// Возвращает число образцов, доступных для распознавания.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.samples.len()
    }
}

/// Пересчитывает входную частоту, сохраняя положение между аудиоблоками.
struct StreamingResampler {
    input_rate: u32,           // Частота входа в образцах за секунду.
    source_index: u64,         // Индекс следующего входного образца.
    next_output_position: f64, // Позиция следующего образца в исходном сигнале.
    previous: Option<f32>,     // Последний образец предыдущего блока.
}

impl StreamingResampler {
    /// Создаёт преобразователь с частотой, которую ожидает модель.
    fn new(input_rate: u32) -> Self {
        Self {
            input_rate,
            source_index: 0,
            next_output_position: 0.,
            previous: None,
        }
    }

    /// Пересчитывает блок с линейной интерполяцией через границы блоков.
    fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if self.input_rate == SAMPLE_RATE {
            self.source_index = self.source_index.saturating_add(input.len() as u64);
            return input.to_vec();
        }

        let mut output =
            Vec::with_capacity(input.len() * SAMPLE_RATE as usize / self.input_rate as usize + 2);
        let stride = self.input_rate as f64 / SAMPLE_RATE as f64;
        for &sample in input {
            let current_position = self.source_index as f64;
            if let Some(previous) = self.previous {
                let previous_position = current_position - 1.;
                while self.next_output_position <= current_position {
                    let fraction = (self.next_output_position - previous_position).clamp(0., 1.);
                    output.push(previous + (sample - previous) * fraction as f32);
                    self.next_output_position += stride;
                }
            } else {
                output.push(sample);
                self.next_output_position = stride;
            }
            self.previous = Some(sample);
            self.source_index = self.source_index.saturating_add(1);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Преобразователь даёт одинаковый результат для цельного и разбитого блока.
    #[test]
    fn resampler_keeps_phase_across_input_blocks() {
        let input: Vec<f32> = (0..48).map(|value| value as f32 / 48.).collect();
        let expected = StreamingResampler::new(48_000).push(&input);

        let mut split = StreamingResampler::new(48_000);
        let mut actual = split.push(&input[..17]);
        actual.extend(split.push(&input[17..]));
        assert_eq!(actual, expected);
        assert_eq!(actual.len(), 16);
    }

    /// Последовательные чтения получают только новые образцы и сообщают потерю старых.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    fn ring_snapshot_since_reads_only_new_audio_and_detects_loss() {
        let mut ring = AudioRing::new(SAMPLE_RATE);
        ring.capacity = 4;
        ring.push_mono(&[1., 2., 3.]);
        let first = ring.snapshot_since(0).expect("начало записи есть в буфере");
        assert_eq!(first.samples, [1., 2., 3.]);

        ring.push_mono(&[4., 5., 6.]);
        let next = ring
            .snapshot_since(3)
            .expect("непрочитанный хвост сохранился");
        assert_eq!(next.start_sample, 3);
        assert_eq!(next.samples, [4., 5., 6.]);
        assert!(
            ring.snapshot_since(6)
                .expect("позиция на конце буфера")
                .samples
                .is_empty()
        );
        assert_eq!(ring.snapshot_since(1).err(), Some(2));
    }

    /// По мере записи можно вытеснить больше минуты старого звука без потерь новых блоков.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    fn ring_streaming_cursor_continues_after_capacity_wraps() {
        let mut ring = AudioRing::new(SAMPLE_RATE);
        let mut cursor = 0;
        for second in 0..AUDIO_BUFFER_SECONDS + 5 {
            let block = vec![second as f32; SAMPLE_RATE as usize];
            ring.push_mono(&block);
            let window = ring
                .snapshot_since(cursor)
                .expect("вытеснен только уже обработанный звук");
            assert_eq!(window.start_sample, cursor);
            assert_eq!(window.samples, block);
            cursor += window.samples.len() as u64;
        }
        assert_eq!(ring.start_sample(), u64::from(SAMPLE_RATE) * 5);
        assert!(ring.snapshot_since(cursor).unwrap().samples.is_empty());
    }

    /// Буфер удаляет старые образцы и сохраняет индекс начала оставшегося окна.
    #[test]
    fn ring_snapshot_reports_absolute_start_after_trim() {
        let mut ring = AudioRing::new(SAMPLE_RATE);
        ring.capacity = 4;
        ring.push_mono(&[1., 2., 3.]);
        ring.push_mono(&[4., 5., 6.]);

        let window = ring.snapshot(3);
        assert_eq!(window.start_sample, 3);
        assert_eq!(window.samples, vec![4., 5., 6.]);
        assert_eq!(ring.len(), 4);
    }
}
