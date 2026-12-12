import AVFoundation
import Foundation
import Observation

/// Состояние системного доступа к камере.
enum WorkspaceCameraAuthorization: Equatable {
    case undetermined
    case granted
    case denied
    case restricted
}

/// Доступ к системному разрешению камеры для звонка.
@MainActor
protocol WorkspaceCameraPermission {
    func status() -> WorkspaceCameraAuthorization
    func requestAccess() async -> WorkspaceCameraAuthorization
}

/// Считывает разрешение iOS и по запросу показывает системный диалог.
struct WorkspaceSystemCameraPermission: WorkspaceCameraPermission {
    func status() -> WorkspaceCameraAuthorization {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .notDetermined: .undetermined
        case .authorized: .granted
        case .denied: .denied
        case .restricted: .restricted
        @unknown default: .restricted
        }
    }

    func requestAccess() async -> WorkspaceCameraAuthorization {
        _ = await AVCaptureDevice.requestAccess(for: .video)
        return status()
    }
}

/// Хранит состояние камеры и передаёт команды только для текущего звонка.
@MainActor
@Observable
final class WorkspaceCallVideoToggle {
    /// Отличает повторный вход в тот же звонок от предыдущей сессии.
    struct Scope: Equatable {
        let callID: String
        fileprivate let generation: UUID
    }

    enum State: Equatable {
        case off
        case requestingPermission
        case on
        case denied
        case restricted
    }

    private(set) var state: State = .off
    private var activeCall: Scope?
    private var permissionRequest: UUID?
    private let permission: any WorkspaceCameraPermission
    private let onVideoChange: (Scope, Bool) -> Void

    init(
        permission: (any WorkspaceCameraPermission)? = nil,
        onVideoChange: @escaping (Scope, Bool) -> Void
    ) {
        self.permission = permission ?? WorkspaceSystemCameraPermission()
        self.onVideoChange = onVideoChange
    }

    /// Начинает новую сессию с выключенной камерой.
    func beginCall(id: String) -> Scope {
        let scope = Scope(callID: id, generation: UUID())
        activeCall = scope
        permissionRequest = nil
        state = .off
        return scope
    }

    /// Сбрасывает состояние; за отключение медиа отвечает владелец сессии.
    func endCall(_ scope: Scope) {
        guard activeCall == scope else { return }
        activeCall = nil
        permissionRequest = nil
        state = .off
    }

    /// Запрашивает доступ или переключает камеру после действия пользователя.
    func setVideoEnabled(_ enabled: Bool, for scope: Scope) async {
        guard activeCall == scope else { return }
        guard enabled else {
            let wasOn = state == .on
            permissionRequest = nil
            state = .off
            if wasOn { onVideoChange(scope, false) }
            return
        }
        guard state != .on, permissionRequest == nil, !Task.isCancelled else { return }

        var authorization = permission.status()
        if authorization == .undetermined {
            let request = UUID()
            permissionRequest = request
            state = .requestingPermission
            authorization = await permission.requestAccess()

            // Пока открыт диалог, звонок или запрос могли уже смениться.
            guard activeCall == scope, permissionRequest == request else { return }
            permissionRequest = nil
            guard !Task.isCancelled else {
                state = .off
                return
            }
        }

        switch authorization {
        case .granted:
            state = .on
            onVideoChange(scope, true)
        case .denied:
            state = .denied
        case .restricted:
            state = .restricted
        case .undetermined:
            state = .off
        }
    }
}
