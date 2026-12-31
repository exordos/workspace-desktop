import SwiftUI
import UIKit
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
    @Published private(set) var screenSharing = false
    @Published var screenShareFailed = false
    @Published private(set) var trackRevision = 0
    @Published private(set) var connectedAt: Date?
    @Published private(set) var callTitle = ""
    @Published var failure = false
    @Published private(set) var room: Room?
    private var grant: MobileWorkspaceCall?
    private var currentID: String?
    @Published private var activeScope: WorkspaceSignedInScope.ID?
    @Published private(set) var captureScope: WorkspaceSignedInScope.ID?
    private var epoch: UInt64 = 0
    private var roomEpoch: UInt64 = 0
    private var scope: WorkspaceSignedInScope.ID?
    private var pendingScope: WorkspaceSignedInScope.ID?
    private var retryJoin: (() async throws -> MobileWorkspaceCall)?
    private var retryID: String?
    private var retryTitle: String?
    private var retryScope: WorkspaceSignedInScope.ID?
    private let events = WorkspaceRoomEvents()
    @Published private(set) var deviceBusy = false
    @Published private(set) var busy = false
    private var stopRequested = false
    private var connectingTask: Task<Void, Error>?
    private var shareOperation: Task<Void, Never>?
    private var shareOperationID: UUID?
    private var pending: (() async throws -> MobileWorkspaceCall)?
    private var pendingID: String?
    private var pendingTitle: String?
    @Published var confirmSwitch = false

    /// Открывает текущую комнату или предлагает сменить её.
    func open(id: String, title: String, scope: WorkspaceSignedInScope.ID, join: @escaping () async throws -> MobileWorkspaceCall) async {
        guard !busy, activeScope == scope else { return }
        // Предыдущая сессия ещё освобождает комнату. Её нельзя открыть в новом аккаунте.
        if let existing = self.scope, existing != scope { return }
        if let currentID, let current = self.scope,
           WorkspaceCallIdentity(id: currentID, scope: current) == WorkspaceCallIdentity(id: id, scope: scope) {
            presented = true
            return
        }
        if currentID != nil {
            pendingScope = scope
            pendingID = id
            pendingTitle = title
            pending = join
            confirmSwitch = true
            presented = true
            return
        }
        busy = true
        stopRequested = false
        defer { busy = false }
        currentID = id
        callTitle = title
        self.scope = scope
        roomEpoch = epoch
        let expectedEpoch = epoch
        retryID = id
        retryTitle = title
        retryScope = scope
        retryJoin = join
        presented = true
        state = "Connecting"
        failure = false
        do {
            // Даже после закрытия экрана получаем доступ и завершаем серверный вход.
            let access = try await join()
            grant = access
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) { throw WorkspaceMessageActionFailure.unavailable }
            let values = try access.access()
            guard values.count == 2 else { throw WorkspaceMessageActionFailure.unavailable }
            let room = Room(roomOptions: RoomOptions(
                defaultScreenShareCaptureOptions: ScreenShareCaptureOptions(useBroadcastExtension: false)
            ))
            self.room = room
            events.call = self
            room.add(delegate: events)
            let connecting = Task { try await room.connect(url: values[0], token: values[1]) }
            connectingTask = connecting
            try await connecting.value
            connectingTask = nil
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) { throw WorkspaceMessageActionFailure.unavailable }
            state = "Call"
            connectedAt = Date()
            do {
                try await room.localParticipant.setMicrophone(enabled: true)
            } catch { state = "Microphone unavailable" }
            syncDevices(room)
            if stopRequested || !isCurrent(scope, epoch: expectedEpoch) || room.connectionState == .disconnected {
                throw WorkspaceMessageActionFailure.unavailable
            }
        } catch {
            connectingTask = nil
            await room?.disconnect()
            room = nil
            if let grant { try? await grant.leave() }
            grant = nil
            currentID = nil
            microphone = false
            camera = false
            screenSharing = false
            connectedAt = nil
            let ended = (error as? MobileHistoryError) == .CallEnded
            state = ended ? "Call ended" : "Couldn’t connect"
            let stillCurrent = isCurrent(scope, epoch: expectedEpoch)
            failure = !ended && !stopRequested && stillCurrent
            if stopRequested || !stillCurrent { presented = false }
            if !stillCurrent {
                self.scope = nil
                retryJoin = nil
                retryID = nil
                retryTitle = nil
                retryScope = nil
                callTitle = ""
            }
        }
    }

    /// Отмечает смену сессии до запуска асинхронного выхода.
    func sessionChanged(to next: WorkspaceSignedInScope.ID?) {
        guard activeScope != next else { return }
        activeScope = next
        epoch &+= 1
        // Сразу скрываем старый экран и диалог, пока асинхронно закрывается комната.
        presented = false
        confirmSwitch = false
        screenShareFailed = false
        pending = nil
        pendingID = nil
        pendingTitle = nil
        pendingScope = nil
        let previous = scope
        let previousRoomEpoch = roomEpoch
        if let previous, previousRoomEpoch != epoch {
            Task {
                guard roomEpoch == previousRoomEpoch, scope == previous else { return }
                await leave(scope: previous)
            }
        }
    }

    /// Разрешает показывать данные комнаты только владельцу текущей сессии.
    func isVisible(in expected: WorkspaceSignedInScope.ID) -> Bool {
        scope == expected && activeScope == expected && roomEpoch == epoch
    }

    /// Проверяет, можно ли оставить экран звонка открытым.
    var canPresent: Bool {
        guard let scope else { return false }
        return isVisible(in: scope)
    }

    /// Закрывает захват до показа содержимого другого аккаунта.
    func needsCaptureShield(for next: WorkspaceSignedInScope.ID?) -> Bool {
        guard let captureScope else { return false }
        return captureScope != next
    }

    /// Проверяет сессию и после приостановки задачи.
    private func isCurrent(_ expected: WorkspaceSignedInScope.ID, epoch expectedEpoch: UInt64) -> Bool {
        activeScope == expected && epoch == expectedEpoch
    }

    /// Освобождает медиа и завершает серверный вход.
    func leave(scope expected: WorkspaceSignedInScope.ID? = nil) async {
        if let expected, scope != expected { return }
        guard !busy else {
            stopRequested = true
            connectingTask?.cancel()
            presented = false
            return
        }
        busy = true
        await shareOperation?.value
        if let room { await stopScreenSharing(room) }
        await room?.disconnect()
        room = nil
        if let grant { try? await grant.leave() }
        grant = nil
        currentID = nil
        scope = nil
        retryJoin = nil
        retryID = nil
        retryTitle = nil
        callTitle = ""
        retryScope = nil
        microphone = false
        camera = false
        screenSharing = false
        screenShareFailed = false
        connectedAt = nil
        presented = false
        busy = false
    }

    /// Переключает комнату после подтверждения.
    func switchRoom() async {
        guard let id = pendingID, let title = pendingTitle, let scope = pendingScope, let join = pending else { return }
        let expectedEpoch = epoch
        pending = nil
        pendingID = nil
        pendingTitle = nil
        await leave()
        guard isCurrent(scope, epoch: expectedEpoch) else { return }
        await open(id: id, title: title, scope: scope, join: join)
    }

    /// Повторяет вход после ошибки с исходным адресом.
    func retry() async {
        guard let id = retryID, let title = retryTitle, let scope = retryScope, let join = retryJoin,
              activeScope == scope else { return }
        await open(id: id, title: title, scope: scope, join: join)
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
            let savedTitle = retryTitle
            let savedScope = retryScope
            let savedJoin = retryJoin
            await leave()
            guard let savedScope, isCurrent(savedScope, epoch: expectedEpoch), currentID == nil else { return }
            retryID = savedID
            retryTitle = savedTitle
            callTitle = savedTitle ?? ""
            retryScope = savedScope
            retryJoin = savedJoin
            scope = savedScope
            failure = true
            state = "Couldn’t connect"
            presented = true
        default: break
        }
    }

    /// Читает фактическое состояние устройств из SDK.
    private func syncDevices(_ room: Room) {
        guard self.room === room else { return }
        microphone = room.localParticipant.isMicrophoneEnabled()
        camera = room.localParticipant.isCameraEnabled()
        screenSharing = room.localParticipant.isScreenShareEnabled()
    }

    /// Меняет камеру, пока другие запросы устройств ожидают завершения.
    func toggleCamera() async {
        guard let room, !busy, !deviceBusy, room.connectionState == .connected else { return }
        deviceBusy = true
        defer { deviceBusy = false }
        do {
            try await room.localParticipant.setCamera(enabled: !room.localParticipant.isCameraEnabled())
        } catch {
            if self.room === room { state = "Camera unavailable" }
        }
        syncDevices(room)
    }

    /// Обновляет плитки и состояние устройств после события дорожки текущей комнаты.
    func tracksChanged(_ room: Room) {
        guard self.room === room else { return }
        syncDevices(room)
        trackRevision &+= 1
    }

    /// Передаёт экран приложения через LiveKit и обновляет состояние текущей комнаты.
    func setScreenSharing(_ enabled: Bool) async {
        guard let room else { return }
        if enabled {
            guard !busy, !deviceBusy, shareOperation == nil, canPresent,
                  let scope, room.connectionState == .connected else { return }
            // Публикуем владельца до запуска захвата, чтобы закрыть экран при смене аккаунта.
            captureScope = scope
        }
        // Операции захвата идут по очереди, даже если пользователь быстро нажал стоп.
        let previous = shareOperation
        let id = UUID()
        let operation = Task { @MainActor in
            await previous?.value
            guard self.room === room else { return }
            if enabled {
                guard !self.busy, self.canPresent, room.connectionState == .connected else {
                    self.captureScope = nil
                    return
                }
                do {
                    try await room.localParticipant.setScreenShare(enabled: true)
                    if self.room === room, room.localParticipant.isScreenShareEnabled() {
                        self.presented = false
                    }
                } catch {
                    if self.room === room, self.canPresent { self.screenShareFailed = true }
                }
                if !room.localParticipant.isScreenShareEnabled() { self.captureScope = nil }
                if UIApplication.shared.applicationState == .background || self.busy {
                    await self.stopScreenSharing(room)
                }
                self.syncDevices(room)
            } else {
                await self.stopScreenSharing(room)
            }
        }
        shareOperation = operation
        shareOperationID = id
        await operation.value
        if shareOperationID == id {
            shareOperation = nil
            shareOperationID = nil
        }
    }

    /// Останавливает захват до снятия публикации, даже при потере соединения.
    private func stopScreenSharing(_ room: Room) async {
        guard let publication = room.localParticipant.videoTracks.first(where: { $0.source == .screenShareVideo }) else {
            if self.room === room { captureScope = nil }
            syncDevices(room)
            return
        }
        var captureStopped = false
        if let track = publication.track as? LocalVideoTrack {
            do {
                try await track.stop()
                captureStopped = true
            } catch {}
        }
        do {
            try await room.localParticipant.setScreenShare(enabled: false)
        } catch {
            // Если SDK не смог остановить захват, разрываем комнату для защиты экрана.
            if !captureStopped { await room.disconnect() }
            if self.room === room, canPresent { screenShareFailed = true }
        }
        if self.room === room { captureScope = nil }
        syncDevices(room)
    }

    /// Останавливает захват приложения при переходе в фон, включая незавершённый запуск.
    func stopScreenSharingInBackground() async {
        if shareOperation != nil || screenSharing {
            await setScreenSharing(false)
        }
    }

    /// Меняет микрофон и учитывает только ответ текущей комнаты.
    func toggleMicrophone() async {
        guard let room, !busy, !deviceBusy, room.connectionState == .connected else { return }
        deviceBusy = true
        defer { deviceBusy = false }
        do {
            try await room.localParticipant.setMicrophone(enabled: !room.localParticipant.isMicrophoneEnabled())
        } catch {
            if self.room === room { state = "Microphone unavailable" }
        }
        syncDevices(room)
    }

}

