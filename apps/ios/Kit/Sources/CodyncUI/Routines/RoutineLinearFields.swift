import CodyncKit
import SwiftUI

/// What in Linear starts the routine: the event, the team, and the status it comes to or the label it gets.
struct RoutineLinearFields: View {
    @Binding var schedule: RoutineScheduleDraft
    @Environment(BotStore.self) private var store
    @State private var choices = LinearChoices()
    @State private var error: String?

    private var event: LinearEvent { schedule.linearEvent.flatMap(LinearEvent.init(rawValue:)) ?? .assigned }
    private var team: String { schedule.linearTeam ?? "" }
    private var value: String { schedule.linearValue ?? "" }

    var body: some View {
        Group {
            ValueRow("When") {
                ChoicePicker(selection: Binding(get: { event }, set: { pick($0) }), options: LinearEvent.allCases.map { (id: $0, label: $0.label) })
            }
            ValueRow("Team") {
                names("Any team", chosen: team, choices.teams.map { (id: $0.key, name: $0.name) }, pick: pickTeam)
            }
            switch event {
            case .status:
                ValueRow("Status") { names("Any status", chosen: value, choices.statuses(of: team).map { (id: $0, name: $0) }) { schedule.linearValue = $0 } }
            case .labeled:
                ValueRow("Label") { names("Any label", chosen: value, choices.labels.map { (id: $0, name: $0) }) { schedule.linearValue = $0 } }
            case .assigned, .created, .commented:
                EmptyView()
            }
            if let error {
                Text(L10n.tr(error)).font(.caption).foregroundStyle(Palette.danger)
            }
        }
        .task {
            do { choices = try await store.linearChoices() }
            catch { if !Task.isCancelled { self.error = error.localizedDescription } }
        }
    }

    private func pick(_ event: LinearEvent) {
        schedule.linearEvent = event.rawValue
        schedule.linearValue = ""
    }

    /// A status the new team doesn't have would never come.
    private func pickTeam(_ team: String) {
        schedule.linearTeam = team
        if event == .status, !choices.statuses(of: team).contains(value) { schedule.linearValue = "" }
    }

    /// Picks one of the names a workspace gave its things, shown as they are, or any of them (an empty id). The one
    /// chosen stays listed before Linear's answer, and when Linear no longer has it.
    private func names(_ any: String, chosen: String, _ options: [(id: String, name: String)], pick: @escaping (String) -> Void) -> some View {
        let known = chosen.isEmpty || options.contains { $0.id == chosen }
        let all = [(id: "", name: L10n.tr(any))] + (known ? [] : [(id: chosen, name: chosen)]) + options
        return DropdownMenu {
            all.map { option in MenuItem(option.name, selected: option.id == chosen, verbatim: true) { pick(option.id) } }
        } label: {
            HStack(spacing: Space.s6) {
                Text(verbatim: all.first { $0.id == chosen }?.name ?? chosen).lineLimit(2).multilineTextAlignment(.leading)
                Image(systemName: "chevron.down").font(.caption2.weight(.semibold)).foregroundStyle(Palette.secondary)
            }
            .font(.body)
            .foregroundStyle(Palette.text)
            .outlinedPill()
        }
    }
}
