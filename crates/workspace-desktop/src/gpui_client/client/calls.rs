//! Удерживает комнату звонка в окне и закрывает её при выходе или смене входа.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

use gpui::{Context, Div, RenderImage, div, img, prelude::*};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use workspace_core::context::{OwnerContext, SessionGeneration};

use super::Client;
use crate::{
    gpui_client::{conversation::OpenWorkspaceCall, ui::Palette},
    livekit_media,
};

/// Действие с устройством текущей комнаты.
#[derive(Clone, Copy)]
enum DeviceAction {
    Microphone, // Переключить микрофон.
    Camera,     // Переключить камеру.
}

/// Представление комнаты и сигналы управления фоновым соединением.
pub(super) struct CallView {
    attempt: u64,                                      // Номер конкретной попытки входа.
    finished: bool,                // Соединение завершилось без команды пользователя.
    stopping: bool,                // Ожидаем освобождения устройств и выхода.
    owner: OwnerContext,           // Владелец входа.
    generation: SessionGeneration, // Поколение входа.
    meet: Uuid,                    // Комната текущего звонка.
    stop: watch::Sender<bool>,     // Закрывает соединение, в том числе во время входа.
    frames: watch::Receiver<Option<Arc<RenderImage>>>, // Последний удалённый кадр.
    controls: mpsc::Sender<DeviceAction>, // Команды включения устройств.
    devices: watch::Receiver<(bool, bool)>, // Фактическое состояние микрофона и камеры.
    pub(super) minimized: bool,    // Сохраняет соединение при возврате к истории.
    pending: Option<OpenWorkspaceCall>, // Вторая комната ждёт подтверждения.
    _updates: gpui::Task<()>,      // Будит окно при получении кадра.
}

impl Client {
    /// Открывает комнату или просит подтвердить замену текущего звонка.
    pub(super) fn request_workspace_call(
        &mut self,
        target: &OpenWorkspaceCall,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_allowed(cx)
            || !self
                .conversation
                .as_ref()
                .is_some_and(|view| view.read(cx).current_address() == &target.address)
        {
            return;
        }
        if self.call.as_ref().is_some_and(|call| call.finished) {
            self.call.take();
        }
        if let Some(call) = self.call.as_mut() {
            if call.stopping {
                call.pending = Some(OpenWorkspaceCall {
                    address: target.address.clone(),
                    message: target.message,
                    meet: target.meet,
                });
                cx.notify();
                return;
            }
            if !call.stopping
                && call.owner == target.address.route.owner
                && call.generation == target.address.generation
                && call.meet == target.meet
            {
                call.minimized = false;
            } else {
                call.pending = Some(OpenWorkspaceCall {
                    address: target.address.clone(),
                    message: target.message,
                    meet: target.meet,
                });
                call.minimized = false;
            }
            cx.notify();
            return;
        }
        self.start_workspace_call(target, cx);
    }