/// Показывает звонок поверх текущего маршрута и оставляет полосу возврата при сворачивании.
struct WorkspaceCallPresentation: ViewModifier {
    let scope: WorkspaceSignedInScope.ID?
    @ObservedObject private var call = WorkspaceLiveCall.shared
    @Environment(\.scenePhase) private var scenePhase

    /// Сохраняет комнату при закрытии экрана.
    func body(content: Content) -> some View {
        content
        .onChange(of: scenePhase) { _, phase in
            if phase == .background {
                Task { await call.stopScreenSharingInBackground() }
            }
        }
        .alert("Screen sharing failed", isPresented: Binding(
            get: { scope.map { call.isVisible(in: $0) } == true && !call.presented && call.screenShareFailed },
            set: { if !$0 { call.screenShareFailed = false } }
        )) {
            Button("Close", role: .cancel) {}
        }
        .fullScreenCover(isPresented: Binding(
            get: { scope.map { call.isVisible(in: $0) } == true && call.presented },
            set: { call.presented = $0 && scope.map { call.isVisible(in: $0) } == true }
        )) {
            WorkspaceGroupCallScreen(call: call)
        }
    }
}

/// Возвращает к активному групповому звонку из списка чатов.
struct WorkspaceActiveCallStrip: View {
    let scope: WorkspaceSignedInScope.ID
    @ObservedObject private var call = WorkspaceLiveCall.shared

