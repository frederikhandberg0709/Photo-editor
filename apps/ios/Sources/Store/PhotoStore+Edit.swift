import Foundation

/// Thin FFI wrappers for the Edit workspace: multi-photo tabs, edit graphs and undo/redo.
///
/// Tab order, the active tab, per-tab view state (zoom/pan, tool, selected layer), edit graphs
/// and history all live in `photo-core`; these calls are fast manifest/state operations, so they
/// run synchronously on the main actor like the other interactive mutations in `PhotoStore`.
extension PhotoStore {
    /// Posted on the main queue after an edit graph changed (undo/redo/reset). `userInfo`
    /// carries the photo ID under `PhotoStore.photoIdUserInfoKey`.
    static let editsDidChange = Notification.Name("PhotoStore.editsDidChange")
    static let photoIdUserInfoKey = "photoId"

    // MARK: Tabs

    func activeTabId() -> String? {
        (try? requireController().activeTabId()) ?? nil
    }

    @discardableResult
    func activateTab(id: String) throws -> TabItemDto {
        try requireController().activateTab(tabId: id)
    }

    /// Closes a tab; returns the tab `photo-core` activated next (if any).
    @discardableResult
    func closeTab(id: String) throws -> String? {
        try requireController().closeTab(tabId: id)
    }

    /// Closes every tab except `id`, keeping it active.
    func closeOtherTabs(keeping id: String) throws {
        let controller = try requireController()
        for tab in try controller.listTabs() where tab.id != id {
            _ = try controller.closeTab(tabId: tab.id)
        }
        _ = try controller.activateTab(tabId: id)
    }

    func closeAllTabs() throws {
        try requireController().closeAllTabs()
    }

    func reorderTab(id: String, to index: Int) throws {
        try requireController().reorderTab(tabId: id, toIndex: UInt32(max(0, index)))
    }

    /// Persists a tab's transient viewport/tool state so it survives leaving the workspace.
    @discardableResult
    func updateTabViewState(id: String, viewState: TabViewStateDto) throws -> TabItemDto {
        try requireController().updateTabViewState(tabId: id, viewState: viewState)
    }

    // MARK: Edit graph & history

    func editGraph(photoId: String) throws -> PhotoEditGraphDto {
        try requireController().getEditGraph(photoId: photoId)
    }

    func historyState(photoId: String) -> HistoryStateDto? {
        try? requireController().historyState(photoId: photoId)
    }

    /// Steps back one history entry; `nil` when there was nothing to undo.
    @discardableResult
    func undo(photoId: String) throws -> PhotoEditGraphDto? {
        let graph = try requireController().undo(photoId: photoId)
        if graph != nil { notifyEditsChanged(photoId: photoId) }
        return graph
    }

    /// Re-applies one undone history entry; `nil` when there was nothing to redo.
    @discardableResult
    func redo(photoId: String) throws -> PhotoEditGraphDto? {
        let graph = try requireController().redo(photoId: photoId)
        if graph != nil { notifyEditsChanged(photoId: photoId) }
        return graph
    }

    // MARK: Source adjustments (Crop & Straighten, Light & Color)

    /// Starts a continuous edit (slider scrub, crop handle drag, straighten dial) that commits as
    /// **one** undo entry. A gesture left open (e.g. by an interrupted touch) is committed first.
    @discardableResult
    func beginGesture(photoId: String, label: String) throws -> String {
        let controller = try requireController()
        if (try? controller.historyState(photoId: photoId))?.hasActiveGesture == true {
            _ = try? controller.commitGesture(photoId: photoId)
        }
        return try controller.beginGesture(photoId: photoId, label: label)
    }

    /// Live update inside the active gesture (no undo entry, no disk write yet).
    func updateGesture(photoId: String, update: GestureUpdateDto) throws -> PhotoEditGraphDto {
        try requireController().updateGesture(photoId: photoId, update: update)
    }

    /// Ends the active gesture: one undo entry if anything changed, then persisted.
    @discardableResult
    func commitGesture(photoId: String) throws -> Bool {
        let controller = try requireController()
        guard (try? controller.historyState(photoId: photoId))?.hasActiveGesture == true else { return false }
        let recorded = try controller.commitGesture(photoId: photoId)
        if recorded { notifyEditsChanged(photoId: photoId) }
        return recorded
    }

    func updateLightAndColor(photoId: String, _ lightAndColor: LightAndColorDto) throws -> PhotoEditGraphDto {
        let graph = try requireController().updateLightAndColor(photoId: photoId, lightAndColor: lightAndColor)
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    func updateCropAndStraighten(photoId: String, _ geometry: CropAndStraightenDto) throws -> PhotoEditGraphDto {
        let graph = try requireController().updateCropAndStraighten(photoId: photoId, geometry: geometry)
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    /// Turns the photo 90°; `photo-core` turns the crop and aspect lock with it.
    func rotateQuarterTurn(photoId: String, clockwise: Bool) throws -> PhotoEditGraphDto {
        let graph = try requireController().rotatePhotoQuarterTurn(photoId: photoId, clockwise: clockwise)
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    /// Sets (or clears with `nil`) the crop aspect lock; `photo-core` fits the crop to it.
    func setCropAspectRatioLock(photoId: String, _ lock: AspectRatioLockDto?) throws -> PhotoEditGraphDto {
        let graph = try requireController().setCropAspectRatioLock(photoId: photoId, lock: lock)
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    // MARK: Quick export (Milestone 8 adds the full Export screen)

    func effectiveExportPresets() -> [ExportPresetDto] {
        (try? requireController().effectiveExportPresets()) ?? []
    }

    /// Renders `photoId` through `photo-core`'s authoritative export engine into a fresh
    /// temporary folder (for the share sheet). Heavy work runs on `ffiQueue`.
    func exportForSharing(photoId: String, presetId: String) async throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("Export", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let outcome = try await run {
            try $0.exportPhoto(photoId: photoId, presetId: presetId, destinationDir: directory.path, collisionPolicy: .uniquify)
        }
        switch outcome {
        case .written(let file):
            return URL(fileURLWithPath: file.outputPath)
        case .skipped(let existingPath):
            return URL(fileURLWithPath: existingPath)
        }
    }

    /// Always delivered on a later main-queue turn, so the caller (e.g. a tool that just applied
    /// the returned graph) has updated its own state before observers re-read it.
    func notifyEditsChanged(photoId: String) {
        DispatchQueue.main.async {
            NotificationCenter.default.post(name: Self.editsDidChange, object: self, userInfo: [Self.photoIdUserInfoKey: photoId])
        }
    }
}
