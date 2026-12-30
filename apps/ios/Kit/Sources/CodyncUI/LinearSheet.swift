import CodyncKit
import SwiftUI

/// A computer's Linear connection: the user's API key, which that computer keeps, and whether threads move their
/// issues. The computer is the `BotStore` in the environment.
public struct LinearSheet: View {
    @Environment(BotStore.self) private var store
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Nil while loading.
    @State private var status: LinearStatus?
    @State private var key = ""
    @State private var busy = false
    @State private var error: String?
    @FocusState private var typing: Bool

    public init() {}

    public var body: some View {
        VStack(spacing: 0) {
            ModalHeader { Text(verbatim: "Linear") }
            CardForm {
                CardSection(footer: "Start threads from an issue, see a thread's issue beside it, and start routines when something happens in Linear.") {
                    if let status {
                        if status.connected { account(status) } else { entry }
                    } else if error == nil {
                        Spinner().frame(maxWidth: .infinity)
                    }
                    if let problem = error ?? status?.problemText {
                        Text(L10n.tr(problem)).font(.footnote).foregroundStyle(Palette.danger)
                            .fixedSize(horizontal: false, vertical: true)
                            .transition(.opacity)
                    }
                }
            }
            .animation(Motion.reduced(Motion.layout, reduceMotion), value: status)
            .animation(Motion.reduced(Motion.layout, reduceMotion), value: error)
        }
        .background(Palette.background)
        .task { await run { try await store.linearStatus() } }
    }

    @ViewBuilder private func account(_ status: LinearStatus) -> some View {
        HStack(spacing: Space.s10) {
            VStack(alignment: .leading, spacing: Space.s2) {
                Text(verbatim: status.workspace ?? "").foregroundStyle(Palette.text)
                Text(L10n.fill(L10n.tr("Connected as {name}"), ["name": status.user ?? ""])).font(.caption).foregroundStyle(Palette.tertiary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Button(L10n.tr("Disconnect")) { Task { await run { try await store.setLinearKey("") } } }
                .buttonStyle(.secondary)
                .disabled(busy)
        }
        SwitchRow("Move issues along with their threads",
                  detail: "In Progress when a thread starts on it, In Review with its pull request, Done once that is merged. Each pull request is linked in one comment.",
                  isOn: Binding(get: { status.sync }, set: { on in Task { await run { try await store.setLinearSync(on) } } }))
            .disabled(busy)
    }

    private var entry: some View {
        VStack(alignment: .leading, spacing: Space.s12) {
            HStack(spacing: Space.s8) {
                SecureField(L10n.tr("Linear API key"), text: $key, prompt: Text(verbatim: "lin_api_…"))
                    .plainTextInput()
                    .textFieldStyle(.plain)
                    .focused($typing)
                    .onSubmit(connect)
                if busy {
                    Spinner()
                } else {
                    Button(L10n.tr("Connect"), action: connect)
                        .buttonStyle(.primary)
                        .disabled(key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            Text(L10n.fill(L10n.tr("A personal API key, kept on {name}."), ["name": store.hostName]))
                .font(.footnote).foregroundStyle(Palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            WebLink("Create a key in Linear", url: LinearStatus.keyPage) { Analytics.shared.capture(.linkOpened(.linearKey)) }
                .font(.footnote)
        }
    }

    /// Drops the keyboard first: left up, it covers why Linear turned the key down.
    private func connect() {
        let key = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty, !busy else { return }
        typing = false
        Task { await run { try await store.setLinearKey(key) } }
    }

    /// Shows what `work` answers, or why it failed.
    private func run(_ work: () async throws -> LinearStatus) async {
        busy = true
        error = nil
        defer { busy = false }
        do {
            status = try await work()
            key = ""
        } catch {
            if !Task.isCancelled { self.error = error.localizedDescription }
        }
    }
}
