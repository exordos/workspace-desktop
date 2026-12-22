import SwiftUI

/// Календарь использует стек оболочки и сбрасывает состояние при смене сеанса.
struct WorkspaceCalendarScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceCalendarSource
    var initialDate: Date = .now
    var calendar: Calendar = .autoupdatingCurrent

    var body: some View {
        WorkspaceCalendarDayView(scopeID: scopeID, source: source, initialDate: initialDate, calendar: calendar)
            .id(scopeID)
    }
}

/// Повестка дня с переходами на соседние даты.
private struct WorkspaceCalendarDayView: View {
    @Environment(\.locale) private var locale
    @State private var model: WorkspaceCalendarModel
    @State private var creating = false

    init(
        scopeID: WorkspaceSignedInScope.ID, source: WorkspaceCalendarSource,
        initialDate: Date, calendar: Calendar
    ) {
        _model = State(initialValue: WorkspaceCalendarModel(
            scopeID: scopeID, source: source, initialDate: initialDate, calendar: calendar
        ))
    }

    var body: some View {
        let attempt = model.dayAttempt
        VStack(spacing: 12) {
            dayControls
            dayContent
        }
        .padding(.top, 12)
        .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Calendar")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if model.source.create != nil {
                Button { creating = true } label: { Image(systemName: "plus") }
                    .accessibilityLabel("New event")
            }
        }
        .sheet(isPresented: $creating) {
            WorkspaceCalendarEditor(source: model.source, day: model.day, event: nil) {
                model.eventSaved()
            }
        }
        .navigationDestination(item: Binding(
            get: { model.selection },
            set: { if $0 == nil { model.closeEvent() } }
        )) { route in
            WorkspaceCalendarEventView(model: model, route: route)
        }
        .task(id: attempt) { await model.loadDay(attempt: attempt) }
        .accessibilityIdentifier("workspace.calendar.day")
    }

    /// Показывает дату и две команды переключения с удобной областью нажатия.
    private var dayControls: some View {
        HStack(spacing: 8) {
            dayButton("Previous day", image: "chevron.backward", offset: -1)
            Text(model.day, format: Date.FormatStyle(
                date: .long, time: .omitted, locale: locale,
                calendar: model.calendar, timeZone: model.calendar.timeZone
            ))
            .font(WorkspaceType.heading)
            .foregroundStyle(WorkspaceColors.primaryText)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .accessibilityAddTraits(.isHeader)
            dayButton("Next day", image: "chevron.forward", offset: 1)
        }
    }

    private func dayButton(_ label: LocalizedStringKey, image: String, offset: Int) -> some View {
        Button {
            model.moveDay(by: offset)
        } label: {
            Image(systemName: image)
                .font(WorkspaceType.label)
                .foregroundStyle(WorkspaceColors.primaryText)
                .frame(width: 44, height: 44)
                .background(WorkspaceColors.Project.rowFill, in: RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityIdentifier(offset < 0 ? "workspace.calendar.previous-day" : "workspace.calendar.next-day")
    }

    @ViewBuilder
    private var dayContent: some View {
        switch model.dayState {
        case .loading:
            status(.loading(title: workspaceLocalized("Loading events")))
        case .ready(let events) where events.isEmpty:
            status(.empty(title: workspaceLocalized("No events scheduled"), message: nil))
        case .ready(let events):
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 8) {
                    ForEach(events) { event in
                        eventButton(event)
                    }
                }
            }
        case .denied:
            status(.empty(title: workspaceLocalized("Calendar access is unavailable"), message: nil))
        case .failed:
            status(.error(
                title: workspaceLocalized("Couldn’t load events"), message: nil,
                retryTitle: workspaceLocalized("Try again"), retry: model.retryDay
            ))
        }
    }

    /// Берёт время и заголовок из снимка дня; карточка проверит текущий доступ отдельно.
    private func eventButton(_ event: WorkspaceCalendarEvent) -> some View {
        Button {
            model.openEvent(event.id)
        } label: {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: workspaceCalendarTitle(event))
                        .font(WorkspaceType.label)
                        .foregroundStyle(WorkspaceColors.primaryText)
                    workspaceCalendarTime(event, calendar: model.calendar, locale: locale)
                        .font(WorkspaceType.caption)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                }
                .padding(.vertical, 10)
                .padding(.leading, 14)
                Spacer(minLength: 0)
                Image(systemName: "chevron.forward")
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .padding(.trailing, 12)
                    .accessibilityHidden(true)
            }
            .frame(minHeight: 54)
            .background(WorkspaceColors.Project.rowFill)
            .overlay(alignment: .leading) {
                Rectangle()
                    .fill(Color.indigo)
                    .frame(width: 3)
                    .accessibilityHidden(true)
            }
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("workspace.calendar.event-row")
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxHeight: .infinity)
    }
}

