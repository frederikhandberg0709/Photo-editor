import Foundation

/// Thin FFI wrappers for the general layer stack (blur regions & placed images).
///
/// Layer order, geometry, naming, visibility and undo history all live in `photo-core`; each
/// call here is one `photo-core` transaction (one undo step) unless it runs inside an open
/// gesture (`beginGesture` … `commitGesture`), in which case the whole gesture is one step.
extension PhotoStore {
    // MARK: Add

    @discardableResult
    func addBlurRegion(photoId: String, name: String? = nil, _ blur: BlurRegionLayerDto) throws -> LayerDto {
        let layer = try requireController().addBlurRegion(photoId: photoId, name: name, blur: blur)
        notifyEditsChangedUnlessInGesture(photoId: photoId)
        return layer
    }

    @discardableResult
    func addPlacedImage(photoId: String, name: String? = nil, _ placed: PlacedImageLayerDto) throws -> LayerDto {
        let layer = try requireController().addPlacedImage(photoId: photoId, name: name, placed: placed)
        notifyEditsChangedUnlessInGesture(photoId: photoId)
        return layer
    }

    // MARK: Update

    @discardableResult
    func updatePlacedImage(photoId: String, layerId: String, _ placed: PlacedImageLayerDto) throws -> LayerDto {
        let layer = try requireController().updatePlacedImage(photoId: photoId, layerId: layerId, placed: placed)
        notifyEditsChangedUnlessInGesture(photoId: photoId)
        return layer
    }

    @discardableResult
    func renameLayer(photoId: String, layerId: String, name: String) throws -> LayerDto {
        let layer = try requireController().renameLayer(photoId: photoId, layerId: layerId, newName: name)
        notifyEditsChanged(photoId: photoId)
        return layer
    }

    @discardableResult
    func toggleLayerVisibility(photoId: String, layerId: String) throws -> LayerDto {
        let layer = try requireController().toggleLayerVisibility(photoId: photoId, layerId: layerId)
        notifyEditsChanged(photoId: photoId)
        return layer
    }

    /// Moves an overlay to `overlayIndex` (`0` = directly above the Source Photo).
    @discardableResult
    func reorderLayer(photoId: String, layerId: String, toOverlayIndex overlayIndex: Int) throws -> PhotoEditGraphDto {
        let graph = try requireController().reorderLayer(photoId: photoId, layerId: layerId, toOverlayIndex: UInt32(max(0, overlayIndex)))
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    /// Copies an overlay directly above the original (fresh ID, "… Copy" name).
    @discardableResult
    func duplicateLayer(photoId: String, layerId: String) throws -> LayerDto {
        let layer = try requireController().duplicateLayer(photoId: photoId, layerId: layerId)
        notifyEditsChanged(photoId: photoId)
        return layer
    }

    @discardableResult
    func deleteLayer(photoId: String, layerId: String) throws -> PhotoEditGraphDto {
        let graph = try requireController().deleteLayer(photoId: photoId, layerId: layerId)
        notifyEditsChanged(photoId: photoId)
        return graph
    }

    /// Abandons the open gesture, restoring the graph it started from (no undo entry).
    @discardableResult
    func cancelGesture(photoId: String) throws -> PhotoEditGraphDto? {
        let controller = try requireController()
        guard (try? controller.historyState(photoId: photoId))?.hasActiveGesture == true else { return nil }
        return try controller.cancelGesture(photoId: photoId)
    }

    // MARK: Assets

    /// Validates (PNG/JPEG decode) and copies an overlay image into the project's `assets/`
    /// folder (deduplicated by content hash; the original file is never modified). Returns the
    /// project-relative `asset_path` for a placed image layer. Runs on `ffiQueue`.
    func importProjectAsset(from url: URL) async throws -> String {
        let path = url.path
        return try await run { try $0.importProjectAsset(sourcePath: path) }
    }

    private func notifyEditsChangedUnlessInGesture(photoId: String) {
        if historyState(photoId: photoId)?.hasActiveGesture != true {
            notifyEditsChanged(photoId: photoId)
        }
    }
}

extension LayerDto {
    var blur: BlurRegionLayerDto? {
        if case .blurRegion(let blur) = kind { return blur }
        return nil
    }

    var placed: PlacedImageLayerDto? {
        if case .placedImage(let placed) = kind { return placed }
        return nil
    }

    var isSourcePhoto: Bool {
        if case .sourcePhoto = kind { return true }
        return false
    }

    /// Normalized bounds of an overlay (`nil` for the Source Photo).
    var overlayBounds: NormalizedRectDto? {
        blur?.bounds ?? placed?.bounds
    }

    /// Clockwise rotation of an overlay in degrees.
    var overlayRotationDeg: Float {
        blur?.rotationDeg ?? placed?.rotationDeg ?? 0
    }
}

extension PhotoEditGraphDto {
    /// Overlay layers bottom-to-top (everything above the Source Photo).
    var overlays: [LayerDto] {
        layers.filter { !$0.isSourcePhoto }
    }

    func layer(id: String) -> LayerDto? {
        layers.first { $0.id == id }
    }
}
