import CoreGraphics
import CoreML
import Foundation
import ImageIO
import Vision
import os

/// On-device face and license-plate detection on the Apple Neural Engine.
///
/// - **Faces:** Vision `VNDetectFaceRectanglesRequest` at its latest revision.
/// - **License plates:** a bundled Core ML object detector (`LicensePlateDetector.mlmodelc`,
///   compiled at build time from `Resources/Models`, loaded with `computeUnits = .all`) through
///   `VNCoreMLRequest`. Without a bundled model, plates are found with Vision's on-device text
///   detector: short alphanumeric strings with a digit, on a plate-shaped box (grown to the
///   enclosing plate rectangle when Vision finds one).
///
/// Every request asks Vision for the Neural Engine on each compute stage that offers one (the
/// Simulator only has the CPU). Detection runs synchronously on the caller's thread — always a
/// background queue — on the **oriented proxy image** (`photo-core`'s `Proxy` tier, the same
/// pixels as the Edit canvas), and returns `photo-core`'s normalized, top-left-origin boxes.
///
/// Each detector is also a `PlatformObjectDetector`, so `photo-core` can drive it through
/// `run_object_detector` (it then decodes the proxy itself).
final class AppleNeuralDetector: PlatformObjectDetector, @unchecked Sendable {
    enum Kind: CaseIterable {
        case face, licensePlate

        var dto: DetectedObjectKindDto {
            switch self {
            case .face: return .face
            case .licensePlate: return .licensePlate
            }
        }
    }

    enum DetectorError: LocalizedError {
        case unreadableImage

        var errorDescription: String? {
            switch self {
            case .unreadableImage: return "The photo couldn’t be prepared for detection."
            }
        }
    }

    static let face = AppleNeuralDetector(kind: .face)
    static let licensePlate = AppleNeuralDetector(kind: .licensePlate)
    static var all: [AppleNeuralDetector] { [face, licensePlate] }

    let kind: Kind
    let id: String
    let version: String
    /// `true` when plates come from the bundled Core ML model (not the text fallback).
    let usesCoreMLModel: Bool

    private let plateModel: VNCoreMLModel?
    private static let log = Logger(subsystem: "org.photoeditor", category: "detection")

    /// Name of the bundled plate model (`<name>.mlmodelc` in the app bundle).
    static let plateModelName = "LicensePlateDetector"

    init(kind: Kind, bundle: Bundle = .main) {
        self.kind = kind
        switch kind {
        case .face:
            id = "apple.vision.face"
            version = "vn-rev\(Self.faceRevision)"
            plateModel = nil
            usesCoreMLModel = false
        case .licensePlate:
            // One detector ID for both back ends: a newly bundled model's version supersedes the
            // text fallback's cached results instead of adding to them.
            id = "apple.plate"
            if let loaded = Self.loadPlateModel(bundle: bundle) {
                plateModel = loaded.model
                version = "coreml-\(loaded.version)"
                usesCoreMLModel = true
            } else {
                plateModel = nil
                version = "vision-text-1"
                usesCoreMLModel = false
            }
        }
    }

    // MARK: - PlatformObjectDetector

    func detectorId() -> String { id }

    func detectorVersion() -> String { version }

    func detectObjects(input: DetectionProxyInputDto) throws -> [DetectedObjectInputDto] {
        guard let image = Self.image(from: input) else {
            throw PhotoFfiError.Decode(detail: "Detection proxy for \(input.photoId) is unreadable")
        }
        return try detect(in: image)
    }

    // MARK: - Detection

    /// Detects this detector's objects in an upright (already oriented) image.
    func detect(in image: CGImage) throws -> [DetectedObjectInputDto] {
        let start = CFAbsoluteTimeGetCurrent()
        let results: [DetectedObjectInputDto]
        switch kind {
        case .face:
            results = try detectFaces(in: image)
        case .licensePlate:
            results = try plateModel.map { try detectPlates(in: image, model: $0) } ?? detectPlateText(in: image)
        }
        let ms = (CFAbsoluteTimeGetCurrent() - start) * 1000
        Self.log.debug("\(self.id, privacy: .public) found \(results.count) in \(ms, format: .fixed(precision: 1)) ms (\(image.width)×\(image.height))")
        return results
    }

