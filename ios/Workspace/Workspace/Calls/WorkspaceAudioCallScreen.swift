import SwiftUI

/// Входящее приглашение использует композицию Figma 12052:43338.
/// Для исходящего и активного звонка используются нативные элементы SwiftUI.
struct WorkspaceAudioCallScreen: View {
    let model: WorkspaceAudioCallModel

    var body: some View {
        Group {
            if model.phase == .incoming {
                incoming
            } else {
                VStack(spacing: 16) {
                    avatar
                    Text(model.callerName).font(.title2.bold())
                    controls
                }
                .multilineTextAlignment(.center)
                .padding()
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("audio-call-screen")
    }

    private var incoming: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("WorkSpace", systemImage: "bubble.left.fill")
                .font(.caption)

            HStack(spacing: 12) {
                avatar
                VStack(alignment: .leading, spacing: 3) {
                    Text(model.callerName).font(.headline)
                    Text("Incoming call").foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                Image(systemName: "phone.arrow.down.left")
                    .font(.title2)
                    .foregroundStyle(.green)
                    .accessibilityHidden(true)
            }

            HStack {
                Button("Decline", role: .destructive, action: model.close)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .accessibilityIdentifier("audio-call-decline")
                Divider().frame(height: 32)
                Button("Accept") { Task { await model.accept() } }
                    .tint(.green)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .accessibilityIdentifier("audio-call-accept")
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 16)
        .padding(.bottom, 4)
        .background(Color(red: 0.20, green: 0.20, blue: 0.20), in: .rect(cornerRadius: 8))
        .environment(\.colorScheme, .dark)
    }

    private var avatar: some View {
        Image(systemName: "person.crop.circle.fill")
            .font(model.phase == .incoming ? .largeTitle : .system(size: 66))
            .foregroundStyle(.tint)
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private var controls: some View {
        switch model.phase {
        case .idle:
            Button {
                model.proposeOutgoing(to: model.target)
            } label: {
                Label("Audio call", systemImage: "phone")
            }
            .buttonStyle(.borderedProminent)
            .accessibilityIdentifier("audio-call-start")
        case .confirmOutgoing:
            Text("Start an audio call?").font(.headline)
            Button("Call") { Task { await model.accept() } }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("audio-call-confirm")
            Button("Cancel", role: .cancel, action: model.close)
        case .requestingMicrophone:
            progress("Checking microphone access…")
        case .confirmingInvitation:
            progress("Confirming invitation…")
        case .joining:
            progress("Connecting…")
        case .active(let audio):
            active(audio)
        case .failed(let reason):
            failure(reason)
        case .ended:
            Text("Call ended").accessibilityIdentifier("audio-call-ended")
        case .incoming:
            EmptyView()
        }
    }

    private func progress(_ title: LocalizedStringKey) -> some View {
        VStack(spacing: 12) {
            ProgressView(title)
            Button("Cancel", role: .cancel, action: model.close)
        }
    }

    private func active(_ audio: WorkspaceAudioCallAudio) -> some View {
        VStack(spacing: 12) {
            Text(audio.interrupted ? "Audio interrupted" : "Call connected")
                .accessibilityIdentifier("audio-call-status")
            Button(action: model.toggleMute) {
                Label(
                    audio.muted ? "Unmute microphone" : "Mute microphone",
                    systemImage: audio.muted ? "mic.slash" : "mic"
                )
            }
            .accessibilityIdentifier("audio-call-mute")
            .disabled(audio.interrupted)

            Menu {
                Button("Receiver") { model.selectRoute(.receiver) }
                Button("Speaker") { model.selectRoute(.speaker) }
            } label: {
                Label(
                    audio.route == .speaker ? "Speaker" : "Receiver",
                    systemImage: "speaker.wave.2"
                )
            }
            .accessibilityIdentifier("audio-call-route")
            .disabled(audio.interrupted)

            Button(role: .destructive, action: model.close) {
                Label("End call", systemImage: "phone.down")
            }
            .accessibilityIdentifier("audio-call-end")
        }
        .buttonStyle(.bordered)
    }

    private func failure(_ reason: WorkspaceAudioCallModel.Failure) -> some View {
        VStack(spacing: 12) {
            Text(message(for: reason)).accessibilityIdentifier("audio-call-failure")
            if reason != .invitationUnconfirmed {
                Button("Retry") { Task { await model.retry() } }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("audio-call-retry")
            }
            Button("Close", action: model.close)
        }
    }

    private func message(for reason: WorkspaceAudioCallModel.Failure) -> LocalizedStringKey {
        switch reason {
        case .microphoneDenied: "Microphone access is required for audio calls."
        case .invitationUnconfirmed: "Could not confirm delivery of the call invitation."
        case .mediaUnavailable: "Could not connect audio."
        }
    }
}
