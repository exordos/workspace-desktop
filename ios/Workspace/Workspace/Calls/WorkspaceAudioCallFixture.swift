#if DEBUG
import SwiftUI

/// Изолированный запуск для --audio-call-fixture. Не открывает профиль, сеть или микрофон.
struct WorkspaceAudioCallFixture: View {
    private enum Scenario: String, CaseIterable {
        case incoming = "Incoming"
        case outgoing = "Outgoing"
        case denied = "Mic denied"
        case retry = "Retry connection"
        case cameraDenied = "Camera denied"
    }

    @State private var scenario = Scenario.incoming
    @State private var generation: UInt64 = 0

    var body: some View {
        VStack(spacing: 0) {
            Picker("Scenario", selection: $scenario) {
                ForEach(Scenario.allCases, id: \.self) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.menu)
            .accessibilityIdentifier("audio-call-fixture-scenario")

            Button("Reset scenario") { generation += 1 }
                .accessibilityIdentifier("audio-call-fixture-reset")

            ScenarioContent(scenario: scenario, generation: generation)
                .id(generation)
        }
        .padding()
        .onChange(of: scenario) { generation += 1 }
    }

    private struct ScenarioContent: View {
        private struct Dependencies {
            let model: WorkspaceAudioCallModel
            let permission: Permission
            let media: Media
            let cameraAuthorization: WorkspaceCameraAuthorization
        }

        @State private var dependencies: Dependencies
        private var model: WorkspaceAudioCallModel { dependencies.model }
        private var permission: Permission { dependencies.permission }
        private var media: Media { dependencies.media }

        init(scenario: Scenario, generation: UInt64) {
            let owner = WorkspaceNavigationOwner(
                accountID: "audio-fixture-account", organizationID: "audio-fixture-org",
                server: "https://fixture.invalid", projectID: "audio-fixture-project", userID: "me"
            )
            let target = WorkspaceAudioCallTarget(
                scope: .init(owner: owner, generation: generation), peerID: "alex"
            )
            let permission = Permission(scenario == .denied ? .denied : .granted)
            let media = Media(failNextJoin: scenario == .retry)
            let model = WorkspaceAudioCallModel(
                target: target, callerName: "Alex Morgan", controller: Controller(),
                permission: permission, media: media
            )
            if scenario != .outgoing {
                model.present(.init(target: target, messageID: "fixture-message", senderID: "alex", room: "fixture-room"))
            }
            _dependencies = State(initialValue: .init(
                model: model,
                permission: permission,
                media: media,
                cameraAuthorization: scenario == .cameraDenied ? .denied : .granted
            ))
        }

        var body: some View {
            ScrollView {
                VStack(spacing: 16) {
                    WorkspaceAudioCallScreen(model: model)
                    if model.phase == .failed(.microphoneDenied) {
                        Button("Simulate microphone access") { permission.access = .granted }
                            .accessibilityIdentifier("audio-call-fixture-grant")
                    }
                    if case let .active(audio) = model.phase {
                        CameraControls(authorization: dependencies.cameraAuthorization)
                        Button(audio.interrupted ? "Simulate resume" : "Simulate interruption") {
                            media.setInterrupted(!audio.interrupted)
                        }
                        .accessibilityIdentifier("audio-call-fixture-interruption")
                        Button("Simulate remote end", action: media.end)
                            .accessibilityIdentifier("audio-call-fixture-remote-end")
                    }
                }
                .padding(.vertical, 16)
            }
            .onDisappear { model.close() }
        }
    }

    /// Проверяет переключатель камеры в активном тестовом звонке без запуска видео.
    private struct CameraControls: View {
        @State private var video: WorkspaceCallVideoToggle
        @State private var scope: WorkspaceCallVideoToggle.Scope?

        init(authorization: WorkspaceCameraAuthorization) {
            _video = State(initialValue: WorkspaceCallVideoToggle(
                permission: CameraPermission(authorization: authorization),
                onVideoChange: { _, _ in }
            ))
        }

        var body: some View {
            VStack {
                Button(video.state == .on ? "Turn camera off" : "Turn camera on") {
                    guard let scope else { return }
                    let shouldEnable = video.state != .on
                    Task { await video.setVideoEnabled(shouldEnable, for: scope) }
                }
                .disabled(scope == nil || video.state == .requestingPermission)
                .accessibilityIdentifier("audio-call-fixture-camera-toggle")

                if video.state == .denied {
                    Text("Camera access denied")
                        .accessibilityIdentifier("audio-call-fixture-camera-denied")
                }
            }
            .onAppear { scope = video.beginCall(id: "fixture-room") }
            .onDisappear {
                if let scope { video.endCall(scope) }
                scope = nil
            }
        }
    }

    private struct CameraPermission: WorkspaceCameraPermission {
        let authorization: WorkspaceCameraAuthorization

        func status() -> WorkspaceCameraAuthorization { .undetermined }
        func requestAccess() async -> WorkspaceCameraAuthorization { authorization }
    }

    private struct Controller: WorkspaceAudioCallController {
        func confirmInvitation(to target: WorkspaceAudioCallTarget) async throws -> String { "fixture-room" }
    }

    private final class Permission: WorkspaceMicrophonePermission {
        var access: WorkspaceMicrophoneAccess

        init(_ access: WorkspaceMicrophoneAccess) { self.access = access }
        func request() async -> Bool { access == .granted }
    }

    private final class Media: WorkspaceAudioCallMedia {
        private var failNextJoin: Bool
        private var sessionID: UUID?
        private var onEvent: (@MainActor (WorkspaceAudioCallMediaEvent) -> Void)?
        private var audio = WorkspaceAudioCallAudio()

        init(failNextJoin: Bool) { self.failNextJoin = failNextJoin }

        func join(
            room: String,
            id: UUID,
            onEvent: @escaping @MainActor (WorkspaceAudioCallMediaEvent) -> Void
        ) async throws -> WorkspaceAudioCallAudio {
            if failNextJoin {
                failNextJoin = false
                throw FixtureError.join
            }
            audio = WorkspaceAudioCallAudio()
            sessionID = id
            self.onEvent = onEvent
            return audio
        }

        func setMuted(_ muted: Bool, id: UUID) {
            guard sessionID == id else { return }
            audio.muted = muted
            onEvent?(.audioChanged(audio))
        }

        func setRoute(_ route: WorkspaceAudioCallRoute, id: UUID) {
            guard sessionID == id else { return }
            audio.route = route
            onEvent?(.audioChanged(audio))
        }

        func leave(id: UUID) {
            guard sessionID == id else { return }
            sessionID = nil
            onEvent = nil
        }

        func setInterrupted(_ interrupted: Bool) {
            audio.interrupted = interrupted
            onEvent?(.audioChanged(audio))
        }

        func end() { onEvent?(.ended) }

        private enum FixtureError: Error { case join }
    }
}

#Preview("Audio call fixture") {
    WorkspaceAudioCallFixture()
}
#endif
