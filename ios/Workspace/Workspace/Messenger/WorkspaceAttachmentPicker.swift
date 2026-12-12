import SwiftUI
import UniformTypeIdentifiers

/// Скрепка в поле сообщения открывает системный выбор одного файла.
struct WorkspaceAttachmentPicker: View {
    let model: WorkspaceAttachmentDraftModel

    @State private var selection: WorkspaceAttachmentDraftModel.Selection?
    @State private var isPresented = false

    var body: some View {
        let presentedSelection = selection
        Button {
            guard let selection = model.beginSelection() else { return }
            self.selection = selection
            isPresented = true
        } label: {
            Image(systemName: "paperclip")
                .font(.body)
                .rotationEffect(.degrees(-45))
                .foregroundStyle(WorkspaceColors.secondaryText)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(!model.canPick)
        .accessibilityLabel("Attach file")
        .accessibilityIdentifier("workspace.composer.attach-file")
        .fileImporter(
            isPresented: Binding(
                get: { isPresented && model.isCurrentSelection(presentedSelection) },
                set: { isPresented = $0 }
            ),
            allowedContentTypes: [.data],
            allowsMultipleSelection: true
        ) { result in
            guard let presentedSelection, presentedSelection == selection else { return }
            selection = nil
            switch result {
            case let .success(urls):
                guard !urls.isEmpty else {
                    model.cancelSelection(presentedSelection)
                    return
                }
                Task { await model.stageSelections(urls, selection: presentedSelection) }
            case .failure:
                model.selectionFailed(presentedSelection)
            }
        } onCancellation: {
            guard let presentedSelection, presentedSelection == selection else { return }
            selection = nil
            model.cancelSelection(presentedSelection)
        }
    }
}

/// Показывает подготовку, имя готового файла или безопасное описание ошибки.
struct WorkspaceAttachmentDraftNotice: View {
    let model: WorkspaceAttachmentDraftModel
    var parentQueueing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            WorkspaceSingleAttachmentNotice(model: model, parentQueueing: parentQueueing, remove: model.removeFirst)
            ForEach(model.additional, id: \.identity) { child in
                WorkspaceSingleAttachmentNotice(model: child, parentQueueing: parentQueueing || model.isQueueing) {
                    model.removeAdditional(child)
                }
            }
        }
    }

}

private struct WorkspaceSingleAttachmentNotice: View {
    let model: WorkspaceAttachmentDraftModel
    let parentQueueing: Bool
    let remove: () -> Void

    @ViewBuilder var body: some View {
        if let draft = model.draft {
            VStack(alignment: .leading, spacing: 2) {
                WorkspaceAttachmentDraftRow(
                    filename: draft.filename,
                    removalDisabled: parentQueueing || model.isQueueing,
                    remove: remove
                )
                if let progress = model.progress {
                    ProgressView(value: progress)
                        .accessibilityLabel("Uploading file")
                } else if let failure = model.failure {
                    failureNotice(failure)
                    if failure == .uploadFailed {
                        Button("Retry upload", action: model.retryUpload)
                            .disabled(!model.isAvailable || parentQueueing)
                            .accessibilityIdentifier("workspace.composer.retry-upload")
                    }
                }
            }
        } else if model.isStaging {
            HStack(spacing: 8) {
                ProgressView()
                Text("Preparing file…").font(.footnote)
                Spacer()
                Button("Cancel", action: remove)
                    .font(.footnote)
                    .frame(minHeight: 44)
            }
        } else if let failure = model.failure {
            HStack {
                failureNotice(failure)
                if model.canRetryPreparation {
                    Button("Try again", action: model.retryPreparation)
                        .disabled(!model.isAvailable || parentQueueing)
                }
                Button("Remove", action: remove).disabled(parentQueueing)
            }
        }
    }

    private func failureNotice(_ failure: WorkspaceAttachmentDraftFailure) -> some View {
        Text(failure.message)
            .font(.footnote)
            .foregroundStyle(WorkspaceColors.error)
    }
}

private struct WorkspaceAttachmentDraftRow: View {
    let filename: String
    var removalDisabled = false
    let remove: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "doc")
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityHidden(true)
            Text(verbatim: filename)
                .font(.footnote)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer()
            Button(action: remove) {
                Image(systemName: "xmark")
                    .font(.footnote)
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(removalDisabled)
            .accessibilityLabel("Remove file")
            .accessibilityIdentifier("workspace.composer.remove-file")
        }
    }
}

private extension WorkspaceAttachmentDraftFailure {
    var message: LocalizedStringKey {
        switch self {
        case .unsupported: "Choose a regular file."
        case .empty: "This file is empty."
        case .tooLarge: "This file is too large to attach."
        case .unreadable: "Couldn’t open this file. Try choosing it again."
        case .uploadFailed: "Couldn’t upload the file. Try again."
        }
    }
}

#Preview("Staged attachment") {
    WorkspaceAttachmentDraftRow(filename: "Отчёт за декабрь.pdf", remove: {})
        .padding(.horizontal)
        .background(WorkspaceColors.Chat.rowFill)
        .preferredColorScheme(.dark)
}
