import Foundation
import Observation

/// Состояние системного доступа к микрофону перед подключением к звонку.
enum WorkspaceMicrophoneAccess: Equatable {
    case undetermined
    case denied
    case granted
}

/// Даёт модели звонка проверить или запросить доступ к микрофону.
@MainActor
protocol WorkspaceMicrophonePermission {
    var access: WorkspaceMicrophoneAccess { get }

    /// Возвращает разрешение после ответа пользователя.
    func request() async -> Bool
}

/// Полный контекст личного чата закрепляется на время одного звонка.
struct WorkspaceAudioCallTarget: Hashable {
    let scope: WorkspaceSignedInScope.ID
    let peerID: String
}

/// Приглашение передаётся адаптером после проверки в ядре.
struct WorkspaceAudioCallInvitation: Equatable {
    let target: WorkspaceAudioCallTarget
    let messageID: String
    let senderID: String
    let room: String
}

enum WorkspaceAudioCallRoute: Equatable {
    case receiver
    case speaker
}

struct WorkspaceAudioCallAudio: Equatable {
    var muted = false
    var route: WorkspaceAudioCallRoute = .receiver
    var interrupted = false
}

enum WorkspaceAudioCallMediaEvent {
    case audioChanged(WorkspaceAudioCallAudio)
    case ended
    case failed
}

@MainActor
protocol WorkspaceAudioCallController {
    /// Возвращает комнату только после подтверждения доставки приглашения.
    func confirmInvitation(to target: WorkspaceAudioCallTarget) async throws -> String
}

@MainActor
protocol WorkspaceAudioCallMedia {
    /// Привязывает подключение и все события к уникальной попытке входа.
    func join(
        room: String,
        id: UUID,
        onEvent: @escaping @MainActor (WorkspaceAudioCallMediaEvent) -> Void
    ) async throws -> WorkspaceAudioCallAudio

    func setMuted(_ muted: Bool, id: UUID)
    func setRoute(_ route: WorkspaceAudioCallRoute, id: UUID)

    /// Останавливает даже незавершённое подключение. Повторный вызов безопасен.
    func leave(id: UUID)
}

/// Координирует один звонок. Ядро подтверждает приглашение, медиапровайдер управляет аудио.
@MainActor
@Observable
final class WorkspaceAudioCallModel {
    enum Failure: Equatable {
        case microphoneDenied
        case invitationUnconfirmed
        case mediaUnavailable
    }

    enum Phase: Equatable {
        case idle
        case confirmOutgoing
        case incoming
        case requestingMicrophone
        case confirmingInvitation
        case joining
        case active(WorkspaceAudioCallAudio)
        case failed(Failure)
        case ended
    }

    let target: WorkspaceAudioCallTarget
    let callerName: String
    private(set) var phase: Phase = .idle

    private enum Connection {
        case sendInvitation
        case joinRoom(String)
    }

    private let controller: any WorkspaceAudioCallController
    private let permission: any WorkspaceMicrophonePermission
    private let media: any WorkspaceAudioCallMedia
    private var connection: Connection?
    private var attempt: UUID?
    private var mediaID: UUID?
    private var pendingAudio: WorkspaceAudioCallAudio?

    init(
        target: WorkspaceAudioCallTarget,
        callerName: String,
        controller: any WorkspaceAudioCallController,
        permission: any WorkspaceMicrophonePermission,
        media: any WorkspaceAudioCallMedia
    ) {
        self.target = target
        self.callerName = callerName
        self.controller = controller
        self.permission = permission
        self.media = media
    }

    /// Показывает подтверждение по явному действию из личного чата.
    func proposeOutgoing(to target: WorkspaceAudioCallTarget) {
        guard phase == .idle, self.target == target,
              !target.peerID.isEmpty, target.peerID != target.scope.owner.userID else { return }
        connection = .sendInvitation
        phase = .confirmOutgoing
    }

    /// Показывает подходящее приглашение текущего владельца без подключения к комнате.
    @discardableResult
    func present(_ invitation: WorkspaceAudioCallInvitation) -> Bool {
        guard phase == .idle, target == invitation.target,
              !target.peerID.isEmpty, !invitation.messageID.isEmpty, !invitation.room.isEmpty,
              invitation.senderID == target.peerID,
              invitation.senderID != target.scope.owner.userID else { return false }
        connection = .joinRoom(invitation.room)
        phase = .incoming
        return true
    }

    /// Запускает подключение только после подтверждения или принятия.
    func accept() async {
        guard phase == .confirmOutgoing || phase == .incoming else { return }
        await connect()
    }

    /// Повторяет проверку разрешения или вход в уже подтверждённую комнату.
    func retry() async {
        guard phase == .failed(.microphoneDenied) || phase == .failed(.mediaUnavailable) else { return }
        await connect()
    }

    /// События аудио подтверждает медиапровайдер.
    func toggleMute() {
        guard case let .active(audio) = phase, !audio.interrupted, let mediaID else { return }
        media.setMuted(!audio.muted, id: mediaID)
    }

    /// Запрашивает вывод звука на выбранный маршрут.
    func selectRoute(_ route: WorkspaceAudioCallRoute) {
        guard case let .active(audio) = phase, !audio.interrupted, let mediaID else { return }
        media.setRoute(route, id: mediaID)
    }

    /// Отклоняет приглашение, отменяет подключение или завершает звонок.
    func close() {
        connection = nil
        phase = .ended
        stopAttempt()
    }

    private func connect() async {
        guard let connection, !Task.isCancelled else { return }
        let id = UUID()
        attempt = id
        phase = .requestingMicrophone

        let granted: Bool
        switch permission.access {
        case .granted: granted = true
        case .denied: granted = false
        case .undetermined: granted = await permission.request()
        }
        guard isCurrent(id) else { return }
        guard granted, permission.access == .granted else {
            fail(.microphoneDenied)
            return
        }

        let room: String
        switch connection {
        case .sendInvitation:
            phase = .confirmingInvitation
            do {
                room = try await controller.confirmInvitation(to: target)
            } catch {
                if isCurrent(id) { fail(.invitationUnconfirmed) }
                return
            }
            guard isCurrent(id) else { return }
            // При сбое подключения повтор использует комнату без повторной отправки.
            self.connection = .joinRoom(room)
        case .joinRoom(let confirmedRoom):
            room = confirmedRoom
        }

        phase = .joining
        mediaID = id
        do {
            let audio = try await media.join(room: room, id: id) { [weak self] event in
                self?.receive(event, id: id)
            }
            guard isCurrent(id) else { return }
            phase = .active(pendingAudio ?? audio)
            pendingAudio = nil
        } catch {
            if isCurrent(id) { fail(.mediaUnavailable) }
        }
    }

    private func isCurrent(_ id: UUID) -> Bool {
        guard attempt == id else { return false }
        if Task.isCancelled {
            close()
            return false
        }
        return true
    }

    private func receive(_ event: WorkspaceAudioCallMediaEvent, id: UUID) {
        guard mediaID == id else { return }
        switch event {
        case .audioChanged(let audio):
            if phase == .joining {
                pendingAudio = audio
            } else {
                phase = .active(audio)
            }
        case .ended:
            close()
        case .failed:
            fail(.mediaUnavailable)
        }
    }

    private func fail(_ failure: Failure) {
        phase = .failed(failure)
        stopAttempt()
    }

    private func stopAttempt() {
        attempt = nil
        pendingAudio = nil
        let stopped = mediaID
        mediaID = nil
        if let stopped { media.leave(id: stopped) }
    }
}
