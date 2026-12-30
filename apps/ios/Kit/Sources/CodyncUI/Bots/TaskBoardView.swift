import CodyncKit
import SwiftUI

/// The Board tab's columns, the desktop's Board page: a column of task cards per status, side by side, each card with
/// the bot that handles it. The columns scroll sideways, one at a time; each scrolls its own cards.
public struct TaskBoardView: View {
    let board: TaskBoard<RosterItem>
    let open: (RosterItem, WorkTask) -> Void

    private static let columnWidth: CGFloat = 280

    public init(board: TaskBoard<RosterItem>, open: @escaping (RosterItem, WorkTask) -> Void) {
        self.board = board
        self.open = open
    }

    public var body: some View {
        ScrollView(.horizontal) {
            HStack(alignment: .top, spacing: Space.s12) {
                ForEach(board.columns) { column($0) }
            }
            .scrollTargetLayout()
        }
        .contentMargins(.horizontal, Space.s16, for: .scrollContent)
        .scrollTargetBehavior(.viewAligned)
        .scrollIndicators(.hidden)
        .padding(.vertical, Space.s8)
        .background(Palette.background)
    }

    private func column(_ column: TaskBoard<RosterItem>.Column) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: Space.s6) {
                Text(L10n.tr(column.stage.title))
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(column.stage == .needsYou && !column.cards.isEmpty ? Palette.warning : Palette.secondary)
                Text("\(column.cards.count)").font(.subheadline).foregroundStyle(Palette.tertiary)
            }
            .padding(.horizontal, Space.s14)
            .padding(.vertical, Space.s12)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            ScrollView {
                LazyVStack(spacing: Space.s8) {
                    ForEach(column.cards) { card($0, in: column.stage) }
                }
                .padding([.horizontal, .bottom], Space.s8)
            }
        }
        .frame(width: Self.columnWidth)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Palette.surface, in: RoundedRectangle(cornerRadius: Radius.l, style: .continuous))
    }

    /// One task: its title, how it stands where that says more than its column, then its bot, its issue and pull
    /// request, and when it last moved.
    private func card(_ card: TaskBoard<RosterItem>.Card, in stage: TaskBoard<RosterItem>.Stage) -> some View {
        let (task, bot) = (card.task, card.of.bot)
        let line = task.line()
        return VStack(alignment: .leading, spacing: Space.s6) {
            Text(task.title).font(.body.weight(.medium)).foregroundStyle(Palette.text).lineLimit(2)
            if line != L10n.tr(stage.title) {
                Text(line).font(.subheadline).foregroundStyle(Palette.secondary).lineLimit(2)
            }
            HStack(spacing: Space.s6) {
                if bot.plain { NoBotAvatar(size: 20) } else { BotAvatar(bot: bot, size: 20, animated: false) }
                Text(bot.plain ? L10n.tr("No bot") : bot.name).font(.subheadline).foregroundStyle(Palette.secondary).lineLimit(1)
                Spacer(minLength: Space.s8)
                if let issue = task.issue { IssueRowMark(issue: issue) }
                if let pr = task.pr { PullRowMark(pr: pr) }
                Text(RelativeTime.day(Date(milliseconds: task.lastActive))).font(.caption).foregroundStyle(Palette.tertiary)
            }
        }
        .multilineTextAlignment(.leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(Space.s12)
        .background(Palette.field, in: RoundedRectangle(cornerRadius: Radius.m, style: .continuous))
        .contentShape(Rectangle())
        .onTapGesture { open(card.of, task) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { open(card.of, task) }
        .accessibilityIdentifier("board-card")
    }
}