    private func detectFaces(in image: CGImage) throws -> [DetectedObjectInputDto] {
        let request = VNDetectFaceRectanglesRequest()
        request.revision = Self.faceRevision
        Self.preferNeuralEngine(request)
        try VNImageRequestHandler(cgImage: image, orientation: .up).perform([request])
        return (request.results ?? []).compactMap { face in
            Self.input(kind: .face, visionBox: face.boundingBox, confidence: face.confidence)
        }
    }

    private func detectPlates(in image: CGImage, model: VNCoreMLModel) throws -> [DetectedObjectInputDto] {
        let request = VNCoreMLRequest(model: model)
        request.imageCropAndScaleOption = .scaleFit
        Self.preferNeuralEngine(request)
        try VNImageRequestHandler(cgImage: image, orientation: .up).perform([request])
        let observations = (request.results ?? []).compactMap { $0 as? VNRecognizedObjectObservation }
        return observations.compactMap { observation in
            // Single-class models may use any label; multi-class ones must name a plate.
            let labels = observation.labels
            let plate = labels.count <= 1 ? labels.first : labels.first(where: { Self.isPlateLabel($0.identifier) })
            let confidence = plate.map { $0.confidence * observation.confidence } ?? observation.confidence
            guard labels.isEmpty || plate != nil, confidence >= Self.minimumPlateConfidence else { return nil }
            return Self.input(kind: .licensePlate, visionBox: observation.boundingBox, confidence: confidence)
        }
    }

    /// Fallback: plate-like text (Vision's on-device text recognizer, fast path), grown to the
    /// enclosing plate rectangle when one is found.
    private func detectPlateText(in image: CGImage) throws -> [DetectedObjectInputDto] {
        let text = VNRecognizeTextRequest()
        text.recognitionLevel = .fast
        text.usesLanguageCorrection = false
        text.minimumTextHeight = 0.008
        Self.preferNeuralEngine(text)
        let rectangles = VNDetectRectanglesRequest()
        rectangles.minimumAspectRatio = 0.15
        rectangles.maximumAspectRatio = 0.6
        rectangles.minimumSize = 0.02
        rectangles.maximumObservations = 24
        rectangles.minimumConfidence = 0.4
        Self.preferNeuralEngine(rectangles)
        try VNImageRequestHandler(cgImage: image, orientation: .up).perform([text, rectangles])

        let size = CGSize(width: image.width, height: image.height)
        let plateRects = (rectangles.results ?? []).map(\.boundingBox)
        var found: [(box: CGRect, confidence: Float)] = []
        for observation in text.results ?? [] {
            guard let candidate = observation.topCandidates(1).first,
                  Self.looksLikePlate(candidate.string),
                  Self.hasPlateShape(observation.boundingBox, imageSize: size)
            else { continue }
            let box = Self.plateBox(around: observation.boundingBox, rectangles: plateRects, imageSize: size)
            // Text on one plate can come back in pieces; keep the larger box.
            if let index = found.firstIndex(where: { $0.box.intersects(box) }) {
                found[index] = (found[index].box.union(box), max(found[index].confidence, candidate.confidence))
            } else {
                found.append((box, candidate.confidence))
            }
        }
        return found.compactMap { Self.input(kind: .licensePlate, visionBox: $0.box, confidence: $0.confidence * 0.9) }
    }

    // MARK: - Plate heuristics

    static let minimumPlateConfidence: Float = 0.3

    static func isPlateLabel(_ label: String) -> Bool {
        let normalized = label.lowercased().filter(\.isLetter)
        return normalized.contains("plate") || normalized.contains("licen") || normalized.contains("number")
    }

    /// 4–10 letters and digits (spaces, dashes and dots aside) with at least one digit.
    static func looksLikePlate(_ string: String) -> Bool {
        let separators = CharacterSet(charactersIn: " -·.•:")
        let trimmed = string.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 14 else { return false }
        let characters = trimmed.unicodeScalars.filter { !separators.contains($0) }
        guard (4...10).contains(characters.count) else { return false }
        let alphanumerics = CharacterSet.alphanumerics
        guard characters.allSatisfy({ alphanumerics.contains($0) }) else { return false }
        let digits = characters.filter { CharacterSet.decimalDigits.contains($0) }.count
        // Plate text is uppercase; ordinary words in signage mostly are not.
        let lowercase = characters.filter { CharacterSet.lowercaseLetters.contains($0) }.count
        return digits >= 1 && lowercase <= 1
    }

