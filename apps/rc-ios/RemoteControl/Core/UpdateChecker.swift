import CryptoKit
import Darwin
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

    // The share sheet can retain its URL across channel changes. A late worker
    // must never replace the contents of another release's verified URL.
    static func cachedPackage(in cache: URL, hash: String, packageName: String) throws -> URL {
        let folder = cache.appendingPathComponent(hash, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder.appendingPathComponent(packageName)
    }

    // Rename within one directory so a failed replacement leaves the previous IPA intact.
    static func publish(_ file: URL, to ipa: URL) throws {
        guard rename(file.path, ipa.path) == 0 else { throw UpdateFailure.download }
    }

    // Only export a verified copy from the app's private cache. Apple's sideloading flow
    // requires the user to sign this unsigned IPA before installation.
    static func download(_ release: AppReleaseInfo) async -> AppUpdatePhase {
        do {
            let hash = try await expectedHash(release)
            let files = FileManager.default
            let cache = try files.url(for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
                .appendingPathComponent("rcY-updates", isDirectory: true)
            let ipa = try cachedPackage(in: cache, hash: hash, packageName: release.packageName)
            if files.fileExists(atPath: ipa.path), try verify(ipa, size: release.size, hash: hash) {
                return .ready(release, ipa)
            }
            let request = URLRequest(url: release.packageURL, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 60)
            let (file, response) = try await URLSession.shared.download(for: request)
            defer { try? files.removeItem(at: file) }
            guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw UpdateFailure.download }
            // URLSession can stage the download on a different volume. Verify the
            // actual bytes in the destination directory before the atomic rename.
            let stage = ipa.deletingLastPathComponent().appendingPathComponent(UUID().uuidString)
            try files.moveItem(at: file, to: stage)
            defer { try? files.removeItem(at: stage) }
            guard try verify(stage, size: release.size, hash: hash) else { throw UpdateFailure.verification }
            try Task.checkCancellation()
            try publish(stage, to: ipa)
            return .ready(release, ipa)
        } catch {
            return .failed(error as? UpdateFailure ?? .download, release)
        }
    }
}
