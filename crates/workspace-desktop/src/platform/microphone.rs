//! Открывает системный микрофон и передаёт аудиоблоки локальному распознавателю.
//! Сначала описаны ошибки и данные, затем сессия захвата и преобразование форматов cpal.

use std::{
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use cpal::{
    Data, Device, ErrorKind, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use uuid::Uuid;
#[cfg(target_os = "macos")]
use {
    block2::RcBlock,
    objc2::{class, msg_send, runtime::Bool},
    objc2_foundation::NSString,
};

#[cfg(target_os = "macos")]
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

/// Причина, по которой приложение не смогло начать или продолжить запись.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MicrophoneError {
    NoInputDevice,     // Устройство записи не найдено.
    ReadInputConfig,   // Система не выдала настройки устройства.
    UnsupportedFormat, // Устройство вернуло неподдерживаемый формат звука.
    PermissionDenied,  // Система не разрешила приложению открыть микрофон.
    StreamFailed,      // Системный поток не запустился или завершился с ошибкой.
    DeviceUnavailable, // Устройство, с которого шла запись, стало недоступно.
    StreamInvalidated, // Система завершила действие текущих настроек аудиопотока.
    QueueFull,         // Очередь между микрофоном и сборщиком потеряла блок аудио.
    Cancelled,         // Пользователь остановил запись до готовности потока.
}

/// Один монофонический блок, полученный напрямую от системного микрофона.
pub(crate) struct AudioBlock {
    pub(crate) samples: Vec<f32>, // Образцы с исходной частотой устройства.
    pub(crate) rms_level: f32,    // Среднеквадратичный уровень блока от 0 до 1.
}

/// Держит системный поток открытым и позволяет рабочему потоку читать его блоки.
pub(crate) struct MicrophoneSession {
    stopper: Option<JoinHandle<()>>, // Поток владеет cpal и закрывает его после сигнала остановки.
    capture_enabled: Arc<AtomicBool>, // Общий сигнал немедленно блокирует callback и останавливает cpal.
    pub(crate) sample_rate: u32,      // Частота образцов в секунду, заданная устройством.
    audio: Option<Receiver<AudioBlock>>, // Буферизованные блоки для распознавателя.
    errors: Option<Receiver<MicrophoneError>>, // Ошибки, пришедшие из системного callback.
}

impl MicrophoneSession {
    /// Запускает стандартный вход на рабочем потоке и при необходимости запрашивает доступ у macOS.
    pub(crate) fn start(
        session_id: Uuid,
        session_started: Instant,
        capture_enabled: Arc<AtomicBool>,
    ) -> Result<Self, MicrophoneError> {
        if !capture_enabled.load(Ordering::Acquire) {
            return Err(MicrophoneError::Cancelled);
        }
        #[cfg(target_os = "macos")]
        {
            let permission_started = Instant::now();
            log::info!(
                "dictation session={session_id} state=permission_check_started elapsed_ms={}",
                session_started.elapsed().as_millis()
            );
            let permission_result = ensure_microphone_permission(&capture_enabled);
            log::info!(
                "dictation session={session_id} state=permission_result result={permission_result:?} elapsed_ms={} permission_ms={}",
                session_started.elapsed().as_millis(),
                permission_started.elapsed().as_millis()
            );
            permission_result?;
            if !capture_enabled.load(Ordering::Acquire) {
                return Err(MicrophoneError::Cancelled);
            }
        }
        let device = cpal::default_host()
            .default_input_device()
            .ok_or(MicrophoneError::NoInputDevice)?;
        let supported = device
            .default_input_config()
            .map_err(|error| capture_error(error, MicrophoneError::ReadInputConfig))?;
        let sample_format = supported.sample_format();
        let config = supported.config();
        let channels = usize::from(config.channels.max(1));
        let sample_rate = config.sample_rate;
        let (audio_tx, audio) = mpsc::sync_channel(64);
        let (error_tx, errors) = mpsc::sync_channel(2);
        let notices = Arc::new(CaptureNotices::default());

        let stream_started = Instant::now();
        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::F64 => build_stream::<f64>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::I8 => build_stream::<i8>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::I16 => build_stream::<i16>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::I24 => build_stream::<cpal::I24>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::I32 => build_stream::<i32>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::I64 => build_stream::<i64>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::U8 => build_stream::<u8>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::U16 => build_stream::<u16>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::U24 => build_stream::<cpal::U24>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::U32 => build_stream::<u32>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            SampleFormat::U64 => build_stream::<u64>(
                &device,
                config,
                channels,
                audio_tx,
                error_tx.clone(),
                &notices,
                capture_enabled.clone(),
            ),
            _ => return Err(MicrophoneError::UnsupportedFormat),
        }
        .map_err(|error| capture_error(error, MicrophoneError::StreamFailed))?;
        log::info!(
            "dictation session={session_id} state=cpal_stream_built elapsed_ms={} build_ms={} sample_rate_hz={sample_rate} channels={channels} sample_format={sample_format:?}",
            session_started.elapsed().as_millis(),
            stream_started.elapsed().as_millis()
        );
        if !capture_enabled.load(Ordering::Acquire) {
            return Err(MicrophoneError::Cancelled);
        }
        let play_started = Instant::now();
        stream
            .play()
            .map_err(|error| capture_error(error, MicrophoneError::StreamFailed))?;
        log::info!(
            "dictation session={session_id} state=cpal_stream_playing elapsed_ms={} play_ms={}",
            session_started.elapsed().as_millis(),
            play_started.elapsed().as_millis()
        );
        let stopper = thread::Builder::new()
            .name("workspace-dictation-mic-owner".to_owned())
            .spawn({
                let capture_enabled = capture_enabled.clone();
                move || {
                    while capture_enabled.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(5));
                    }
                    drop(stream);
                    notices.log(session_id, session_started);
                }
            })
            .map_err(|_| MicrophoneError::StreamFailed)?;

        Ok(Self {
            stopper: Some(stopper),
            capture_enabled,
            sample_rate,
            audio: Some(audio),
            errors: Some(errors),
        })
    }

    /// Передаёт очередь аудиоблоков отдельному потоку распознавания.
    pub(crate) fn take_audio(&mut self) -> Receiver<AudioBlock> {
        self.audio
            .take()
            .expect("очередь микрофона забирается один раз")
    }

    /// Передаёт очередь системных ошибок рабочему потоку распознавания.
    pub(crate) fn take_errors(&mut self) -> Receiver<MicrophoneError> {
        self.errors
            .take()
            .expect("очередь ошибок забирается один раз")
    }

    /// Закрывает системный поток; аудиоканал после этого опустеет и закроется.
    pub(crate) fn stop(&mut self) {
        self.capture_enabled.store(false, Ordering::Release);
        if let Some(stopper) = self.stopper.take() {
            let _ = stopper.join();
        }
    }
}

