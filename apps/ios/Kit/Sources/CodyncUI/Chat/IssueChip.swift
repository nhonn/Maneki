import CodyncKit
import SwiftUI

extension LinearIssue {
    /// Its status's glyph (`IssueIcons.xcassets`, drawn as a template), the same paths as the desktop's
    /// `issue-glyphs.ts`.
    var glyph: Image {
        let name = switch statusType {
        case .triage, .backlog: "backlog"
        case .unstarted: "unstarted"
        case .started: "started"
        case .completed: "completed"
        case .canceled, .duplicate: "canceled"
        }
        return Image("issue-\(name)", bundle: .module)
    }

    /// Its glyph's color: the status's own in Linear.
    var tint: Color { statusHex.map { Color(hex: $0) } ?? Palette.tertiary }
}

/// The mark of an issue's status, in its color in Linear (the desktop's `IssueGlyph`).
struct IssueGlyph: View {
    let issue: LinearIssue
    var size: CGFloat

    var body: some View {
        issue.glyph
            .resizable()
            .scaledToFit()
            .frame(width: size, height: size)
            .foregroundStyle(issue.tint)
    }
}

/// The Linear issue a thread works on, in its bar before its pull request: its status's mark, nothing else; its name and
/// status are in its label. A tap opens it in the browser, or in Linear's app.
struct IssueChip: View {
    let issue: LinearIssue
    @Environment(\.openURL) private var openURL

    var body: some View {
        Button {
            openURL.open(issue.url, as: .linearIssue)
        } label: {
            IssueGlyph(issue: issue, size: 18)
        }
        .accessibilityLabel(issue.label { L10n.tr($0) })
        .accessibilityIdentifier("thread-issue")
    }
}

/// In a Threads row, before its pull request's mark. A tap opens the issue, not the thread; VoiceOver reaches it through
/// the row's menu (Open Linear issue).
struct IssueRowMark: View {
    let issue: LinearIssue
    @Environment(\.openURL) private var openURL

    var body: some View {
        Button {
            openURL.open(issue.url, as: .linearIssue)
        } label: {
            IssueGlyph(issue: issue, size: 15)
                .padding(Space.s4)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHidden(true)
        .accessibilityIdentifier("thread-row-issue")
    }
}
