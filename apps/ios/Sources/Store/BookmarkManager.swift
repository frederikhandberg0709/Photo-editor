import Foundation

/// A live security-scoped access grant. Access stops when `end()` is called or the token is
/// released, so holding a token is the only thing keeping a card/drive/Files URL readable.
///
/// `startAccessingSecurityScopedResource` is reference counted by the system, so several tokens for
/// the same URL (e.g. the Import browser and a running background import) nest safely.
final class SecurityScopedAccess {
    let url: URL
    /// `false` for URLs that are not security scoped (app container, temp files). Access still works.
    let isSecurityScoped: Bool
    private var isActive = true
    private let lock = NSLock()

    init(url: URL) {
        self.url = url
        self.isSecurityScoped = url.startAccessingSecurityScopedResource()
    }

    func end() {
        lock.lock()
        defer { lock.unlock() }
        guard isActive else { return }
        isActive = false
        if isSecurityScoped {
            url.stopAccessingSecurityScopedResource()
        }
    }

    deinit {
        end()
    }
}

/// Persists security-scoped bookmarks for folders on memory cards, external USB-C drives, and
/// Files locations so photographers can re-open a recent source without re-picking it, and wraps
/// every file access in `startAccessingSecurityScopedResource` / `stopAccessingSecurityScopedResource`.
final class BookmarkManager {
    enum LocationKind: String, Codable {
        case memoryCard
        case externalDrive
        case files

        var systemImage: String {
            switch self {
            case .memoryCard: return "sdcard"
            case .externalDrive: return "externaldrive"
            case .files: return "folder"
            }
        }

        var title: String {
            switch self {
            case .memoryCard: return "Memory Card"
            case .externalDrive: return "External Drive"
            case .files: return "Folder"
            }
        }
    }

    struct Location: Codable, Hashable, Identifiable {
        let id: UUID
        var displayName: String
        var kind: LocationKind
        var bookmark: Data
        /// Last resolved path, used only for de-duplication (never for access).
        var lastKnownPath: String
        var lastUsedAt: Date
    }

    enum BookmarkError: LocalizedError {
        case unknownLocation
        case unavailable(String)

        var errorDescription: String? {
            switch self {
            case .unknownLocation:
                return "This location is no longer remembered."
            case .unavailable(let name):
                return "“\(name)” isn’t connected. Insert the card or drive and try again."
            }
        }
    }

    static let maxRecentLocations = 12
    static let didChange = Notification.Name("BookmarkManager.didChange")

    let storeURL: URL
    private(set) var locations: [Location] = []
    private let queue = DispatchQueue(label: "org.photoeditor.bookmarks")

    init(storeURL: URL) {
        self.storeURL = storeURL
        load()
    }

    /// Most recently used first.
    var recentLocations: [Location] {
        locations.sorted { $0.lastUsedAt > $1.lastUsedAt }
    }

    // MARK: - Access

    /// Starts security-scoped access to `url`. Keep the returned token alive while reading.
    func beginAccess(to url: URL) -> SecurityScopedAccess {
        SecurityScopedAccess(url: url)
    }

    /// Runs `body` with security-scoped access to `url`, always balancing start/stop.
    func withAccess<T>(to url: URL, _ body: () throws -> T) rethrows -> T {
        let access = SecurityScopedAccess(url: url)
        defer { access.end() }
        return try body()
    }

    // MARK: - Persistence

    /// Remembers a picked folder. Call while holding access to `url` (bookmark creation requires it).
    @discardableResult
    func remember(folder url: URL) throws -> Location {
        let bookmark = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        let path = url.standardizedFileURL.path
        let kind = Self.classify(url)
        let name = Self.displayName(for: url, kind: kind)
        if let index = locations.firstIndex(where: { $0.lastKnownPath == path }) {
            locations[index].bookmark = bookmark
            locations[index].displayName = name
            locations[index].kind = kind
            locations[index].lastUsedAt = Date()
            save()
            return locations[index]
        }
        let location = Location(id: UUID(), displayName: name, kind: kind, bookmark: bookmark, lastKnownPath: path, lastUsedAt: Date())
        locations.append(location)
        trimToLimit()
        save()
        return location
    }