    /// Показывает название и длительность только свёрнутого звонка.
    var body: some View {
        if call.isVisible(in: scope), (call.room != nil || call.failure || call.busy), !call.presented {
            HStack(spacing: 0) {
                Button { call.presented = true } label: {
                    HStack {
                        Text((call.callTitle.isEmpty ? workspaceLocalized("Call") : call.callTitle))
                            .lineLimit(1)
                        if call.screenSharing {
                            Image(systemName: "rectangle.on.rectangle")
                                .accessibilityLabel("Sharing screen")
                        }
                        Spacer(minLength: 4)
                        if let date = call.connectedAt {
                            Text(date, style: .timer).monospacedDigit()
                        } else {
                            Text(call.state).lineLimit(1)
                        }
                    }
                    .font(.system(size: 14))
                    .foregroundStyle(.white)
                    .padding(.leading, 20)
                    .padding(.trailing, call.screenSharing ? 8 : 20)
                    .frame(height: 41)
                    .contentShape(Rectangle())
                }
                .accessibilityLabel("Return to call")
                if call.screenSharing {
                    Button { Task { await call.setScreenSharing(false) } } label: {
                        Image(systemName: "stop.circle")
                            .font(.title3)
                            .frame(width: 44, height: 41)
                    }
                    .accessibilityLabel("Stop sharing")
                }
            }
            .foregroundStyle(.white)
            .background(Color(red: 38/255, green: 192/255, blue: 56/255), in: .rect(cornerRadius: 8))
            .buttonStyle(.plain)
            .padding(.vertical, 2)
            .padding(.horizontal, 12)
        }
    }
}

