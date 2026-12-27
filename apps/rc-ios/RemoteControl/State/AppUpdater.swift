import Combine
import Foundation

@MainActor
final class AppUpdater: ObservableObject {
    @Published private(set) var channel: UpdateChannel
    @Published private(set) var automaticDownload: Bool
    @Published private(set) var phase: AppUpdatePhase = .idle
    @Published private(set) var deferred = false

    private let currentVersion: String
    private let defaults: UserDefaults
    private let fetch: (String, UpdateChannel) async -> AppUpdatePhase
    private let fetchPackage: (AppReleaseInfo) async -> AppUpdatePhase
    private(set) var work: Task<Void, Never>?
    private var reminder: Task<Void, Never>?

    init(currentVersion: String, defaults: UserDefaults = .standard,
         fetch: @escaping (String, UpdateChannel) async -> AppUpdatePhase = UpdateChecker.check,
         fetchPackage: @escaping (AppReleaseInfo) async -> AppUpdatePhase = UpdateChecker.download) {
        self.fetch = fetch
        self.fetchPackage = fetchPackage
        self.currentVersion = currentVersion
        self.defaults = defaults
        channel = UpdateChannel(rawValue: defaults.string(forKey: "update_channel") ?? "") ?? .stable
        automaticDownload = defaults.bool(forKey: "update_auto_download")
    }

    func setChannel(_ value: UpdateChannel) {
        guard channel != value else { return }
        channel = value
        defaults.set(value.rawValue, forKey: "update_channel")
        check()
    }

    func setAutomaticDownload(_ value: Bool) {
        automaticDownload = value
        defaults.set(value, forKey: "update_auto_download")
        if value, case .available = phase {
            download()
        } else if !value, case .downloading(let release) = phase {
            work?.cancel()
            phase = .available(release)
        }
    }

    func check() {
        work?.cancel()
        reminder?.cancel()
        phase = .checking
        deferred = false
        work = Task { [weak self, currentVersion, channel, fetch] in
            let result = await fetch(currentVersion, channel)
            // Cancelling a task alone doesn't stop a completed result from another channel.
            guard let self, !Task.isCancelled else { return }
            self.phase = result
            guard let release = result.release else { return }
            if let delay = self.reminderDelay(for: release.version) {
                self.waitForReminder(delay)
            } else if self.automaticDownload {
                self.phase = .downloading(release)
                await self.fetchAndVerify(release)
            }
        }
    }

    func download() {
        guard let release = phase.release else { return }
        reminder?.cancel()
        if defaults.string(forKey: "update_later_version") == release.version {
            defaults.removeObject(forKey: "update_later_version")
            defaults.removeObject(forKey: "update_later_until")
        }
        deferred = false
        work?.cancel()
        phase = .downloading(release)
        work = Task { [weak self] in await self?.fetchAndVerify(release) }
    }

    private func fetchAndVerify(_ release: AppReleaseInfo) async {
        let result = await fetchPackage(release)
        guard !Task.isCancelled else { return }
        phase = result
    }

    func remindLater() {
        guard let release = phase.release else { return }
        if case .downloading = phase {
            work?.cancel()
            phase = .available(release)
        }
        let delay: TimeInterval = 24 * 60 * 60
        defaults.set(release.version, forKey: "update_later_version")
        defaults.set(Date().addingTimeInterval(delay), forKey: "update_later_until")
        waitForReminder(delay)
    }

    private func reminderDelay(for version: String) -> TimeInterval? {
        guard defaults.string(forKey: "update_later_version") == version,
              let date = defaults.object(forKey: "update_later_until") as? Date,
              date > Date() else { return nil }
        return min(24 * 60 * 60, max(0, date.timeIntervalSinceNow))
    }

    private func waitForReminder(_ delay: TimeInterval) {
        reminder?.cancel()
        deferred = true
        reminder = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.check()
        }
    }
}
