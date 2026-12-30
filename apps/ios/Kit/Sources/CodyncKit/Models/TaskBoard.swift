import Foundation

/// All bots' current work as the Board tab shows it, the desktop's `boardColumns`: every column, also an empty one, but
/// *Didn't finish*, which shows only with a task in it. Unlike the Threads list, a bot-started task always shows where
/// it stands: that is what the page is for.
public struct TaskBoard<Row> {
    /// The columns, in the order they show: a task moves along them as it is worked.
    public enum Stage: String, CaseIterable, Sendable {
        case waiting, working, needsYou, unfinished, done

        /// Its heading (a phrase to look up).
        public var title: String {
            switch self {
            case .waiting: "Waiting"
            case .working: "Working"
            case .needsYou: "Needs you"
            case .unfinished: "Didn't finish"
            case .done: "Done"
            }
        }

        /// The column `task` stands in; an open plan waits for the user to start it, so it is never done.
        init(of task: WorkTask) {
            if task.planOpen && !task.status.isLive {
                self = .waiting
                return
            }
            self = switch task.status {
            case .waiting: .waiting
            case .working: .working
            case .needsYou: .needsYou
            case .failed, .stopped: .unfinished
            case .done: .done
            }
        }
    }

    public struct Card: Identifiable {
        /// The row's bot and the task: task ids are only unique within a bot.
        public let id: String
        public let of: Row
        public let task: WorkTask
    }

    public struct Column: Identifiable {
        public let stage: Stage
        public let cards: [Card]
        public var id: Stage { stage }
    }

    public let columns: [Column]
    public var isEmpty: Bool { columns.allSatisfy(\.cards.isEmpty) }

    /// `key` tells the rows apart. Waiting keeps each box's order (what starts next first); the others are by when a
    /// task last moved.
    public init(_ roster: [Row], key: (Row) -> String, bot: (Row) -> Bot) {
        let cards = roster.flatMap { of in bot(of).work.map { Card(id: "\(key(of))/\($0.id)", of: of, task: $0) } }
        columns = Stage.allCases.compactMap { stage in
            let mine = cards.filter { Stage(of: $0.task) == stage }
            if stage == .unfinished && mine.isEmpty { return nil }
            return Column(stage: stage, cards: stage == .waiting ? mine : mine.sorted { $0.task.lastActive > $1.task.lastActive })
        }
    }
}

public extension WorkTask {
    /// When it last moved: it ended, else it started, else it was added.
    var lastActive: Int64 { endedAt ?? startedAt ?? createdAt }
}