/// Показывает участников, демонстрацию и управление текущим звонком.
private struct WorkspaceGroupCallScreen: View {
    @ObservedObject var call: WorkspaceLiveCall
    @State private var confirmShare = false

    /// Размещает заголовок, видео и кнопки в пределах безопасной области.
    var body: some View {
        VStack(spacing: 16) {
            HStack {
                Button { call.presented = false } label: {
                    Image(systemName: "chevron.down")
                        .frame(width: 44, height: 44)
                }
                .accessibilityLabel("Minimize")
                Spacer()
                VStack(spacing: 4) {
                    Text((call.callTitle.isEmpty ? workspaceLocalized("Call") : call.callTitle))
                        .font(.system(size: 20, weight: .medium))
                        .lineLimit(1)
                    if let date = call.connectedAt {
                        Text(date, style: .timer).monospacedDigit()
                            .font(.system(size: 16))
                            .foregroundStyle(.white.opacity(0.75))
                        if call.room?.connectionState == .reconnecting {
                            Text(call.state).font(.caption).foregroundStyle(.white.opacity(0.75))
                        }
                    } else {
                        Text(call.state).font(.system(size: 16))
                    }
                }
                Spacer()
                Color.clear.frame(width: 44, height: 44).accessibilityHidden(true)
            }
            if let room = call.room {
                WorkspaceCallTiles(room: room, revision: call.trackRevision)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Spacer()
                Image(systemName: "person.crop.circle.fill").font(.system(size: 90))
                if call.failure {
                    Button("Retry") { Task { await call.retry() } }
                }
                Spacer()
            }
            HStack(spacing: 12) {
                Group {
                control(call.microphone ? "mic.fill" : "mic.slash.fill",
                        title: call.microphone ? "Mute microphone" : "Unmute microphone") {
                    Task { await call.toggleMicrophone() }
                }
                control(call.camera ? "video.fill" : "video.slash.fill",
                        title: call.camera ? "Turn camera off" : "Turn camera on") {
                    Task { await call.toggleCamera() }
                }
                control("rectangle.inset.filled.and.person.filled", title: call.screenSharing ? "Stop sharing" : "Share app screen",
                        selected: call.screenSharing) {
                    if call.screenSharing {
                        Task { await call.setScreenSharing(false) }
                    } else {
                        confirmShare = true
                    }
                }
                }
                .disabled(call.busy || call.deviceBusy || call.room?.connectionState != .connected)
                control("phone.down.fill", title: "End call", destructive: true) {
                    Task { await call.leave() }
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 12)
        .foregroundStyle(.white)
        .background(Color(red: 27/255, green: 27/255, blue: 29/255).ignoresSafeArea())
        .confirmationDialog("Switch calls?", isPresented: $call.confirmSwitch) {
            Button("Switch", role: .destructive) { Task { await call.switchRoom() } }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog("Share app screen?", isPresented: $confirmShare) {
            Button("Share app screen") { Task { await call.setScreenSharing(true) } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Other participants can see what you display in Workspace until you stop sharing.")
        }
        .alert("Screen sharing failed", isPresented: $call.screenShareFailed) {
            Button("Close", role: .cancel) {}
        }
    }

    /// Создаёт доступную кнопку управления с видимым состоянием.
    private func control(_ icon: String, title: LocalizedStringKey, selected: Bool = false,
                         destructive: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 21, weight: .medium))
                .frame(width: 48, height: 48)
                .background(destructive ? Color.red : selected ? Color.green : Color.white.opacity(0.14), in: Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(title))
    }
}

/// Показывает дорожку демонстрации крупно и сохраняет плитки участников.
private struct WorkspaceCallTiles: View {
    @ObservedObject var room: Room
    let revision: Int
    @State private var selectedShare: String?

    /// Выбирает доступную демонстрацию и располагает камеры отдельно.
    var body: some View {
        let participants = [room.localParticipant as Participant] + room.remoteParticipants
            .sorted { String(describing: $0.key) < String(describing: $1.key) }
            .map { $0.value as Participant }
        let shares = room.remoteParticipants.compactMap { key, participant -> WorkspaceScreenTrack? in
            guard let publication = participant.videoTracks.first(where: { $0.source == .screenShareVideo }),
                  !publication.isMuted, let track = publication.track as? VideoTrack else { return nil }
            return WorkspaceScreenTrack(id: String(describing: key), name: participant.name ?? String(describing: key), track: track)
        }.sorted { $0.id < $1.id }
        let share = shares.first(where: { $0.id == selectedShare }) ?? shares.first
        if let share {
            VStack(spacing: 8) {
                if shares.count > 1 {
                    Picker("Presenter", selection: Binding(get: { share.id }, set: { selectedShare = $0 })) {
                        ForEach(shares) { item in Text(item.name).tag(item.id) }
                    }
                    .pickerStyle(.menu)
                }
                WorkspaceTrackView(track: share.track, fit: true)
                    .background(.black, in: .rect(cornerRadius: 8))
                    .clipShape(.rect(cornerRadius: 8))
                    .overlay(alignment: .bottomLeading) {
                        Text(share.name).font(.caption).padding(8)
                            .background(Color(red: 55/255, green: 55/255, blue: 55/255), in: .rect(cornerRadius: 8))
                    }
                ScrollView(.horizontal) {
                    HStack(spacing: 8) {
                        ForEach(participants, id: \.sid) { participant in
                            WorkspaceParticipantTile(participant: participant)
                                .frame(width: 112, height: 84)
                        }
                    }
                }
                .scrollIndicators(.hidden)
                .frame(height: 84)
            }
        } else {
            GeometryReader { geometry in
                let columns = geometry.size.width > geometry.size.height || participants.count > 4 ? 2 : 1
                let width = (geometry.size.width - CGFloat(columns - 1) * 8) / CGFloat(columns)
                let height = max(120, width * 9 / 16)
                ScrollView {
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: columns), spacing: 8) {
                        ForEach(participants, id: \.sid) { participant in
                            WorkspaceParticipantTile(participant: participant)
                                .frame(height: height)
                        }
                    }
                    .frame(minHeight: geometry.size.height)
                }
                .scrollIndicators(.hidden)
            }
        }
    }
}