impl Drop for MicrophoneSession {
    /// Гарантирует отключение системного потока даже при ошибке создания collector.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Отделяет системный запрет записи от прочих ошибок устройства.
fn capture_error(error: cpal::Error, fallback: MicrophoneError) -> MicrophoneError {
    if error.kind() == cpal::ErrorKind::PermissionDenied {
        MicrophoneError::PermissionDenied
    } else {
        fallback
    }
}

/// Проверяет право на запись и при первом запуске запрашивает его у macOS.
#[cfg(target_os = "macos")]
fn ensure_microphone_permission(capture_enabled: &AtomicBool) -> Result<(), MicrophoneError> {
    let media_type = NSString::from_str("soun");
    // AVMediaTypeAudio в AVFoundation имеет строковое значение `soun`.
    let status: isize = unsafe {
        msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: &*media_type]
    };
    match authorization_status(status)? {
        PermissionStatus::Granted => Ok(()),
        PermissionStatus::Denied => Err(MicrophoneError::PermissionDenied),
        PermissionStatus::NotDetermined => {
            request_microphone_permission(&media_type, capture_enabled)
        }
    }
}

/// Распознаёт опубликованный macOS код разрешения, не смешивая его с ошибкой устройства.
#[cfg(target_os = "macos")]
fn authorization_status(status: isize) -> Result<PermissionStatus, MicrophoneError> {
    match status {
        0 => Ok(PermissionStatus::NotDetermined),
        1 | 2 => Ok(PermissionStatus::Denied),
        3 => Ok(PermissionStatus::Granted),
        _ => Err(MicrophoneError::ReadInputConfig),
    }
}

/// Ждёт ответ системного диалога только на рабочем потоке и с ограничением по времени.
#[cfg(target_os = "macos")]
fn request_microphone_permission(
    media_type: &NSString,
    capture_enabled: &AtomicBool,
) -> Result<(), MicrophoneError> {
    let (sender, receiver) = mpsc::channel();
    let completion = RcBlock::new(move |granted: Bool| {
        let _ = sender.send(granted.as_bool());
    });
    let _: () = unsafe {
        msg_send![class!(AVCaptureDevice), requestAccessForMediaType: media_type completionHandler: &*completion]
    };
    let started = Instant::now();
    loop {
        if !capture_enabled.load(Ordering::Acquire) {
            return Err(MicrophoneError::Cancelled);
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(true) => return Ok(()),
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(MicrophoneError::PermissionDenied);
            }
            Err(mpsc::RecvTimeoutError::Timeout) if started.elapsed() < Duration::from_secs(30) => {
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(MicrophoneError::PermissionDenied);
            }
        }
    }
}

