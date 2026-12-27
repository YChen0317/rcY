import Foundation

enum UpdateChannel: String, Sendable {
    case stable = "Stable"
    case prerelease = "Pre-release"
}

struct AppReleaseInfo: Equatable, Sendable {
    static let legacyPackageName = "remote-control-ios-unsigned.ipa"

    let tag: String
    let version: String
    let notes: String
    let htmlURL: URL
    let packageURL: URL
    var packageName: String { packageURL.lastPathComponent }
    let size: Int64
    let digest: String?
    let checksumsURL: URL?

    private static func validSHA256(_ value: String) -> Bool {
        value.utf8.count == 64 && value.utf8.allSatisfy {
            (48...57).contains($0) || (97...102).contains($0) || (65...70).contains($0)
        }
    }

    func checksum(in manifest: String) -> String? {
        guard let digest, digest.hasPrefix("sha256:") else { return nil }
        let expected = String(digest.dropFirst("sha256:".count)).lowercased()
        guard Self.validSHA256(expected) else { return nil }
        let matches = manifest.split(whereSeparator: \.isNewline).filter { $0.hasSuffix("  " + packageName) }
        guard matches.count == 1, let line = matches.first else { return nil }
        let hash = line.dropLast(2 + packageName.count).lowercased()
        return hash == expected ? hash : nil
    }
}

enum AppUpdatePhase: Equatable, Sendable {
    case idle
    case checking
    case upToDate
    case available(AppReleaseInfo)
    case downloading(AppReleaseInfo)
    case ready(AppReleaseInfo, URL)
    case failed(UpdateFailure, AppReleaseInfo?)

    var release: AppReleaseInfo? {
        switch self {
        case .available(let release), .downloading(let release), .ready(let release, _): return release
        case .failed(_, let release): return release
        default: return nil
        }
    }
}

enum UpdateFailure: Error, Equatable {
    case check, download, verification
}

enum AppUpdateParseError: Error, Equatable {
    case invalidJSON
    case invalidCurrentVersion
}

enum AppUpdateParser {
    private struct Asset: Decodable {
        let name: String
        let size: Int64
        let digest: String?
    }

    private struct Release: Decodable {
        let tagName: String
        let draft: Bool
        let prerelease: Bool
        let assets: [Asset]?
        let body: String?
        let htmlURL: String?

        enum CodingKeys: String, CodingKey {
            case tagName = "tag_name", draft, prerelease, assets, body, htmlURL = "html_url"
        }
    }

    private static func components(_ version: String) -> [Substring]? {
        var base = version[...]
        if base.hasPrefix("ios-v") { base = base.dropFirst(5) }
        else if base.hasPrefix("v") { base = base.dropFirst() }
        let parts = base.prefix { $0 != "-" && $0 != "+" }
            .split(separator: ".", omittingEmptySubsequences: false)
        guard !parts.isEmpty, parts.allSatisfy({ !$0.isEmpty && $0.utf8.allSatisfy { (48...57).contains($0) } })
        else { return nil }
        return parts.map { $0.drop(while: { $0 == "0" }) }
    }

    private static func prereleaseIds(_ version: String) -> [Substring] {
        var base = version[...]
        if base.hasPrefix("ios-v") { base = base.dropFirst(5) }
        else if base.hasPrefix("v") { base = base.dropFirst() }
        let noBuild = base.prefix { $0 != "+" }
        guard let dash = noBuild.firstIndex(of: "-") else { return [] }
        let raw = noBuild[noBuild.index(after: dash)...]
        return raw.isEmpty ? [] : raw.split(separator: ".", omittingEmptySubsequences: false)
    }

    private static func compareUnsigned(_ lhs: Substring, _ rhs: Substring) -> Int {
        let a = lhs.drop(while: { $0 == "0" }), b = rhs.drop(while: { $0 == "0" })
        if a.count != b.count { return a.count < b.count ? -1 : 1 }
        return a == b ? 0 : (a < b ? -1 : 1)
    }