/// Хранит дорожку и имя удалённого участника, который показывает экран.
private struct WorkspaceScreenTrack: Identifiable {
    let id: String
    let name: String
    let track: VideoTrack
}

/// Показывает камеру или аватар участника без камеры.
private struct WorkspaceParticipantTile: View {
    @ObservedObject var participant: Participant

    /// Передаёт состояние камеры и микрофона общей плитке.
    var body: some View {
        let publication = participant.videoTracks.first(where: { $0.source == .camera && !$0.isMuted })
        WorkspaceCallTile(
            name: participant.name ?? String(describing: participant.identity),
            track: publication?.track as? VideoTrack,
            speaking: participant.isSpeaking,
            microphone: participant.isMicrophoneEnabled()
        )
    }
}

/// Показывает камеру или аватар, имя и состояние микрофона участника.
private struct WorkspaceCallTile: View {
    let name: String
    var track: VideoTrack? = nil
    var speaking = false
    var microphone = true

    /// Выделяет плитку говорящего зелёной рамкой.
    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 8).fill(Color(red: 55/255, green: 55/255, blue: 55/255))
            if let track {
                WorkspaceTrackView(track: track).clipShape(.rect(cornerRadius: 8))
            } else {
                Image(systemName: "person.crop.circle.fill").font(.system(size: 54))
                    .foregroundStyle(.white.opacity(0.65))
            }
        }
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(speaking
            ? Color(red: 38/255, green: 192/255, blue: 56/255) : .clear, lineWidth: 3))
        .overlay(alignment: .bottom) {
            HStack(spacing: 6) {
                Text(name).lineLimit(1)
                Image(systemName: microphone ? "mic" : "mic.slash")
                    .foregroundStyle(microphone ? Color.white : Color.red)
            }
            .font(.caption)
            .padding(8)
            .background(Color(red: 55/255, green: 55/255, blue: 55/255), in: .rect(cornerRadius: 8))
            .padding(6)
        }
    }
}

