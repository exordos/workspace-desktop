//! Распознаёт речь потоковой моделью GigaAM v4.
//! Сначала загружает графы ONNX из пакета, затем обрабатывает новые блоки аудио и собирает текст.

use std::{
    env,
    error::Error,
    f64::consts::TAU,
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use ort::{
    environment::Environment,
    session::{RunOptions, Session, SessionInputValue},
    value::{DynValue, Tensor, TensorRef},
};
use rustfft::{Fft, FftPlanner, num_complex::Complex};

type EngineResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const SAMPLE_RATE: usize = 16_000;
const FFT_SIZE: usize = 320;
const HOP: usize = 160;
const MEL_BINS: usize = 64;
const MEL_CONTEXT: usize = 32; // В одном шаге 32 фрагмента по 10 мс.
const ENCODER_CONTEXT: i64 = 8; // После уменьшения частоты у энкодера 8 фрагментов по 40 мс.
const ENCODER_CHANNELS: usize = 768;
const PREDICTOR_CHANNELS: usize = 320;
const VOCABULARY_SIZE: usize = 1_024;
const MAX_TOKENS_PER_FRAME: usize = 10;

/// Даёт UI прервать ONNX-вызов одной записи, не блокируя общие графы модели.
#[derive(Default)]
pub(super) struct InferenceCancellation {
    options: Mutex<Option<Arc<RunOptions>>>, // Настройки всех вызовов только этой записи.
}

impl InferenceCancellation {
    /// Готовит настройки после загрузки ONNX Runtime и проверяет гонку с отменой.
    pub(super) fn prepare(&self, cancelled: &AtomicBool) -> EngineResult<Arc<RunOptions>> {
        let options = Arc::new(RunOptions::new()?);
        let mut current = self
            .options
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if cancelled.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        *current = Some(options.clone());
        Ok(options)
    }

    /// Прерывает текущий граф и запрещает дальнейшие вызовы с этими настройками.
    pub(super) fn terminate(&self) {
        let options = self
            .options
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(options) = options
            && let Err(error) = options.terminate()
        {
            tracing::warn!(event = "dictation_inference_terminate_failed", reason = %error);
        }
    }
}

/// Загруженные графы, словарь и параметры подготовки аудио, общие для всех записей.
pub(super) struct GigaAmModel {
    graphs: Mutex<Graphs>, // ONNX Runtime принимает изменяемую сессию на время одного прохода.
    feature_plan: FeaturePlan, // Окно и фильтры для всех аудиоблоков этой модели.
    pieces: Vec<String>,   // Части слов по номеру токена, без специального токена паузы.
}

impl GigaAmModel {
    /// Загружает один раз все графы из пакета, уже проверенного хранилищем модели.
    pub(super) fn load(path: &Path) -> EngineResult<Self> {
        let environment = initialize_runtime()?;
        let mut archive = tar::Archive::new(File::open(path)?);
        let mut entries = archive.entries()?;
        let frontend = load_graph(&environment, &mut entries, "frontend.onnx", 3_228_802, 1)?;
        let encoder = load_graph(&environment, &mut entries, "step.onnx", 240_140_760, 4)?;
        let predictor = load_graph(&environment, &mut entries, "decoder.onnx", 4_599_970, 1)?;
        let joiner = load_graph(&environment, &mut entries, "joint.onnx", 2_712_938, 1)?;
        let pieces = String::from_utf8(read_asset(&mut entries, "pieces.txt", 5_961)?)?;
        let pieces: Vec<_> = pieces.lines().map(str::to_owned).collect();
        if pieces.len() != VOCABULARY_SIZE || entries.next().is_some() {
            return Err(invalid_model("неожиданный словарь или лишний файл в пакете").into());
        }

        Ok(Self {
            graphs: Mutex::new(Graphs {
                frontend,
                encoder,
                predictor,
                joiner,
            }),
            feature_plan: FeaturePlan::new(),
            pieces,
        })
    }

    /// Начинает новую запись с пустым состоянием распознавания поверх загруженных графов.
    pub(super) fn start(self: &Arc<Self>, options: Arc<RunOptions>) -> EngineResult<GigaAmStream> {
        let mut graphs = self
            .graphs
            .lock()
            .map_err(|_| io::Error::other("не удалось открыть сессию ONNX Runtime"))?;
        let hidden = Tensor::from_array((
            [1, 1, PREDICTOR_CHANNELS],
            vec![0.0_f32; PREDICTOR_CHANNELS],
        ))?
        .into_dyn();
        let prediction = Prediction::run(
            &mut graphs.predictor,
            VOCABULARY_SIZE,
            &hidden,
            &hidden,
            &options,
        )?;
        Ok(GigaAmStream {
            options,
            model: self.clone(),
            frontend_state: zero_state(&graphs.frontend, 2)?,
            encoder_state: zero_state(&graphs.encoder, 5)?,
            position: integer(0)?.into_dyn(),
            cache_valid: integer(0)?.into_dyn(),
            prediction,
            wave: Vec::with_capacity(FFT_SIZE),
            fft_buffer: vec![Complex::default(); FFT_SIZE],
            fft_scratch: vec![Complex::default(); self.feature_plan.fft.get_inplace_scratch_len()],
            features: [[0.0; MEL_CONTEXT]; MEL_BINS],
            feature_count: 0,
            text: String::new(),
        })
    }
}

/// Состояние одной записи, которое продолжает распознавание со следующего аудиоблока.
pub(super) struct GigaAmStream {
    options: Arc<RunOptions>,       // Флаг прерывания графов текущей записи.
    model: Arc<GigaAmModel>,        // Удерживает графы в памяти до завершения записи.
    frontend_state: Vec<DynValue>,  // Буферы входной свёртки, возвращённые последним проходом.
    encoder_state: Vec<DynValue>,   // История внимания и свёртки для следующего шага энкодера.
    position: DynValue,             // Позиция энкодера в фрагментах по 40 мс.
    cache_valid: DynValue,          // Длина заполненной истории энкодера в тех же фрагментах.
    prediction: Prediction, // Последний языковой прогноз и состояние после распознанных токенов.
    wave: Vec<f32>,         // Остаток моноаудио 16 кГц, меньше одного окна преобразования.
    fft_buffer: Vec<Complex<f32>>, // Вход и выход преобразования одного аудиоокна.
    fft_scratch: Vec<Complex<f32>>, // Рабочая память преобразования, переиспользуемая на каждом кадре.
    features: [[f32; MEL_CONTEXT]; MEL_BINS], // Спектрограммы текущего шага, по полосам частот.
    feature_count: usize,           // Число заполненных кадров спектрограммы.
    text: String,                   // Полная текущая версия текста с начала записи.
}

impl GigaAmStream {
    /// Добавляет только новые отсчёты и возвращает весь текст, распознанный к этому моменту.
    pub(super) fn push(&mut self, mut samples: &[f32]) -> EngineResult<&str> {
        while !samples.is_empty() {
            let count = (FFT_SIZE - self.wave.len()).min(samples.len());
            let (next, rest) = samples.split_at(count);
            self.wave.extend_from_slice(next);
            samples = rest;

            if self.wave.len() == FFT_SIZE {
                self.add_feature();
                // Окна перекрываются на 10 мс. Сохраняем перекрытие даже между вызовами push.
                self.wave.copy_within(HOP.., 0);
                self.wave.truncate(FFT_SIZE - HOP);
                if self.feature_count == MEL_CONTEXT {
                    self.decode_features()?;
                }
            }
        }
        Ok(self.text.trim())
    }

    /// Распознаёт готовый хвост спектрограммы и возвращает итоговый текст записи.
    pub(super) fn finish(&mut self) -> EngineResult<&str> {
        if self.feature_count > 0 {
            self.decode_features()?;
        }
        Ok(self.text.trim())
    }

    /// Превращает 20 мс звука в один кадр из 64 логарифмических частотных полос.
    fn add_feature(&mut self) {
        let plan = &self.model.feature_plan;
        for ((bin, sample), weight) in self.fft_buffer.iter_mut().zip(&self.wave).zip(&plan.hann) {
            *bin = Complex::from(sample * weight);
        }
        plan.fft
            .process_with_scratch(&mut self.fft_buffer, &mut self.fft_scratch);
        for (band, filter) in self.features.iter_mut().zip(&plan.filters) {
            let power: f32 = self.fft_buffer[filter.start..]
                .iter()
                .zip(&filter.weights)
                .map(|(bin, weight)| bin.norm_sqr() * weight)
                .sum();
            band[self.feature_count] = power.clamp(1.0e-9, 1.0e9).ln();
        }
        self.feature_count += 1;
    }

    /// Пропускает один шаг через энкодер, переносит состояние и дополняет текст записи.
    fn decode_features(&mut self) -> EngineResult<()> {
        let model = self.model.clone();
        let mut graphs = model
            .graphs
            .lock()
            .map_err(|_| io::Error::other("не удалось открыть сессию ONNX Runtime"))?;

        let (pre_encoded, lengths, frontend_state) = {
            let features = TensorRef::from_array_view((
                [1, MEL_BINS, MEL_CONTEXT],
                self.features.as_flattened(),
            ))?;
            let mut inputs = Vec::from(ort::inputs![features, integer(self.feature_count as i64)?]);
            inputs.extend(self.frontend_state.iter().map(SessionInputValue::from));
            let mut outputs = graphs
                .frontend
                .run_with_options(inputs.as_slice(), &self.options)?
                .into_iter();
            let pre_encoded = next_output(&mut outputs)?;
            let lengths = next_output(&mut outputs)?;
            let state = outputs.map(|(_, value)| value).collect();
            (pre_encoded, lengths, state)
        };

        let mut inputs = Vec::from(ort::inputs![
            pre_encoded,
            lengths,
            integer(ENCODER_CONTEXT)?,
            &self.position,
            &self.cache_valid
        ]);
        inputs.extend(self.encoder_state.iter().map(SessionInputValue::from));
        let mut outputs = graphs
            .encoder
            .run_with_options(inputs.as_slice(), &self.options)?
            .into_iter();
        let encoded = next_output(&mut outputs)?;
        let valid = next_output(&mut outputs)?;
        let position = next_output(&mut outputs)?;
        let cache_valid = next_output(&mut outputs)?;
        let encoder_state = outputs.map(|(_, value)| value).collect();
        drop(inputs);

        self.frontend_state = frontend_state;
        self.encoder_state = encoder_state;
        self.position = position;
        self.cache_valid = cache_valid;
        self.features = [[0.0; MEL_CONTEXT]; MEL_BINS];
        self.feature_count = 0;

        let frames = valid.try_extract_tensor::<i64>()?.1;
        let (shape, encoded) = encoded.try_extract_tensor::<f32>()?;
        let frame_stride = shape.get(2).copied().unwrap_or_default();
        if frames.len() != 1
            || **shape != [1, ENCODER_CHANNELS as i64, frame_stride]
            || !(0..=frame_stride).contains(&frames[0])
        {
            return Err(invalid_model("неожиданный размер ответа энкодера").into());
        }

        // Декодер читает кадры по одному, а энкодер хранит весь блок по каналам.
        let mut frame = [0.0; ENCODER_CHANNELS];
        for index in 0..frames[0] as usize {
            for (value, channel) in frame
                .iter_mut()
                .zip(encoded.chunks_exact(frame_stride as usize))
            {
                *value = channel[index];
            }
            self.decode_frame(&model.pieces, &mut graphs, &frame)?;
        }
        Ok(())
    }

    /// Выбирает токены одного кадра, пока модель не попросит перейти к следующему кадру.
    fn decode_frame(
        &mut self,
        pieces: &[String],
        graphs: &mut Graphs,
        frame: &[f32; ENCODER_CHANNELS],
    ) -> EngineResult<()> {
        let frame = TensorRef::from_array_view(([1, ENCODER_CHANNELS, 1], frame.as_slice()))?;
        for _ in 0..MAX_TOKENS_PER_FRAME {
            let token = {
                // Меняем порядок осей прогноза с одного шага по каналам на каналы одного шага.
                let prediction = self.prediction.embedding.try_extract_tensor::<f32>()?.1;
                let prediction =
                    TensorRef::from_array_view(([1, PREDICTOR_CHANNELS, 1], prediction))?;
                let mut outputs = graphs
                    .joiner
                    .run_with_options(ort::inputs![&*frame, prediction], &self.options)?
                    .into_iter();
                let logits = next_output(&mut outputs)?;
                let scores = logits.try_extract_tensor::<f32>()?.1;
                if scores.len() != pieces.len() + 1 {
                    return Err(invalid_model("неожиданный размер ответа декодера").into());
                }
                best_token(scores)
            };
            let Some(piece) = pieces.get(token) else {
                // Токен сразу после словаря означает паузу в текущем кадре.
                break;
            };
            self.text.extend(
                piece
                    .chars()
                    .map(|symbol| if symbol == '▁' { ' ' } else { symbol }),
            );
            self.prediction = Prediction::run(
                &mut graphs.predictor,
                token,
                &self.prediction.hidden,
                &self.prediction.cell,
                &self.options,
            )?;
        }
        Ok(())
    }
}

/// Четыре графа потоковой модели, доступные через ONNX Runtime.
struct Graphs {
    frontend: Session,  // Уменьшает частоту входной спектрограммы.
    encoder: Session,   // Выделяет признаки речи с учётом прошлых аудиоблоков.
    predictor: Session, // Предсказывает продолжение по прошлым токенам.
    joiner: Session,    // Объединяет признаки речи и языковой прогноз.
}

/// Выход предсказателя и состояние его двух внутренних буферов.
struct Prediction {
    embedding: DynValue, // Вектор, который объединяется с очередным кадром речи.
    hidden: DynValue,    // Скрытое состояние рекуррентной сети.
    cell: DynValue,      // Долгая память рекуррентной сети.
}

impl Prediction {
    /// Вычисляет следующий языковой прогноз по новому токену и предыдущему состоянию.
    fn run(
        graph: &mut Session,
        label: usize,
        hidden: &DynValue,
        cell: &DynValue,
        options: &RunOptions,
    ) -> EngineResult<Self> {
        let label = Tensor::from_array(([1, 1], vec![label as i64]))?;
        let mut outputs = graph
            .run_with_options(ort::inputs![label, hidden, cell], options)?
            .into_iter();
        Ok(Self {
            embedding: next_output(&mut outputs)?,
            hidden: next_output(&mut outputs)?,
            cell: next_output(&mut outputs)?,
        })
    }
}

/// Окно и фильтры преобразования, заданные конфигурацией GigaAM v4.
struct FeaturePlan {
    fft: Arc<dyn Fft<f32>>,         // Преобразование Фурье для 320 отсчётов.
    hann: [f32; FFT_SIZE],          // Периодическое окно Ханна для ослабления краёв кадра.
    filters: [MelFilter; MEL_BINS], // Полосы частот по шкале HTK mel.
}

/// Один треугольный фильтр с коэффициентами только для нужных частот.
struct MelFilter {
    start: usize,      // Номер первого используемого элемента преобразования Фурье.
    weights: Vec<f32>, // Вес каждого следующего элемента, пока он лежит внутри полосы.
}

impl FeaturePlan {
    /// Готовит периодическое окно и 64 фильтра от нуля до 8 кГц.
    fn new() -> Self {
        let bin_hz = SAMPLE_RATE as f64 / FFT_SIZE as f64;
        let max_mel = (1.0 + SAMPLE_RATE as f64 / 2.0 / 700.0).log10();
        let hz_at = |index: usize| {
            700.0 * (10.0_f64.powf(max_mel * index as f64 / (MEL_BINS + 1) as f64) - 1.0)
        };
        let filters = std::array::from_fn(|index| {
            let low = hz_at(index);
            let peak = hz_at(index + 1);
            let high = hz_at(index + 2);
            let start = (low / bin_hz).ceil() as usize;
            let end = ((high / bin_hz).floor() as usize).min(FFT_SIZE / 2);
            let weights = (start..=end)
                .map(|bin| {
                    let hz = bin as f64 * bin_hz;
                    ((hz - low) / (peak - low))
                        .min((high - hz) / (high - peak))
                        .max(0.0) as f32
                })
                .collect();
            MelFilter { start, weights }
        });
        Self {
            fft: FftPlanner::new().plan_fft_forward(FFT_SIZE),
            hann: std::array::from_fn(|index| {
                (0.5 - 0.5 * (TAU * index as f64 / FFT_SIZE as f64).cos()) as f32
            }),
            filters,
        }
    }
}

/// Проверяет загрузку ONNX Runtime без модели и микрофона.
pub(super) fn check_runtime() -> io::Result<()> {
    initialize_runtime().map(|_| ()).map_err(io::Error::other)
}

/// Подключает библиотеку из поставки и отключает телеметрию ONNX Runtime.
fn initialize_runtime() -> EngineResult<Environment> {
    let executable = env::current_exe()?;
    let filename = format!(
        "{}onnxruntime{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    );
    let library = executable.with_file_name(&filename);
    #[cfg(target_os = "macos")]
    let library = match executable.parent() {
        Some(directory) if directory.ends_with("Contents/MacOS") => {
            directory.join("../Frameworks").join(filename)
        }
        // cargo dev запускает исполняемый файл без .app.
        _ => library,
    };
    #[cfg(test)]
    let library = env::var_os("WORKSPACE_GIGAAM_TEST_RUNTIME")
        .map(std::path::PathBuf::from)
        .unwrap_or(library);
    Ok(ort::init_from(library)?.with_telemetry(false).build()?)
}

/// Читает граф из проверенного пакета и освобождает исходные байты после загрузки в runtime.
fn load_graph(
    environment: &Environment,
    entries: &mut tar::Entries<'_, File>,
    name: &str,
    size: usize,
    threads: usize,
) -> EngineResult<Session> {
    let bytes = read_asset(entries, name, size)?;
    Ok(Session::builder(environment)?
        .with_intra_threads(threads)
        .map_err(|error| io::Error::other(error.message()))?
        .commit_from_memory(&bytes)?)
}

/// Читает ровно один файл известного размера. Пакет остаётся архивом, без распаковки на диск.
fn read_asset(
    entries: &mut tar::Entries<'_, File>,
    name: &str,
    size: usize,
) -> EngineResult<Vec<u8>> {
    let mut entry = entries
        .next()
        .ok_or_else(|| invalid_model("в пакете нет ожидаемого файла"))??;
    if entry.path_bytes() != name.as_bytes()
        || !entry.header().entry_type().is_file()
        || entry.size() != size as u64
    {
        return Err(invalid_model("неожиданное имя, тип или размер файла в пакете").into());
    }
    let mut bytes = vec![0; size];
    entry.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Создаёт нулевые буферы состояния с размерами из входов графа.
fn zero_state(graph: &Session, start: usize) -> EngineResult<Vec<DynValue>> {
    graph.inputs()[start..]
        .iter()
        .map(|input| {
            let shape = input
                .dtype()
                .tensor_shape()
                .ok_or_else(|| invalid_model("неожиданный тип состояния"))?;
            let size = shape
                .iter()
                .try_fold(1_usize, |count, &dim| {
                    usize::try_from(dim)
                        .ok()
                        .and_then(|dim| count.checked_mul(dim))
                })
                .ok_or_else(|| invalid_model("неожиданный размер состояния"))?;
            Ok(Tensor::from_array((shape.to_vec(), vec![0.0_f32; size]))?.into_dyn())
        })
        .collect()
}

/// Упаковывает целый параметр в тензор из одного элемента.
fn integer(value: i64) -> ort::Result<Tensor<i64>> {
    Tensor::from_array(([1], vec![value]))
}

/// Забирает очередной выход графа или сообщает, что он отсутствует.
fn next_output<'a>(
    outputs: &mut impl Iterator<Item = (&'a str, DynValue)>,
) -> EngineResult<DynValue> {
    outputs
        .next()
        .map(|(_, value)| value)
        .ok_or_else(|| invalid_model("в ответе графа нет ожидаемого значения").into())
}

/// Возвращает первый токен с наибольшей оценкой.
fn best_token(scores: &[f32]) -> usize {
    let mut best = 0;
    for index in 1..scores.len() {
        if scores[index] > scores[best] {
            best = index;
        }
    }
    best
}

/// Обозначает нарушение структуры пакета или контракта графа.
fn invalid_model(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сверяет промежуточный текст, финальный результат и пустой ответ новой сессии на тишине.
    #[test]
    #[ignore = "нужны проверенный пакет GigaAM, библиотека ONNX Runtime и PCM с тестовой фразой"]
    fn gigaam_transcribes_russian_pcm() -> EngineResult<()> {
        let path = env::var_os("WORKSPACE_GIGAAM_TEST_MODEL").ok_or("укажите пакет GigaAM")?;
        let pcm = env::var_os("WORKSPACE_DICTATION_TEST_PCM").ok_or("укажите русскоязычный PCM")?;
        let model = Arc::new(GigaAmModel::load(Path::new(&path))?);
        let pcm = std::fs::read(pcm)?;
        let (pcm_samples, remainder) = pcm.as_chunks::<2>();
        assert!(remainder.is_empty());
        let samples: Vec<_> = pcm_samples
            .iter()
            .map(|&bytes| f32::from(i16::from_le_bytes(bytes)) / 32768.0)
            .collect();

        let mut stream = model.start(Arc::new(RunOptions::new()?))?;
        let mut first = None;
        for (index, chunk) in samples.chunks(SAMPLE_RATE / 10).enumerate() {
            let text = stream.push(chunk)?;
            if first.is_none() && !text.is_empty() {
                first = Some((index + 1, text.to_owned()));
            }
        }
        let text = stream.finish()?;
        eprintln!("GigaAM: первый снимок {first:?}, итог: {text}");
        assert!(first.is_some());
        assert!(text.to_lowercase().contains("русского текста"));

        let cancellation = InferenceCancellation::default();
        let cancelled = AtomicBool::new(false);
        let mut interrupted = model.start(cancellation.prepare(&cancelled)?)?;
        cancelled.store(true, Ordering::Release);
        cancellation.terminate();
        assert!(interrupted.push(&samples).is_err());
        assert!(cancellation.prepare(&cancelled).is_err());

        let mut next = model.start(Arc::new(RunOptions::new()?))?;
        assert!(next.push(&vec![0.0; 2 * SAMPLE_RATE])?.is_empty());
        assert!(next.finish()?.is_empty());
        Ok(())
    }
}