    /// Запускает соединение с проверенной комнатой в рабочем потоке.
    fn start_workspace_call(&mut self, target: &OpenWorkspaceCall, cx: &mut Context<Self>) {
        let Some(device) = self.runtime.call_device() else {
            return;
        };
        let address = target.address.clone();
        let Some(topic) = address.route.scope.topic_id else {
            return;
        };
        let meet = target.meet;
        let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let (done_tx, mut done) = tokio::sync::oneshot::channel::<()>();
        let (stop, stop_rx) = watch::channel(false);
        let (frames_tx, mut frames) = watch::channel(None);
        let (controls, mut commands) = mpsc::channel(8);
        let (devices_tx, mut devices) = watch::channel((false, false));
        let view_devices = devices.clone();
        let runtime = self.runtime.clone();
        let owner = address.route.owner.clone();
        let generation = address.generation;
        let view_frames = frames.clone();
        let updates = cx.spawn(async move |weak, cx| {
            let result = runtime.request(move |services| async move {
                // Задача владеет grant до закрытия комнаты и переживает сворачивание окна.
                tokio::spawn(async move {
                    // Закрытие канала означает завершение всех действий, включая ранний выход.
                    let _done = done_tx;
                    let auth = services.auth;
                    let messenger = services.messenger;
                    let valid = messenger.get_workspace_meet(&auth, &owner, generation, meet).await
                        .ok().flatten().is_some_and(|card| card.uuid == meet && card.topic_uuid == topic);
                    if !valid || *stop_rx.borrow() { return; }
                    let Ok(grant) = messenger.join_workspace_meet(&auth, &owner, generation, meet, device).await else { return; };
                    if !*stop_rx.borrow() {
                        let credentials = grant.with_access(|url, token| (url.to_string(), zeroize::Zeroizing::new(token.to_owned())));
                        let connection = livekit_media::connect(&credentials.0, &credentials.1).await;
                        drop(credentials);
                        if let Ok((room, mut events)) = connection {
                            'media: {
                            // ADM нужен для воспроизведения и после выключения микрофона.
                            let Ok(audio) = livekit::PlatformAudio::new() else {
                                let _ = room.close().await;
                                break 'media;
                            };
                            let mut microphone = match livekit_media::Microphone::publish(&room, &audio).await {
                                Ok(microphone) => Some(microphone),
                                Err(_) => {
                                    let _ = room.close().await;
                                    break 'media;
                                }
                            };
                            #[cfg(target_os = "macos")]
                            let mut camera: Option<livekit_media::Camera> = None;
                            devices_tx.send_replace((microphone.is_some(), false));
                            let mut stop_rx = stop_rx;
                            let mut streams = tokio::task::JoinSet::new();
                            loop {
                                tokio::select! {
                                    _ = stop_rx.changed() => break,
                                    command = commands.recv() => match command {
                                        Some(DeviceAction::Microphone) => {
                                            if let Some(active) = microphone.take() {
                                                if active.close(&room, &audio).await.is_err() { break; }
                                            } else {
                                                match livekit_media::Microphone::publish(&room, &audio).await {
                                                    Ok(active) => microphone = Some(active),
                                                    Err(_) => break,
                                                }
                                            }
                                            #[cfg(target_os = "macos")]
                                            let video = camera.is_some();
                                            #[cfg(not(target_os = "macos"))]
                                            let video = false;
                                            devices_tx.send_replace((microphone.is_some(), video));
                                        }
                                        Some(DeviceAction::Camera) => {
                                            #[cfg(target_os = "macos")]
                                            {
                                                if let Some(active) = camera.take() {
                                                    active.close(&room).await;
                                                } else {
                                                    camera = livekit_media::Camera::publish(&room).await.ok();
                                                }
                                                devices_tx.send_replace((microphone.is_some(), camera.is_some()));
                                            }
                                        }
                                        None => break,
                                    },
                                    event = events.recv() => match event {
                                        Some(livekit::RoomEvent::TrackSubscribed { track: livekit::prelude::RemoteTrack::Video(track), .. }) => {
                                            let frames = frames_tx.clone();
                                            streams.spawn(livekit_media::receive_video(track, frames));
                                        }
                                        Some(livekit::RoomEvent::TrackUnsubscribed { track: livekit::prelude::RemoteTrack::Video(_), .. }) => {
                                        streams.abort_all();
                                        while streams.join_next().await.is_some() {}
                                        frames_tx.send_replace(None);
                                    }
                                    Some(livekit::RoomEvent::Disconnected { .. }) | None => break,
                                        _ => {}
                                    }
                                }
                            }
                            streams.abort_all();
                            #[cfg(target_os = "macos")]
                            if let Some(camera) = camera { camera.close(&room).await; }
                            if let Some(microphone) = microphone {
                                let _ = microphone.close(&room, &audio).await;
                            }
                            let _ = room.close().await;
                            drop(audio);
                            }
                        }
                    }
                    let _ = messenger.leave_workspace_meet(&auth, grant).await;
                });
            }).await;
            if result.is_ok() {
                loop {
                    tokio::select! {
                        _ = &mut done => break,
                        changed = frames.changed() => if changed.is_err() { break; },
                        changed = devices.changed() => if changed.is_err() { break; },
                    }
                    if weak.update(cx, |_, cx| cx.notify()).is_err() { return; }
                }
            }
            let _ = weak.update(cx, |client, cx| {
                if client.call.as_ref().is_some_and(|call| call.attempt == attempt) {
                    if client.call.as_ref().is_some_and(|call| call.stopping) {
                        let pending = client.call.take().and_then(|mut call| call.pending.take());
                        if let Some(target) = pending {
                            client.request_workspace_call(&target, cx);
                        }
                    } else if let Some(call) = client.call.as_mut() {
                        call.finished = true;
                    }
                    cx.notify();
                }
            });
        });
        self.call = Some(CallView {
            attempt,
            finished: false,
            stopping: false,
            owner: address.route.owner,
            generation,
            meet,
            stop,
            frames: view_frames,
            controls,
            devices: view_devices,
            minimized: false,
            pending: None,
            _updates: updates,
        });
        cx.notify();
    }
}

