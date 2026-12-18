import CoreGraphics
import Foundation

/// AI detection over `photo-core`'s detection contract (backend Milestone 7).
///
/// `photo-core` owns the per-photo detection cache (keyed by content hash + detector version,
/// including empty results), the multi-selection and the batch "detections → blur layers"
/// transaction. Swift only runs the native detectors (`AppleNeuralDetector`) and submits boxes.
extension PhotoStore {
    /// Outcome of `detectObjects`: the photo's projected detections plus how they were obtained.
    struct DetectionRun {
        let photoId: String
        let detections: [ProjectedDetectionDto]
        /// Detectors whose results came from `photo-core`'s cache (no inference ran).
        let cachedDetectorIds: [String]
        /// Wall-clock time of the whole run (cache checks, inference and submission).
        let elapsed: TimeInterval
    }

    /// Detects faces and license plates on `photoId`, off the main thread.
    ///
    /// For each detector, `photo-core`'s cache is checked first (unless `force`). On a miss the
    /// detector runs on `image` — the editing proxy the canvas already holds in memory, i.e.
    /// `photo-core`'s oriented proxy — and the boxes are submitted; without an in-memory image,
    /// `photo-core` decodes its proxy and calls the detector back (`run_object_detector`).
    /// Detectors run concurrently, so the total time is the slower one's.
    func detectObjects(
        photoId: String,
        image: CGImage?,
        detectors: [AppleNeuralDetector] = AppleNeuralDetector.all,
        force: Bool = false
    ) async throws -> DetectionRun {
        let controller = try requireController()
        let start = CFAbsoluteTimeGetCurrent()
        let cached = try await withThrowingTaskGroup(of: String?.self) { group in
            for detector in detectors {
                group.addTask {
                    try await Self.onDetectionQueue {
                        try Self.runDetector(detector, controller: controller, photoId: photoId, image: image, force: force) ? detector.id : nil
                    }
                }
            }
            var cached: [String] = []
            for try await id in group {
                if let id { cached.append(id) }
            }
            return cached
        }
        let detections = try controller.projectedDetections(photoId: photoId)
        return DetectionRun(photoId: photoId, detections: detections, cachedDetectorIds: cached, elapsed: CFAbsoluteTimeGetCurrent() - start)
    }

    /// Runs one detector (or reuses its cached result). Returns `true` on a cache hit.
    private static func runDetector(_ detector: AppleNeuralDetector, controller: PhotoController, photoId: String, image: CGImage?, force: Bool) throws -> Bool {
        if !force, try controller.hasCachedDetections(photoId: photoId, detectorId: detector.id, detectorVersion: detector.version) {
            return true
        }
        if let image {
            let found = try detector.detect(in: image)
            _ = try controller.submitDetections(photoId: photoId, detectorId: detector.id, detectorVersion: detector.version, detections: found)
            return false
        }
        return try controller.runObjectDetector(photoId: photoId, detector: detector, forceRerun: force).cacheHit
    }

    private static let detectionQueue = DispatchQueue(label: "org.photoeditor.detection", qos: .userInitiated, attributes: .concurrent)

    private static func onDetectionQueue<T>(_ work: @escaping () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            detectionQueue.async {
                continuation.resume(with: Result { try work() })
            }
        }
    }

    /// Cached detections projected through the photo's current crop / straighten, with
    /// selection and linked blur layers.
    func projectedDetections(photoId: String) throws -> [ProjectedDetectionDto] {
        try requireController().projectedDetections(photoId: photoId)
    }

    /// Submits boxes found elsewhere (tests, other detectors) under `detector`'s signature.
    @discardableResult
    func submitDetections(photoId: String, detector: AppleNeuralDetector, _ detections: [DetectedObjectInputDto]) throws -> [ProjectedDetectionDto] {
        try requireController().submitDetections(photoId: photoId, detectorId: detector.id, detectorVersion: detector.version, detections: detections)
    }

    // MARK: Multi-select (photo-core keeps the selection per photo)

    @discardableResult
    func toggleDetectionSelection(photoId: String, detectionId: String) throws -> Bool {
        try requireController().toggleDetectionSelection(photoId: photoId, detectionId: detectionId)
    }

    /// Adds every visible detection of `kind` to the selection.
    @discardableResult
    func selectAllDetections(photoId: String, kind: DetectedObjectKindDto) throws -> [String] {
        try requireController().selectAllByKind(photoId: photoId, kind: kind)
    }

    func clearDetectionSelection(photoId: String) throws {
        try requireController().clearDetectionSelection(photoId: photoId)
    }

    /// Turns the selected detections into editable, linked blur layers — one undo step
    /// ("Blur Detected Objects"). Already-blurred detections update their layer in place.
    @discardableResult
    func blurSelectedDetections(photoId: String, borderRadius: Float, intensity: Float, padding: Float) throws -> BatchBlurResultDto {
        let options = BatchBlurOptionsDto(
            borderRadius: borderRadius,
            intensity: intensity,
            padding: padding,
            linkToDetection: true,
            updateExistingLinked: true,
            clearSelectionAfter: true
        )
        let result = try requireController().createBlurLayersFromSelectionWithOptions(photoId: photoId, options: options)
        if !result.createdLayers.isEmpty || !result.updatedLayers.isEmpty {
            notifyEditsChanged(photoId: photoId)
        }
        return result
    }
}

extension ProjectedDetectionDto {
    var id: String { detection.id }
    var isFace: Bool { detection.kind == .face }
    var isPlate: Bool { detection.kind == .licensePlate }
}
