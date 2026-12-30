import Foundation

/// A Linear issue as its host last read it: a thread's (`work[].issue`), or one to start a thread from
/// (`linearIssues`). The same words as the desktop's `shared/linear.ts`.
public struct LinearIssue: Codable, Hashable, Identifiable, Sendable {
    /// The kinds of status Linear has.
    public enum StatusType: String, Codable, Sendable {
        case triage, backlog, unstarted, started, completed, canceled, duplicate
    }

    public var id: String
    /// Its name, `ENG-123`.
    public var identifier: String
    public var title: String
    public var url: URL
    /// Its status as its team calls it: shown as written, never translated.
    public var statusName: String
    public var statusType: StatusType
    /// Its status's color in Linear (`#rrggbb`); nil when the host gave none.
    public var statusColor: String?

    /// Unreadable without its names or an https link; a kind of status Linear added since reads as `unstarted`.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        identifier = try c.decode(String.self, forKey: .identifier)
        title = try c.decode(String.self, forKey: .title)
        url = try c.decode(URL.self, forKey: .url)
        guard url.scheme == "https" else {
            throw DecodingError.dataCorruptedError(forKey: .url, in: c, debugDescription: "only an https link opens")
        }
        statusName = try c.decode(String.self, forKey: .statusName)
        statusType = (try? c.decode(StatusType.self, forKey: .statusType)) ?? .unstarted
        statusColor = (try? c.decodeIfPresent(String.self, forKey: .statusColor)) ?? nil
    }

    /// `statusColor` as a number; nil for none, or one that isn't a color.
    public var statusHex: UInt32? {
        guard let statusColor, statusColor.count == 7, statusColor.first == "#" else { return nil }
        return UInt32(statusColor.dropFirst(), radix: 16)
    }

    /// What its mark says to a screen reader: "Linear issue ENG-12, In Progress".
    public func label(_ tr: (String) -> String) -> String {
        L10n.fill(tr("Linear issue {name}, {state}"), ["name": identifier, "state": statusName])
    }
}

/// A computer's Linear connection (`linearStatus`, and what `setLinearKey` and `setLinearSync` answer).
public struct LinearStatus: Decodable, Equatable, Sendable {
    public var connected: Bool
    /// Whose key it is, and their workspace.
    public var user: String?
    public var workspace: String?
    /// Threads move their issues.
    public var sync: Bool
    /// Why Linear can't be read, or written to (`refused`), now.
    public var problem: String?

    /// What to say of the problem: a phrase to look up. Nil when all is well, or for one a newer host has.
    public var problemText: String? {
        switch problem {
        case "signedOut": "Linear no longer accepts this key. Connect again with a new one."
        case "rateLimited": "Linear asked for a pause. Codync goes on in a few minutes."
        case "locked": "The key is in a locked credential store. Unlock it on this computer."
        case "unreachable": "Linear can't be reached. Codync keeps trying."
        case "refused": "Linear refused to change an issue. Check that your key may write."
        default: nil
        }
    }

    /// Where a user makes a personal API key.
    public static let keyPage = URL(string: "https://linear.app/settings/account/security")!
}

/// What a routine's Linear trigger can be about (`linearChoices`).
public struct LinearChoices: Decodable, Equatable, Sendable {
    public struct Team: Decodable, Equatable, Sendable {
        public var key: String
        public var name: String
        public var statuses: [String]
    }

    public var teams: [Team] = []
    public var labels: [String] = []

    public init() {}

    /// The statuses of team `key`, or of every team with none, each name once.
    public func statuses(of key: String) -> [String] {
        var seen: Set<String> = []
        return teams.filter { key.isEmpty || $0.key == key }.flatMap(\.statuses).filter { seen.insert($0).inserted }
    }
}

/// What in Linear starts a routine, as the editor offers it.
public enum LinearEvent: String, CaseIterable, Sendable {
    case assigned = "issue.assigned"
    case created = "issue.created"
    case status = "issue.status"
    case labeled = "issue.labeled"
    case commented = "comment.created"

    /// Its words: a phrase to look up.
    public var label: String {
        switch self {
        case .assigned: "Issue assigned to me"
        case .created: "New issue"
        case .status: "Status changes"
        case .labeled: "Label added"
        case .commented: "New comment"
        }
    }
}

extension HostClient {
    public func linearStatus() async throws -> LinearStatus { try await call("linearStatus") }

    /// Connects Linear with the user's API key, which the computer checks and keeps; an empty one disconnects it.
    public func setLinearKey(_ key: String) async throws -> LinearStatus {
        struct Body: Encodable { let key: String }
        return try await call("setLinearKey", Body(key: key))
    }

    /// Whether threads move their issues along (In Progress, In Review, Done).
    public func setLinearSync(_ enabled: Bool) async throws -> LinearStatus {
        struct Body: Encodable { let enabled: Bool }
        return try await call("setLinearSync", Body(enabled: enabled))
    }

    /// Issues to start a thread from: the user's own open ones, or what `search` finds.
    public func linearIssues(search: String) async throws -> [LinearIssue] {
        struct Body: Encodable { let search: String }
        struct Found: Decodable { let issues: [Lenient<LinearIssue>] }
        let found: Found = try await call("linearIssues", Body(search: search))
        return found.issues.compactMap(\.value)
    }

    /// The teams, statuses and labels a routine's Linear trigger can be about.
    public func linearChoices() async throws -> LinearChoices { try await call("linearChoices") }
}
