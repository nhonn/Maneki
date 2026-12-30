import CodyncKit
import Foundation

/// The computer's Linear connection: the user's API key is kept there, and every call to Linear is made there.
extension BotStore {
    /// Whether this computer can be connected to Linear; false before hello or on older hosts.
    public var hasLinear: Bool { hello?.linear == true }

    public func linearStatus() async throws -> LinearStatus {
        try await withLink(replay: true) { try await $0.linearStatus() }
    }

    /// Whether issues can be picked and routines started from Linear here. Unreadable is no: what needs it isn't offered.
    func linearConnected() async -> Bool {
        guard hasLinear else { return false }
        return (try? await linearStatus())?.connected == true
    }

    /// Connects Linear with the user's API key, which the computer checks; an empty one disconnects it.
    public func setLinearKey(_ key: String) async throws -> LinearStatus {
        try await withLink(replay: true) { try await $0.setLinearKey(key) }
    }

    /// Whether threads move their issues along.
    public func setLinearSync(_ enabled: Bool) async throws -> LinearStatus {
        try await withLink(replay: true) { try await $0.setLinearSync(enabled) }
    }

    /// Issues to start a thread from: the user's own open ones, or what `search` finds.
    func linearIssues(search: String) async throws -> [LinearIssue] {
        try await withLink(replay: true) { try await $0.linearIssues(search: search) }
    }

    /// The teams, statuses and labels a routine's Linear trigger can be about.
    func linearChoices() async throws -> LinearChoices {
        try await withLink(replay: true) { try await $0.linearChoices() }
    }
}