/// Возможное состояние доступа к микрофону по ответу AVFoundation.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PermissionStatus {
    NotDetermined, // Система ещё не спрашивала пользователя.
    Denied,        // Доступ запрещён политикой или пользователем.
    Granted,       // Доступ уже разрешён.
}

/// Собирает системные предупреждения, при которых аудиопоток продолжает работать.
#[derive(Default)]
struct CaptureNotices {
    xruns: AtomicU32,           // Число разрывов между соседними пакетами.
    denied_priority: AtomicU32, // Число отказов в повышении приоритета потока.
    route_changes: AtomicU32,   // Число автоматических переключений аудиовыхода или входа.
}

impl CaptureNotices {
    /// Записывает счётчики после закрытия аудио, вне системного callback.
    fn log(&self, session_id: Uuid, session_started: Instant) {
        let xruns = self.xruns.load(Ordering::Relaxed);
        let denied_priority = self.denied_priority.load(Ordering::Relaxed);
        let route_changes = self.route_changes.load(Ordering::Relaxed);
        if xruns != 0 || denied_priority != 0 || route_changes != 0 {
            log::info!(
                "dictation session={session_id} state=cpal_stream_notices elapsed_ms={} xruns={xruns} denied_priority={denied_priority} route_changes={route_changes}",
                session_started.elapsed().as_millis(),
            );
        }
    }
}

/// Сохраняет системное предупреждение или передаёт ошибку, после которой нужна новая запись.
fn report_stream_error(
    kind: ErrorKind,
    errors: &SyncSender<MicrophoneError>,
    notices: &CaptureNotices,
) {
    let terminal = match kind {
        // WASAPI передаёт текущий пакет и после сообщения о разрыве в аудио.
        ErrorKind::Xrun => {
            notices.xruns.fetch_add(1, Ordering::Relaxed);
            return;
        }
        ErrorKind::RealtimeDenied => {
            notices.denied_priority.fetch_add(1, Ordering::Relaxed);
            return;
        }
        ErrorKind::DeviceChanged => {
            notices.route_changes.fetch_add(1, Ordering::Relaxed);
            return;
        }
        ErrorKind::PermissionDenied => MicrophoneError::PermissionDenied,
        ErrorKind::DeviceNotAvailable => MicrophoneError::DeviceUnavailable,
        ErrorKind::StreamInvalidated => MicrophoneError::StreamInvalidated,
        _ => MicrophoneError::StreamFailed,
    };
    let _ = errors.try_send(terminal);
}

/// Кладёт блок без ожидания. Закрытая очередь при завершении записи ошибки не создаёт.
fn forward_audio_block(
    audio: &SyncSender<AudioBlock>,
    errors: &SyncSender<MicrophoneError>,
    block: AudioBlock,
) {
    if matches!(audio.try_send(block), Err(TrySendError::Full(_))) {
        let _ = errors.try_send(MicrophoneError::QueueFull);
    }
}

/// Создаёт callback выбранного системного формата и не ждёт распознавания.
fn build_stream<T>(
    device: &Device,
    config: StreamConfig,
    channels: usize,
    audio: SyncSender<AudioBlock>,
    errors: SyncSender<MicrophoneError>,
    notices: &Arc<CaptureNotices>,
    capture_enabled: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error>
where
    T: Sample + SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    let format = T::FORMAT;
    let data_errors = errors.clone();
    let notices = Arc::clone(notices);
    device.build_input_stream_raw(
        config,
        format,
        move |data: &Data, _| {
            if !capture_enabled.load(Ordering::Acquire) {
                return;
            }
            let Some(input) = data.as_slice::<T>() else {
                let _ = data_errors.try_send(MicrophoneError::UnsupportedFormat);
                return;
            };
            let samples = downmix(input, channels);
            let rms_level = rms_level(&samples);
            forward_audio_block(&audio, &data_errors, AudioBlock { samples, rms_level });
        },
        move |error| report_stream_error(error.kind(), &errors, &notices),
        None,
    )
}

/// Сводит чередующиеся каналы в один float-образец на каждый кадр.
fn downmix<T>(input: &[T], channels: usize) -> Vec<f32>
where
    T: Sample,
    f32: cpal::FromSample<T>,
{
    input
        .chunks_exact(channels.max(1))
        .map(|frame| {
            let sum: f32 = frame.iter().map(|sample| sample.to_sample::<f32>()).sum();
            sum / frame.len().max(1) as f32
        })
        .collect()
}