    static func compareVersions(_ lhs: String, _ rhs: String) -> Int {
        let left = components(lhs) ?? [], right = components(rhs) ?? []
        for i in 0..<max(left.count, right.count) {
            let a: Substring = i < left.count ? left[i] : ""
            let b: Substring = i < right.count ? right[i] : ""
            if a.count != b.count { return a.count < b.count ? -1 : 1 }
            if a != b { return a < b ? -1 : 1 }
        }
        let lPre = prereleaseIds(lhs), rPre = prereleaseIds(rhs)
        if lPre.isEmpty && rPre.isEmpty { return 0 }
        if lPre.isEmpty { return 1 }
        if rPre.isEmpty { return -1 }
        for i in 0..<min(lPre.count, rPre.count) {
            let a = lPre[i], b = rPre[i]
            let aNum = !a.isEmpty && a.utf8.allSatisfy { (48...57).contains($0) }
            let bNum = !b.isEmpty && b.utf8.allSatisfy { (48...57).contains($0) }
            let ord: Int
            if aNum && bNum { ord = compareUnsigned(a, b) }
            else if aNum != bNum { ord = aNum ? -1 : 1 }
            else { ord = a == b ? 0 : (a < b ? -1 : 1) }
            if ord != 0 { return ord }
        }
        return lPre.count == rPre.count ? 0 : (lPre.count < rPre.count ? -1 : 1)
    }

    // Keep supporting the older two-component iOS marketing versions.
    private static let versionPattern = #"\A[0-9]+(?:\.[0-9]+){1,2}"#
        + #"(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?"#
        + #"(?:\+[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?\z"#

    static func latestIOSRelease(from releasesJSON: Data, currentVersion: String,
                                 channel: UpdateChannel = .stable) -> Result<AppReleaseInfo?, AppUpdateParseError> {
        guard let releases = try? JSONDecoder().decode([Release].self, from: releasesJSON) else {
            return .failure(.invalidJSON)
        }
        guard components(currentVersion) != nil else { return .failure(.invalidCurrentVersion) }
        var latest: AppReleaseInfo?
        for release in releases where !release.draft {
            let tag = release.tagName
            let version = String(tag.dropFirst(tag.hasPrefix("ios-v") ? 5 : 1))
            // Only the iOS and combined release jobs produce an arm64 IPA.
            // These two legacy rcY tags predate independent version numbering.
            guard tag.hasPrefix("ios-v") || tag.hasPrefix("v"),
                  version != "1.4.0-rc.1", version != "1.4.0-rc.2",
                  version.range(of: versionPattern, options: .regularExpression) != nil,
                  channel == .prerelease || (!release.prerelease && prereleaseIds(version).isEmpty),
                  compareVersions(version, currentVersion) > 0,
                  let assets = release.assets,
                  let package = assets.first(where: { $0.name == "rcY-v\(version)-ios-arm64-unsigned.ipa" })
                      ?? assets.first(where: { $0.name == AppReleaseInfo.legacyPackageName }),
                  (1...512 * 1024 * 1024).contains(package.size),
                  let page = URL(string: "https://github.com/YChen0317/rcY/releases/tag/\(tag)"),
                  let link = release.htmlURL.flatMap(URL.init(string:)), link.scheme == page.scheme,
                  link.host == page.host, link.path == page.path,
                  let base = URL(string: "https://github.com/YChen0317/rcY/releases/download/\(tag)/")
            else { continue }
            let candidate = AppReleaseInfo(tag: tag, version: version, notes: release.body ?? "", htmlURL: page,
                                           packageURL: base.appendingPathComponent(package.name),
                                           size: package.size, digest: package.digest,
                                           checksumsURL: assets.contains { $0.name == "SHA256SUMS" }
                                               ? base.appendingPathComponent("SHA256SUMS") : nil)
            latest = preferredRelease(latest, candidate)
        }
        return .success(latest)
    }

    static func preferredRelease(_ current: AppReleaseInfo?, _ candidate: AppReleaseInfo) -> AppReleaseInfo {
        guard let current else { return candidate }
        return compareVersions(candidate.version, current.version) > 0 ? candidate : current
    }
}