/// Карточка встречи со временем и полями, доступными в общем ядре.
private struct WorkspaceCalendarEventView: View {
    @Environment(\.locale) private var locale
    let model: WorkspaceCalendarModel
    let route: WorkspaceCalendarModel.Selection
    @State private var editing = false

    var body: some View {
        let attempt = model.detailAttempt
        Group {
            if model.selection == route {
                detailContent
            } else {
                status(.empty(title: workspaceLocalized("Event unavailable"), message: nil))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Calendar")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if case let .ready(event) = model.eventState, event.update != nil {
                Button("Edit") { editing = true }
                    .sheet(isPresented: $editing) {
                        WorkspaceCalendarEditor(source: model.source, day: model.day, event: event) {
                            model.eventSaved()
                        }
                    }
            }
        }
        .task(id: attempt) { await model.loadEvent(route, attempt: attempt) }
        .accessibilityIdentifier("workspace.calendar.event")
    }

    @ViewBuilder
    private var detailContent: some View {
        switch model.eventState {
        case .loading:
            status(.loading(title: workspaceLocalized("Loading event")))
        case .ready(let event):
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text(verbatim: workspaceCalendarTitle(event))
                        .font(.title3.weight(.semibold))
                        .accessibilityAddTraits(.isHeader)
                    workspaceCalendarTime(event, calendar: model.calendar, locale: locale, includeDate: true)
                        .font(WorkspaceType.heading)
                    Divider()
                    field("Location", value: event.location)
                    field("Description", value: event.description)
                }
                .foregroundStyle(WorkspaceColors.primaryText)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(WorkspaceMetrics.Chat.horizontalInset)
            }
        case .missing:
            status(.empty(title: workspaceLocalized("This event no longer exists"), message: nil))
        case .denied:
            status(.empty(title: workspaceLocalized("Calendar access is unavailable"), message: nil))
        case .failed:
            status(.error(
                title: workspaceLocalized("Couldn’t load event"), message: nil,
                retryTitle: workspaceLocalized("Try again"), retry: model.retryEvent
            ))
        }
    }

    @ViewBuilder
    private func field(_ label: LocalizedStringKey, value: String?) -> some View {
        if let value, !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                Text(label)
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                Text(verbatim: value)
                    .font(WorkspaceType.body)
                    .textSelection(.enabled)
            }
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
    }
}

/// Подписывает встречу без заголовка так, чтобы её можно было открыть из списка.
private func workspaceCalendarTitle(_ event: WorkspaceCalendarEvent) -> String {
    event.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ? workspaceLocalized("Untitled event") : event.title
}

/// Показывает обе даты для встречи, которая пересекает локальную полночь.
private func workspaceCalendarTime(
    _ event: WorkspaceCalendarEvent, calendar: Calendar, locale: Locale, includeDate: Bool = false
) -> Text {
    let style = Date.FormatStyle(
        date: includeDate || !calendar.isDate(event.startsAt, inSameDayAs: event.endsAt) ? .abbreviated : .omitted,
        time: .shortened, locale: locale, calendar: calendar, timeZone: calendar.timeZone
    )
    return Text("\(event.startsAt.formatted(style)) – \(event.endsAt.formatted(style))")
}

/// Редактирует личное событие и сохраняет идентификатор попытки при обрыве связи.
private struct WorkspaceCalendarEditor: View {
    let source: WorkspaceCalendarSource
    let event: WorkspaceCalendarEvent?
    let saved: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var calendars: [MobileWritableCalendar] = []
    @State private var calendarID = ""
    @State private var participants: [WorkspaceCalendarParticipant] = []
    @State private var selectedParticipants: Set<String> = []
    @State private var canEdit = false
    @State private var participantFailure = false
    @State private var participantSearch = ""
    @State private var title = ""
    @State private var start: Date
    @State private var end: Date
    @State private var attemptID = UUID().uuidString
    @State private var uncertain = false
    @State private var busy = false
    @State private var failed = false