    /// Resolves a remembered location to a URL, refreshing stale bookmarks. Throws
    /// `BookmarkError.unavailable` when the card/drive is not currently mounted.
    func resolve(_ id: UUID) throws -> URL {
        guard let index = locations.firstIndex(where: { $0.id == id }) else {
            throw BookmarkError.unknownLocation
        }
        var isStale = false
        let url: URL
        do {
            url = try URL(resolvingBookmarkData: locations[index].bookmark, options: [], relativeTo: nil, bookmarkDataIsStale: &isStale)
        } catch {
            throw BookmarkError.unavailable(locations[index].displayName)
        }
        let reachable = withAccess(to: url) { (try? url.checkResourceIsReachable()) ?? false }
        guard reachable else { throw BookmarkError.unavailable(locations[index].displayName) }
        if isStale {
            withAccess(to: url) {
                if let refreshed = try? url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) {
                    locations[index].bookmark = refreshed
                }
            }
        }
        locations[index].lastKnownPath = url.standardizedFileURL.path
        locations[index].lastUsedAt = Date()
        save()
        return url
    }

    /// Cheap reachability probe used to dim disconnected cards/drives in the source strip.
    func isAvailable(_ location: Location) -> Bool {
        var isStale = false
        guard let url = try? URL(resolvingBookmarkData: location.bookmark, options: [.withoutUI], relativeTo: nil, bookmarkDataIsStale: &isStale) else {
            return false
        }
        return withAccess(to: url) { (try? url.checkResourceIsReachable()) ?? false }
    }

    func forget(_ id: UUID) {
        locations.removeAll { $0.id == id }
        save()
    }

    private func trimToLimit() {
        guard locations.count > Self.maxRecentLocations else { return }
        locations = Array(recentLocations.prefix(Self.maxRecentLocations))
    }

    private func load() {
        guard let data = try? Data(contentsOf: storeURL) else { return }
        locations = (try? JSONDecoder().decode([Location].self, from: data)) ?? []
    }

    private func save() {
        let snapshot = locations
        let url = storeURL
        queue.async {
            guard let data = try? JSONEncoder().encode(snapshot) else { return }
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? data.write(to: url, options: [.atomic])
        }
        let post = { NotificationCenter.default.post(name: Self.didChange, object: self) }
        Thread.isMainThread ? post() : DispatchQueue.main.async(execute: post)
    }

    /// Blocks until pending writes reach disk (tests, app termination).
    func waitForPendingWrites() {
        queue.sync {}
    }

    // MARK: - Classification (presentation only: icon & label)

    static func classify(_ url: URL) -> LocationKind {
        let components = url.standardizedFileURL.pathComponents.map { $0.uppercased() }
        let hasDCIM = components.contains("DCIM")
            || (try? FileManager.default.contentsOfDirectory(atPath: url.path))?.contains(where: { $0.uppercased() == "DCIM" }) == true
        if hasDCIM { return .memoryCard }
        let values = try? url.resourceValues(forKeys: [.volumeIsInternalKey, .volumeIsRemovableKey, .volumeIsEjectableKey])
        if values?.volumeIsInternal == false || values?.volumeIsRemovable == true || values?.volumeIsEjectable == true {
            return .externalDrive
        }
        return .files
    }

    static func displayName(for url: URL, kind: LocationKind) -> String {
        let folderName = url.lastPathComponent
        let values = try? url.resourceValues(forKeys: [.volumeLocalizedNameKey, .volumeIsInternalKey])
        // Prefix the card/drive volume name (e.g. "EOS_DIGITAL › DCIM"); never the device's own disk.
        if kind != .files,
           values?.volumeIsInternal == false,
           let volumeName = values?.volumeLocalizedName,
           !volumeName.isEmpty,
           volumeName != folderName {
            return folderName.uppercased() == "DCIM" ? volumeName : "\(volumeName) › \(folderName)"
        }
        return folderName
    }
}
