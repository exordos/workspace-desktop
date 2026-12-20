import AVFoundation
import SwiftUI
import JitsiMeetSDK

/// Запрашивает доступ к устройствам перед входом в видеозвонок.
enum WorkspaceCallPermissions {
    /// Возвращает разрешение камеры и микрофона после системного запроса.
    static func request() async -> Bool {
        guard await allowed(.video) else { return false }
        return await allowed(.audio)
    }

    /// Проверяет доступ к одному устройству.
    private static func allowed(_ type: AVMediaType) async -> Bool {
        switch AVCaptureDevice.authorizationStatus(for: type) {
        case .authorized: return true
        case .notDetermined: return await AVCaptureDevice.requestAccess(for: type)
        default: return false
        }
    }
}

/// Показывает конференцию Jitsi внутри приложения для подтверждённого адреса.
struct WorkspaceJitsiCall: UIViewRepresentable {
    let url: URL
    var onJoined: () -> Void
    var onEnded: () -> Void
    var onFailure: () -> Void

    /// Создаёт представление SDK и подключает его делегат.
    func makeUIView(context: Context) -> JitsiMeetView {
        let view = JitsiMeetView()
        view.delegate = context.coordinator
        let options = JitsiMeetConferenceOptions.fromBuilder { builder in
            builder.serverURL = url.deletingLastPathComponent()
            builder.room = url.lastPathComponent
        }
        view.join(options)
        return view
    }

    /// Обновляет обработчики без повторного входа в комнату.
    func updateUIView(_ uiView: JitsiMeetView, context: Context) {
        context.coordinator.parent = self
    }

    /// Завершает конференцию при закрытии экрана.
    static func dismantleUIView(_ uiView: JitsiMeetView, coordinator: Coordinator) {
        uiView.delegate = nil
        uiView.leave()
    }

    /// Передаёт события SDK экрану.
    final class Coordinator: NSObject, JitsiMeetViewDelegate {
        var parent: WorkspaceJitsiCall

        /// Сохраняет обработчики текущего экрана.
        init(_ parent: WorkspaceJitsiCall) {
            self.parent = parent
        }

        /// Сообщает о подключении.
        func conferenceJoined(_ data: [AnyHashable: Any]!) { parent.onJoined() }

        /// Сообщает об окончании звонка.
        func conferenceTerminated(_ data: [AnyHashable: Any]!) {
            if data?["error"] != nil { parent.onFailure() } else { parent.onEnded() }
        }

    }

    /// Создаёт делегат представления.
    func makeCoordinator() -> Coordinator { Coordinator(self) }
}