#if DEBUG
/// Показывает плитки звонка без подключения для проверки компоновки в симуляторе.
struct WorkspaceCallTilesFixture: View {
    /// Повторяет портретную компоновку для двух участников.
    var body: some View {
        VStack(spacing: 8) {
            Text("Call").font(.system(size: 20, weight: .medium))
            Text("0:47").font(.system(size: 16))
            Spacer()
            WorkspaceCallTile(name: "Alex Morgan", speaking: true)
                .aspectRatio(16/9, contentMode: .fit)
            WorkspaceCallTile(name: "Jordan Lee", microphone: false)
                .aspectRatio(16/9, contentMode: .fit)
            Spacer()
        }
        .padding(16)
        .foregroundStyle(.white)
        .background(Color(red: 27/255, green: 27/255, blue: 29/255).ignoresSafeArea())
    }
}
#endif

/// Передаёт видеодорожку представлению LiveKit.
private struct WorkspaceTrackView: UIViewRepresentable {
    let track: VideoTrack
    var fit = false

    /// Создаёт поверхность для видео.
    func makeUIView(context: Context) -> VideoView {
        let view = VideoView()
        view.layoutMode = fit ? .fit : .fill
        view.track = track
        return view
    }

    /// Обновляет дорожку при смене камеры.
    func updateUIView(_ view: VideoView, context: Context) {
        view.layoutMode = fit ? .fit : .fill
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
    /// Передаёт изменения публикаций текущей комнате.
    func room(_ room: Room, participant: RemoteParticipant, didSubscribeTrack publication: RemoteTrackPublication) {
        Task { @MainActor [weak self] in self?.call?.tracksChanged(room) }
    }

    /// Убирает плитку после окончания удалённой демонстрации.
    func room(_ room: Room, participant: RemoteParticipant, didUnsubscribeTrack publication: RemoteTrackPublication) {
        Task { @MainActor [weak self] in self?.call?.tracksChanged(room) }
    }

    /// Учитывает завершение локальной публикации.
    func room(_ room: Room, participant: LocalParticipant, didUnpublishTrack publication: LocalTrackPublication) {
        Task { @MainActor [weak self] in self?.call?.tracksChanged(room) }
    }

    /// Учитывает изменение доступности дорожки.
    func room(_ room: Room, participant: Participant, trackPublication: TrackPublication, didUpdateIsMuted isMuted: Bool) {
        Task { @MainActor [weak self] in self?.call?.tracksChanged(room) }
    }

}
