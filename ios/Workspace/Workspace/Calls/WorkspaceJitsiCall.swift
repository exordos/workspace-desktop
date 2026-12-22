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

import LiveKit

/// Связывает UUID встречи с владельцем и поколением входа.
struct WorkspaceCallIdentity: Equatable {
    let id: String
    let scope: WorkspaceSignedInScope.ID
}

/// Сохраняет комнату при переходах между чатами.
@MainActor
final class WorkspaceLiveCall: ObservableObject {
    static let shared = WorkspaceLiveCall()
    @Published var presented = false
    @Published var state: LocalizedStringKey = "Connecting"
    @Published var microphone = false
    @Published var camera = false
    @Published var failure = false
    @Published private(set) var room: Room?
    private var grant: MobileWorkspaceCall?
    private var currentID: String?
    private var activeScope: WorkspaceSignedInScope.ID?
    private var epoch: UInt64 = 0
    private var roomEpoch: UInt64 = 0
    private var scope: WorkspaceSignedInScope.ID?
    private var pendingScope: WorkspaceSignedInScope.ID?
    private var retryJoin: (() async throws -> MobileWorkspaceCall)?
    private var retryID: String?
    private var retryScope: WorkspaceSignedInScope.ID?
    private let events = WorkspaceRoomEvents()
    private var busy = false
    private var stopRequested = false
    private var pending: (() async throws -> MobileWorkspaceCall)?
    private var pendingID: String?
    @Published var confirmSwitch = false

    /// Открывает текущую комнату или предлагает сменить её.
    func open(id: String, scope: WorkspaceSignedInScope.ID, join: @escaping () async throws -> MobileWorkspaceCall) async {
        guard !busy, activeScope == scope else { return }
        if let currentID, let current = self.scope,
           WorkspaceCallIdentity(id: currentID, scope: current) == WorkspaceCallIdentity(id: id, scope: scope) {
            presented = true
            return
        }
        if currentID != nil {
            pendingScope = scope
            pendingID = id
            pending = join
            confirmSwitch = true
            presented = true
            return
        }
        busy = true
        stopRequested = false
        defer { busy = false }
        currentID = id
        self.scope = scope
        roomEpoch = epoch
        let expectedEpoch = epoch
        retryID = id
        retryScope = scope
        retryJoin = join
        presented = true
        state = "Connecting"
        failure = false
        do {
            let access = try await join()
            grant = access
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) { throw WorkspaceMessageActionFailure.unavailable }
            let values = try access.access()
            guard values.count == 2 else { throw WorkspaceMessageActionFailure.unavailable }
            let room = Room()
            self.room = room
            events.call = self
            room.add(delegate: events)
            try await room.connect(url: values[0], token: values[1])
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) { throw WorkspaceMessageActionFailure.unavailable }
            state = "Call"
            do {
                try await room.localParticipant.setMicrophone(enabled: true)
                microphone = true
            } catch { microphone = false }
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) || room.connectionState == .disconnected {
                throw WorkspaceMessageActionFailure.unavailable
            }
        } catch {
            await room?.disconnect()
            room = nil
            if let grant { try? await grant.leave() }
            grant = nil
            currentID = nil
            microphone = false
            camera = false
            state = "Couldn’t connect"
            let stillCurrent = isCurrent(scope, epoch: expectedEpoch)
            failure = !stopRequested && stillCurrent
            if stopRequested || !stillCurrent { presented = false }
        }
    }

    /// Отмечает смену сессии до запуска асинхронного выхода.
    func sessionChanged(to next: WorkspaceSignedInScope.ID?) {
        guard activeScope != next else { return }
        activeScope = next
        epoch &+= 1
        let previous = scope
        let previousRoomEpoch = roomEpoch
        if let previous, previousRoomEpoch != epoch {
            Task {
                guard roomEpoch == previousRoomEpoch, scope == previous else { return }
                await leave(scope: previous)
            }
        }
    }

    /// Проверяет сессию и после приостановки задачи.
    private func isCurrent(_ expected: WorkspaceSignedInScope.ID, epoch expectedEpoch: UInt64) -> Bool {
        activeScope == expected && epoch == expectedEpoch
    }

    /// Освобождает медиа и завершает серверный вход.
    func leave(scope expected: WorkspaceSignedInScope.ID? = nil) async {
        if let expected, scope != expected { return }
        guard !busy else { stopRequested = true; return }
        busy = true
        await room?.disconnect()
        room = nil
        if let grant { try? await grant.leave() }
        grant = nil
        currentID = nil
        scope = nil
        retryJoin = nil
        retryID = nil
        retryScope = nil
        microphone = false
        camera = false
        presented = false
        busy = false
    }

    /// Переключает комнату после подтверждения.
    func switchRoom() async {
        guard let id = pendingID, let scope = pendingScope, let join = pending else { return }
        let expectedEpoch = epoch
        pending = nil
        pendingID = nil
        await leave()
        guard isCurrent(scope, epoch: expectedEpoch) else { return }
        await open(id: id, scope: scope, join: join)
    }

    /// Повторяет вход после ошибки с исходным адресом.
    func retry() async {
        guard let id = retryID, let scope = retryScope, let join = retryJoin,
              activeScope == scope else { return }
        await open(id: id, scope: scope, join: join)
    }

    /// Обновляет состояние только для текущей комнаты.
    func connectionChanged(_ room: Room, state connection: ConnectionState) async {
        guard self.room === room else { return }
        switch connection {
        case .reconnecting: state = "Reconnecting"
        case .connected: state = "Call"
        case .disconnected:
            guard !busy else { return }
            let expectedEpoch = epoch
            let savedID = retryID
            let savedScope = retryScope
            let savedJoin = retryJoin
            await leave()
            guard let savedScope, isCurrent(savedScope, epoch: expectedEpoch), currentID == nil else { return }
            retryID = savedID
            retryScope = savedScope
            retryJoin = savedJoin
            scope = savedScope
            failure = true
            state = "Couldn’t connect"
            presented = true
        default: break
        }
    }

    /// Меняет состояние устройства после ответа SDK.
    func toggleCamera() async {
        guard let room else { return }
        do {
            try await room.localParticipant.setCamera(enabled: !camera)
            camera.toggle()
        } catch { state = "Camera unavailable" }
    }

    /// Меняет состояние микрофона после ответа SDK.
    func toggleMicrophone() async {
        guard let room else { return }
        do {
            try await room.localParticipant.setMicrophone(enabled: !microphone)
            microphone.toggle()
        } catch { state = "Microphone unavailable" }
    }
}

