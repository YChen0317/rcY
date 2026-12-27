import CryptoKit
import Foundation

enum UpdateChecker {
    static func check(currentVersion: String, channel: UpdateChannel) async -> AppUpdatePhase {
        var next = URL(string: "https://api.github.com/repos/YChen0317/rcY/releases?per_page=100")
        var latest: AppReleaseInfo?
        var visited = Set<URL>()
        do {
            while let url = next {
                try Task.checkCancellation()
                guard visited.count < 100, visited.insert(url).inserted else { throw UpdateFailure.check }
                var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 10)
                request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
                request.setValue("RemoteControl-iOS", forHTTPHeaderField: "User-Agent")
                let (data, response) = try await metadata(request, limit: 16 * 1024 * 1024)
                if let candidate = try AppUpdateParser.latestIOSRelease(from: data, currentVersion: currentVersion,
                                                                         channel: channel).get() {
                    latest = AppUpdateParser.preferredRelease(latest, candidate)
                }
                next = nextPage(in: response.value(forHTTPHeaderField: "Link"))
            }
            return latest.map(AppUpdatePhase.available) ?? .upToDate
        } catch {
            return .failed(.check, nil)
        }
    }

    private static func nextPage(in linkHeader: String?) -> URL? {
        guard let link = linkHeader?.split(separator: ",").first(where: { $0.contains("rel=\"next\"") }),
              let start = link.firstIndex(of: "<"), let end = link.firstIndex(of: ">"), start < end,
              let url = URL(string: String(link[link.index(after: start)..<end])),
              url.scheme == "https", url.host == "api.github.com" else { return nil }
        return url
    }

    private static func metadata(_ request: URLRequest, limit: Int) async throws -> (Data, HTTPURLResponse) {
        let (file, response) = try await URLSession.shared.download(for: request)
        defer { try? FileManager.default.removeItem(at: file) }
        guard let response = response as? HTTPURLResponse, response.statusCode == 200,
              let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= limit
        else { throw UpdateFailure.download }
        return (try Data(contentsOf: file), response)
    }

    private static func expectedHash(_ release: AppReleaseInfo) async throws -> String {
        guard let url = release.checksumsURL, release.digest != nil else { throw UpdateFailure.verification }
        let request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        let (data, _) = try await metadata(request, limit: 64 * 1024)
        guard let hash = release.checksum(in: String(decoding: data, as: UTF8.self))
        else { throw UpdateFailure.verification }
        return hash
    }

    static func verify(_ url: URL, size: Int64, hash: String) throws -> Bool {
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        guard size > 0, try file.seekToEnd() == UInt64(size) else { return false }
        try file.seek(toOffset: 0)
        var sha = SHA256()
        while let data = try file.read(upToCount: 1024 * 1024), !data.isEmpty {
            try Task.checkCancellation()
            sha.update(data: data)
        }
        return sha.finalize().map { String(format: "%02x", $0) }.joined() == hash
    }

    // Only export a verified copy from the app's private cache. Apple's sideloading flow
    // requires the user to sign this unsigned IPA before installation.
    static func download(_ release: AppReleaseInfo) async -> AppUpdatePhase {
        do {
            let hash = try await expectedHash(release)
            let files = FileManager.default
            let cache = try files.url(for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
                .appendingPathComponent("rcY-updates", isDirectory: true)
            try files.createDirectory(at: cache, withIntermediateDirectories: true)
            let ipa = cache.appendingPathComponent(AppReleaseInfo.packageName)
            if files.fileExists(atPath: ipa.path), try verify(ipa, size: release.size, hash: hash) {
                return .ready(release, ipa)
            }
            let request = URLRequest(url: release.packageURL, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 60)
            let (file, response) = try await URLSession.shared.download(for: request)
            defer { try? files.removeItem(at: file) }
            guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw UpdateFailure.download }
            guard try verify(file, size: release.size, hash: hash) else { throw UpdateFailure.verification }
            try Task.checkCancellation()
            if files.fileExists(atPath: ipa.path) {
                _ = try files.replaceItemAt(ipa, withItemAt: file)
            } else {
                try files.moveItem(at: file, to: ipa)
            }
            return .ready(release, ipa)
        } catch {
            return .failed(error as? UpdateFailure ?? .download, release)
        }
    }
}