    /// A text line shaped like a plate's characters: wide and short, and not a headline.
    static func hasPlateShape(_ visionBox: CGRect, imageSize: CGSize) -> Bool {
        let width = visionBox.width * imageSize.width
        let height = visionBox.height * imageSize.height
        guard height > 0 else { return false }
        let aspect = width / height
        return (1.2...9).contains(aspect) && visionBox.height < 0.2 && visionBox.width < 0.6
    }

    /// The smallest detected rectangle that encloses the text and is plate-shaped, or the text
    /// box grown by a plate's typical border.
    static func plateBox(around text: CGRect, rectangles: [CGRect], imageSize: CGSize) -> CGRect {
        let enclosing = rectangles.filter { rect in
            let aspect = rect.width * imageSize.width / max(rect.height * imageSize.height, 1)
            return rect.insetBy(dx: -0.002, dy: -0.002).contains(text)
                && (1.5...6.5).contains(aspect)
                && rect.width * rect.height <= text.width * text.height * 8
        }
        if let best = enclosing.min(by: { $0.width * $0.height < $1.width * $1.height }) {
            return best
        }
        return text.insetBy(dx: -text.width * 0.12, dy: -text.height * 0.45)
            .intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
    }

    // MARK: - Conversion

    /// Vision's normalized lower-left-origin box → `photo-core`'s top-left-origin input.
    static func input(kind: DetectedObjectKindDto, visionBox: CGRect, confidence: Float) -> DetectedObjectInputDto? {
        let clipped = visionBox.standardized.intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
        guard !clipped.isNull, clipped.width > 1e-4, clipped.height > 1e-4 else { return nil }
        return DetectedObjectInputDto(
            id: nil,
            kind: kind,
            boundingBox: topLeftRect(fromVision: clipped),
            confidence: min(max(confidence.isFinite ? confidence : 0, 0), 1)
        )
    }

    static func topLeftRect(fromVision box: CGRect) -> NormalizedRectDto {
        NormalizedRectDto(
            x: Float(box.minX),
            y: Float(1 - box.maxY),
            width: Float(box.width),
            height: Float(box.height)
        )
    }

    /// The proxy `photo-core` hands to the callback: RGBA8 / RGB8 pixels, or the cached JPEG.
    static func image(from input: DetectionProxyInputDto) -> CGImage? {
        let width = Int(input.width)
        let height = Int(input.height)
        let channels: Int
        switch input.pixelFormat {
        case .rgba8: channels = 4
        case .rgb8: channels = 3
        }
        if width > 0, height > 0, input.pixels.count >= width * height * channels,
           let provider = CGDataProvider(data: input.pixels as CFData) {
            let alpha: CGImageAlphaInfo = channels == 4 ? .noneSkipLast : .none
            if let image = CGImage(
                width: width,
                height: height,
                bitsPerComponent: 8,
                bitsPerPixel: 8 * channels,
                bytesPerRow: width * channels,
                space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGBitmapInfo(rawValue: alpha.rawValue),
                provider: provider,
                decode: nil,
                shouldInterpolate: false,
                intent: .defaultIntent
            ) {
                return image
            }
        }
        guard let path = input.diskPath,
              let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil)
        else { return nil }
        // The cached proxy JPEG is stored upright.
        return CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
    }

    // MARK: - Neural Engine & models

    static let faceRevision: Int = VNDetectFaceRectanglesRequest.supportedRevisions.max() ?? VNDetectFaceRectanglesRequestRevision3

    /// Asks Vision to run each compute stage on the Neural Engine where the stage offers it.
    static func preferNeuralEngine(_ request: VNRequest) {
        guard let stages = try? request.supportedComputeStageDevices else { return }
        for (stage, devices) in stages {
            if let engine = devices.first(where: { device in
                if case .neuralEngine = device { return true }
                return false
            }) {
                request.setComputeDevice(engine, for: stage)
            }
        }
    }

    private static func loadPlateModel(bundle: Bundle) -> (model: VNCoreMLModel, version: String)? {
        guard let url = bundle.url(forResource: plateModelName, withExtension: "mlmodelc") else { return nil }
        let configuration = MLModelConfiguration()
        configuration.computeUnits = .all
        do {
            let model = try MLModel(contentsOf: url, configuration: configuration)
            let declared = model.modelDescription.metadata[.versionString] as? String
            let version = declared?.trimmingCharacters(in: .whitespaces).isEmpty == false ? declared! : "1"
            return (try VNCoreMLModel(for: model), version)
        } catch {
            log.error("Couldn’t load \(plateModelName, privacy: .public).mlmodelc: \(error.localizedDescription, privacy: .public)")
            return nil
        }
    }
}