/// Считает RMS блока и ограничивает значение диапазоном от нуля до единицы.
fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.;
    }
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32)
        .sqrt()
        .clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Стереофреймы становятся средним значением двух каналов.
    #[test]
    fn downmix_averages_interleaved_channels() {
        assert_eq!(downmix(&[0.5_f32, -0.5, 0.25, 0.75], 2), vec![0., 0.5]);
    }

    /// RMS тихого и громкого блоков остаётся в нормированном диапазоне.
    #[test]
    fn rms_level_is_normalized() {
        assert_eq!(rms_level(&[]), 0.);
        assert_eq!(rms_level(&[0.5, -0.5]), 0.5);
        assert_eq!(rms_level(&[2.]), 1.);
    }

    /// Сохраняет отказ в доступе, когда его возвращает аудиодрайвер.
    #[test]
    fn capture_error_keeps_permission_denied() {
        let fallback = MicrophoneError::StreamFailed;
        assert_eq!(
            capture_error(
                cpal::Error::new(cpal::ErrorKind::PermissionDenied),
                fallback
            ),
            MicrophoneError::PermissionDenied
        );
        assert_eq!(
            capture_error(cpal::Error::new(cpal::ErrorKind::DeviceBusy), fallback),
            fallback
        );
    }

    /// После уведомления WASAPI следующий блок поступает, а отключение останавливает запись.
    #[test]
    fn stream_errors_distinguish_recoverable_notices_from_disconnection() {
        let (errors_tx, errors_rx) = mpsc::sync_channel(2);
        let (audio_tx, audio_rx) = mpsc::sync_channel(1);
        let notices = CaptureNotices::default();

        for kind in [
            ErrorKind::Xrun,
            ErrorKind::RealtimeDenied,
            ErrorKind::DeviceChanged,
        ] {
            report_stream_error(kind, &errors_tx, &notices);
        }
        forward_audio_block(
            &audio_tx,
            &errors_tx,
            AudioBlock {
                samples: vec![0.4],
                rms_level: 0.4,
            },
        );
        assert_eq!(audio_rx.try_recv().unwrap().samples, [0.4]);
        assert_eq!(errors_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(notices.xruns.load(Ordering::Relaxed), 1);
        assert_eq!(notices.denied_priority.load(Ordering::Relaxed), 1);
        assert_eq!(notices.route_changes.load(Ordering::Relaxed), 1);

        report_stream_error(ErrorKind::DeviceNotAvailable, &errors_tx, &notices);
        assert_eq!(errors_rx.try_recv(), Ok(MicrophoneError::DeviceUnavailable));
        report_stream_error(ErrorKind::StreamInvalidated, &errors_tx, &notices);
        assert_eq!(errors_rx.try_recv(), Ok(MicrophoneError::StreamInvalidated));
    }

    /// Отдельно сообщает потерю блока при заполнении очереди, но не при её закрытии.
    #[test]
    fn audio_queue_full_has_distinct_error_and_closed_queue_is_silent() {
        let (errors_tx, errors_rx) = mpsc::sync_channel(2);
        let (audio_tx, audio_rx) = mpsc::sync_channel(1);
        let block = || AudioBlock {
            samples: vec![0.5],
            rms_level: 0.5,
        };

        forward_audio_block(&audio_tx, &errors_tx, block());
        forward_audio_block(&audio_tx, &errors_tx, block());
        assert_eq!(errors_rx.try_recv(), Ok(MicrophoneError::QueueFull));
        assert_eq!(audio_rx.try_recv().unwrap().samples, [0.5]);

        drop(audio_rx);
        forward_audio_block(&audio_tx, &errors_tx, block());
        assert_eq!(errors_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    /// Явный отказ отделяется от неизвестного ответа системы и ошибки устройства.
    #[cfg(target_os = "macos")]
    #[test]
    fn authorization_status_maps_denial_separately() {
        assert_eq!(authorization_status(0), Ok(PermissionStatus::NotDetermined));
        assert_eq!(authorization_status(2), Ok(PermissionStatus::Denied));
        assert_eq!(authorization_status(3), Ok(PermissionStatus::Granted));
        assert_eq!(
            authorization_status(4),
            Err(MicrophoneError::ReadInputConfig)
        );
    }
}

/// Определяет доступность штатной диктовки для текущей системы.
pub(crate) fn supports_dictation() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};

        // В обеих архитектурах поставляемая dylib собрана для macOS 13.3.
        let minimum = NSOperatingSystemVersion {
            majorVersion: 13,
            minorVersion: 3,
            patchVersion: 0,
        };
        // NSProcessInfo доступен из любого потока и не требует разрешений.
        unsafe { NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(minimum) }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