impl CallView {
    /// Останавливает комнату при смене входа и скрывает её из окна.
    pub(super) fn stop_for_session_change(&mut self) -> bool {
        if self.finished {
            return true;
        }
        if !self.stopping {
            self.stopping = true;
            self.minimized = true;
            self.pending = None;
            self.stop.send_replace(true);
        }
        false
    }

    /// Проверяет, что окно всё ещё показывает тот же действующий вход.
    pub(super) fn belongs_to(
        &self,
        session: &crate::gpui_client::contracts::AccountSession,
    ) -> bool {
        self.owner == session.owner && self.generation == session.generation
    }

    /// Рисует комнату поверх рабочей области.
    pub(super) fn render(&self, palette: Palette, cx: &mut Context<Client>) -> Div {
        let locale = crate::gpui_client::preferences::Preferences::read(cx).language;
        if self.finished {
            return div()
                .size_full()
                .bg(palette.background)
                .text_color(palette.text)
                .flex()
                .flex_col()
                .child(locale.tr("call.disconnected"))
                .child(
                    div()
                        .id("call-close")
                        .child(locale.tr("call.leave"))
                        .on_click(cx.listener(|client, _, _, cx| {
                            client.call.take();
                            cx.notify();
                        })),
                );
        }
        if self.pending.is_some() {
            return div()
                .size_full()
                .bg(palette.background)
                .text_color(palette.text)
                .flex()
                .flex_col()
                .child(locale.tr("call.replace"))
                .child(
                    div()
                        .id("call-replace")
                        .child(locale.tr("call.leave"))
                        .on_click(cx.listener(|client, _, _, cx| {
                            if let Some(call) = client.call.as_mut() {
                                call.stopping = true;
                                call.stop.send_replace(true);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("call-cancel")
                        .child(locale.tr("call.cancel"))
                        .on_click(cx.listener(|client, _, _, cx| {
                            if let Some(call) = client.call.as_mut() {
                                call.pending = None;
                            }
                            cx.notify();
                        })),
                );
        }
        div()
            .size_full()
            .bg(palette.background)
            .text_color(palette.text)
            .flex()
            .flex_col()
            .children(self.frames.borrow().clone().map(img))
            .child(
                div()
                    .id("call-microphone")
                    .child(locale.tr(if self.devices.borrow().0 {
                        "call.mute"
                    } else {
                        "call.unmute"
                    }))
                    .on_click(cx.listener(|client, _, _, _| {
                        if let Some(call) = &client.call {
                            let _ = call.controls.try_send(DeviceAction::Microphone);
                        }
                    })),
            )
            .when(cfg!(target_os = "macos"), |view| {
                view.child(
                    div()
                        .id("call-camera")
                        .child(locale.tr(if self.devices.borrow().1 {
                            "call.cameraOff"
                        } else {
                            "call.cameraOn"
                        }))
                        .on_click(cx.listener(|client, _, _, _| {
                            if let Some(call) = &client.call {
                                let _ = call.controls.try_send(DeviceAction::Camera);
                            }
                        })),
                )
            })
            .child(
                div()
                    .id("call-minimize")
                    .child(locale.tr("call.minimize"))
                    .on_click(cx.listener(|client, _, _, cx| {
                        if let Some(call) = client.call.as_mut() {
                            call.minimized = true;
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .id("call-end")
                    .child(locale.tr("call.leave"))
                    .on_click(cx.listener(|client, _, _, cx| {
                        if let Some(call) = client.call.as_mut() {
                            call.stopping = true;
                            call.pending = None;
                            call.stop.send_replace(true);
                        }
                        cx.notify();
                    })),
            )
    }
}
