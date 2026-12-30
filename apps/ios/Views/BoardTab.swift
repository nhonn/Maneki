import CodyncKit
import CodyncUI
import SwiftUI

/// The Board tab, the desktop's Board page: the current tasks of the bots on the computers the Bots tab shows, in a
/// column per status. A tap pushes the task's thread chat over the board; a task no thread has taken opens its bot's
/// chat (on the Bots tab) at its card when it needs the user, else the bot's details.
struct BoardTab: View {
    /// Without older threads: the board shows current work.
    let roster: [RosterItem]
    @Environment(AppStore.self) private var app
    @Environment(AccountStore.self) private var accounts
    @AppStorage("hiddenComputers") private var hiddenComputers = ""
    /// The thread pushed over the board.
    @State private var thread: ThreadTarget?

    var body: some View {
        let board = TaskBoard(roster, key: { "\($0.ref.computerId)/\($0.ref.botId)" }, bot: \.bot)
        NavigationStack {
            Group {
                if board.isEmpty {
                    EmptyState(title: "No tasks right now", systemImage: "rectangle.split.3x1",
                               message: "Tasks your bots work on show up here.")
                } else {
                    TaskBoardView(board: board, open: open)
                }
            }
            .background(Palette.background)
            .threadChat($thread, store: { accounts.store(for: $0.ref.computerId) })
            .listTitle(L10n.tr("Board"), over: .words(accounts.connectionSummary(hidden: hiddenComputers)))
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { AccountSwitcherButton() }
                ToolbarItem(placement: .topBarTrailing) {
                    ComputerFilterHeader(accounts: accounts, hidden: $hiddenComputers, manage: { app.showComputers = true }) { EmptyView() }
                }
            }
        }
    }

    private func open(_ item: RosterItem, _ task: WorkTask) {
        if task.thread != nil {
            thread = ThreadTarget(of: item, task: task)
            return
        }
        // The box of threads without a bot has no chat or details.
        guard !item.bot.plain else { return }
        let store = accounts.store(for: item.ref.computerId)
        if task.status == .needsYou {
            if task.asksInChat { store?.requestCard(of: item.bot.id, task: task) }
        } else {
            store?.requestDetails(of: item.bot.id)
        }
        accounts.selection = item.ref
    }
}