    init(source: WorkspaceCalendarSource, day: Date, event: WorkspaceCalendarEvent?, saved: @escaping () -> Void) {
        self.source = source
        self.event = event
        self.saved = saved
        _title = State(initialValue: event?.title ?? "")
        _start = State(initialValue: event?.startsAt ?? day)
        _end = State(initialValue: event?.endsAt ?? day.addingTimeInterval(3600))
        _calendarID = State(initialValue: event?.calendarID ?? "")
        _selectedParticipants = State(initialValue: Set(event?.participants ?? []))
        _canEdit = State(initialValue: event?.canEdit ?? false)
    }

    var body: some View {
        NavigationStack {
            Form {
                if event == nil {
                    Picker("Calendar", selection: $calendarID) {
                        ForEach(calendars, id: \.id) { calendar in Text(calendar.name).tag(calendar.id) }
                    }
                }
                TextField("Event title", text: $title)
                DatePicker("Starts", selection: $start)
                DatePicker("Ends", selection: $end)
                if event == nil || event?.updateParticipants != nil {
                    Section("Participants") {
                        TextField("Search participants", text: $participantSearch)
                        ForEach(participants.filter {
                            participantSearch.isEmpty || $0.name.localizedCaseInsensitiveContains(participantSearch)
                        }) { participant in
                            Button {
                                if selectedParticipants.contains(participant.id) {
                                    selectedParticipants.remove(participant.id)
                                } else {
                                    selectedParticipants.insert(participant.id)
                                }
                            } label: {
                                HStack {
                                    Text(verbatim: participant.name)
                                    Spacer()
                                    if selectedParticipants.contains(participant.id) { Image(systemName: "checkmark") }
                                }
                            }
                        }
                        ForEach(selectedParticipants.filter { id in !participants.contains(where: { $0.id.caseInsensitiveCompare(id) == .orderedSame }) }.sorted(), id: \.self) { id in
                            Button {
                                selectedParticipants.remove(id)
                            } label: {
                                HStack {
                                    Text(verbatim: id)
                                    Spacer()
                                    Image(systemName: "xmark")
                                }
                            }
                        }
                        if participantFailure {
                            Button("Try again") { Task { await loadParticipants() } }
                        }
                        if !selectedParticipants.isEmpty || event?.updateParticipants != nil {
                            Toggle("Participants can edit", isOn: $canEdit)
                        }
                    }
                }
                if failed {
                    Text(uncertain ? "Check the event before retrying." : "Couldn’t save event.")
                }
            }
            .disabled(busy || uncertain)
            .navigationTitle(event == nil ? "New event" : "Edit event")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        if uncertain { saved() }
                        dismiss()
                    }.disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(uncertain ? "Check again" : "Save") { Task { await save() } }
                        .disabled(busy || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                  || calendarID.isEmpty || end <= start || (uncertain && event != nil))
                }
            }
            .interactiveDismissDisabled(busy || uncertain)
            .task {
                if event == nil, let writable = source.writable {
                    do {
                        let rows = try await writable()
                        guard !Task.isCancelled else { return }
                        calendars = rows
                        calendarID = calendars.first(where: { $0.primary })?.id ?? calendars.first?.id ?? ""
                    } catch {
                        if !Task.isCancelled { failed = true }
                    }
                }
                guard !Task.isCancelled, event == nil || event?.updateParticipants != nil else { return }
                await loadParticipants()
            }
        }
    }

    /// Загружает участников текущего проекта для выбора в новой встрече.
    @MainActor private func loadParticipants() async {
        guard let load = source.participants else { return }
        participantFailure = false
        do {
            let rows = try await load()
            guard !Task.isCancelled else { return }
            participants = rows
        } catch {
            if !Task.isCancelled { participantFailure = true }
        }
    }

    /// Сверяет прежнюю попытку создания и обновляет день после подтверждения.
    private func save() async {
        guard !busy else { return }
        busy = true
        failed = false
        defer { busy = false }
        do {
            if let update = event?.updateParticipants {
                try await update(title, start, end, selectedParticipants.sorted(), canEdit)
            } else if let update = event?.update {
                try await update(title, start, end)
            } else if let create = source.create {
                try await create(attemptID, calendarID, title, start, end, uncertain,
                                 selectedParticipants.sorted(), canEdit)
            } else { return }
            dismiss()
            saved()
        } catch {
            failed = true
            if (error as? MobileCalendarError) == .UnknownOutcome { uncertain = true }
        }
    }
}
