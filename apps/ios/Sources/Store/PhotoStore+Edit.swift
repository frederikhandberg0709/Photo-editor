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

    func notifyEditsChanged(photoId: String) {
        let post = {
            NotificationCenter.default.post(name: Self.editsDidChange, object: self, userInfo: [Self.photoIdUserInfoKey: photoId])
        }
        if Thread.isMainThread { post() } else { DispatchQueue.main.async(execute: post) }
    }
}