/// Показывает звонок поверх текущего маршрута.
struct WorkspaceCallPresentation: ViewModifier {
    @ObservedObject private var call = WorkspaceLiveCall.shared

    /// Сохраняет комнату при закрытии экрана.
    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            if call.room != nil && !call.presented {
                Button { call.presented = true } label: {
                    Label(call.state, systemImage: "phone.fill")
                        .padding(12)
                        .background(.regularMaterial, in: Capsule())
                }
                .padding(.bottom, 48)
            }
        }
        .fullScreenCover(isPresented: $call.presented) {
            VStack(spacing: 24) {
                HStack {
                    Button("Minimize") { call.presented = false }
                    Spacer()
                    Text(call.state)
                }
                Spacer()
                if let room = call.room {
                    WorkspaceCallTiles(room: room)
                } else {
                    Image(systemName: "person.crop.circle.fill")
                        .font(.system(size: 90))
                }
                if call.failure {
                    Button("Retry") { Task { await call.retry() } }
                }
                Spacer()
                HStack(spacing: 24) {
                    Button { Task { await call.toggleMicrophone() } } label: {
                        Image(systemName: call.microphone ? "mic.fill" : "mic.slash.fill")
                    }
                    Button { Task { await call.toggleCamera() } } label: {
                        Image(systemName: call.camera ? "video.fill" : "video.slash.fill")
                    }
                    Button(role: .destructive) { Task { await call.leave() } } label: {
                        Image(systemName: "phone.down.fill")
                    }
                }
                .font(.title2)
            }
            .padding(24)
            .foregroundStyle(.white)
            .background(Color(red: 0.12, green: 0.12, blue: 0.14).ignoresSafeArea())
            .confirmationDialog("Switch calls?", isPresented: $call.confirmSwitch) {
                Button("Switch", role: .destructive) { Task { await call.switchRoom() } }
                Button("Cancel", role: .cancel) {}
            }
        }
    }
}

/// Показывает участников комнаты в портретном расположении.
private struct WorkspaceCallTiles: View {
    @ObservedObject var room: Room

    /// Сохраняет локальную плитку и добавляет удалённых участников.
    var body: some View {
        VStack(spacing: 8) {
            WorkspaceParticipantTile(participant: room.localParticipant)
            ForEach(room.remoteParticipants.keys.sorted(by: { String(describing: $0) < String(describing: $1) }), id: \.self) { id in
                if let participant = room.remoteParticipants[id] {
                    WorkspaceParticipantTile(participant: participant)
                }
            }
        }
    }
}

/// Показывает видео или имя участника без камеры.
private struct WorkspaceParticipantTile: View {
    @ObservedObject var participant: Participant

    /// Выделяет говорящего рамкой.
    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 16).fill(Color.white.opacity(0.08))
            if let publication = participant.videoTracks.first, !publication.isMuted,
               let track = publication.track as? VideoTrack {
                WorkspaceTrackView(track: track).clipShape(RoundedRectangle(cornerRadius: 16))
            } else {
                Image(systemName: "person.crop.circle.fill").font(.system(size: 60))
            }
        }
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(participant.isSpeaking ? Color.green : .clear, lineWidth: 2))
        .overlay(alignment: .bottomLeading) {
            Text(participant.name ?? String(describing: participant.identity))
                .font(.caption)
                .lineLimit(1)
                .padding(8)
        }
    }
}

/// Передаёт видеодорожку представлению LiveKit.
private struct WorkspaceTrackView: UIViewRepresentable {
    let track: VideoTrack

    /// Создаёт поверхность для видео.
    func makeUIView(context: Context) -> VideoView {
        let view = VideoView()
        view.track = track
        return view
    }

    /// Обновляет дорожку при смене камеры.
    func updateUIView(_ view: VideoView, context: Context) {
        view.track = track
    }
}


/// Передаёт события SDK на главный поток.
private final class WorkspaceRoomEvents: NSObject, RoomDelegate, @unchecked Sendable {
    weak var call: WorkspaceLiveCall?

    /// Обрабатывает потерю и восстановление соединения.
    func room(_ room: Room, didUpdateConnectionState state: ConnectionState, from old: ConnectionState) {
        Task { @MainActor [weak self] in
            await self?.call?.connectionChanged(room, state: state)
        }
    }
}
