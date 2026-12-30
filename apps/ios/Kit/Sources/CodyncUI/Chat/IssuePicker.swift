import CodyncKit
import SwiftUI

/// The Linear issue a new thread starts from: the user's own open ones, or what a search finds.
struct IssuePicker: View {
    let picked: LinearIssue?
    let onPick: (LinearIssue?) -> Void
    @Environment(BotStore.self) private var store
    @State private var search = ""
    /// Nil until the first answer; a later search keeps showing the last one's until its own comes.
    @State private var issues: [LinearIssue]?
    @State private var error: String?

    private var query: String { search.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(spacing: 0) {
            ModalHeader("Start from a Linear issue")
            SearchField("Search issues", text: $search)
                .padding(.horizontal, Space.s20)
                .padding(.bottom, Space.s12)
            ScrollView {
                VStack(spacing: Space.s12) {
                    if let error {
                        Text(L10n.tr(error)).font(.callout).foregroundStyle(Palette.danger)
                    }
                    if let issues { list(issues) } else { Spinner() }
                }
                .frame(maxWidth: .infinity)
                .padding(.horizontal, Space.s20)
                .padding(.bottom, Space.s20)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .font(.body)
        .background(Palette.background)
        .animation(Motion.layout, value: issues)
        .task(id: query) { await find(query) }
    }

    @ViewBuilder private func list(_ issues: [LinearIssue]) -> some View {
        if issues.isEmpty, error == nil {
            Text(L10n.tr(query.isEmpty ? "No open issues are assigned to you. Search for others." : "No issues found."))
                .foregroundStyle(Palette.secondary)
                .multilineTextAlignment(.center)
                .padding(.top, Space.s8)
        }
        if picked != nil || !issues.isEmpty {
            LazyVStack(alignment: .leading, spacing: 0) {
                if picked != nil {
                    Button { onPick(nil) } label: {
                        Text(L10n.tr("No issue")).foregroundStyle(Palette.secondary).pickerRow()
                    }
                    .buttonStyle(PressScale())
                }
                ForEach(issues) { issue in
                    if picked != nil || issue != issues.first { Hairline().padding(.horizontal, Space.s16) }
                    row(issue)
                }
            }
            .background(Palette.surface, in: RoundedRectangle(cornerRadius: Radius.l, style: .continuous))
        }
    }

    private func row(_ issue: LinearIssue) -> some View {
        Button { onPick(issue) } label: {
            HStack(spacing: Space.s10) {
                IssueGlyph(issue: issue, size: 16)
                VStack(alignment: .leading, spacing: Space.s2) {
                    Text(verbatim: issue.title).foregroundStyle(Palette.text).lineLimit(2).multilineTextAlignment(.leading)
                    Text(verbatim: "\(issue.identifier) · \(issue.statusName)").font(.caption).foregroundStyle(Palette.tertiary).lineLimit(1)
                }
                Spacer(minLength: Space.s8)
                Image(systemName: "checkmark").font(.callout.weight(.semibold)).foregroundStyle(Palette.accent)
                    .opacity(issue.id == picked?.id ? 1 : 0)
            }
            .pickerRow()
        }
        .buttonStyle(PressScale())
        .accessibilityAddTraits(issue.id == picked?.id ? .isSelected : [])
    }

    /// Asks once typing pauses; another letter cancels it.
    private func find(_ query: String) async {
        do {
            if !query.isEmpty { try await Task.sleep(for: .milliseconds(300)) }
            let found = try await store.linearIssues(search: query)
            guard !Task.isCancelled else { return }
            issues = found
            error = nil
        } catch {
            guard !Task.isCancelled else { return }
            issues = []
            self.error = error.localizedDescription
        }
    }
}

private extension View {
    /// A row's padding and tap area, full width.
    func pickerRow() -> some View {
        frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, Space.s16)
            .padding(.vertical, Space.s14)
            .contentShape(Rectangle())
    }
}
