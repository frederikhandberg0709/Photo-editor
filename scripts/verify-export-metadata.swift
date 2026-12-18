#!/usr/bin/env swift
// Dumps the IPTC IIM, XMP and EXIF metadata of exported JPEGs using Apple ImageIO — an
// independent, standard reader — so photo-core's writer can be cross-checked on macOS.
//
// Usage: swift scripts/verify-export-metadata.swift <file.jpg> [more.jpg ...]

import Foundation
import ImageIO

func dump(_ path: String) {
    let url = URL(fileURLWithPath: path) as CFURL
    guard let source = CGImageSourceCreateWithURL(url, nil) else {
        print("✗ \(path): not readable by ImageIO")
        exit(1)
    }
    print("== \(path)")
    let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any] ?? [:]
    print("size: \(props[kCGImagePropertyPixelWidth] ?? "?")x\(props[kCGImagePropertyPixelHeight] ?? "?")")
    print("orientation: \(props[kCGImagePropertyOrientation] ?? "absent (1)")")

    if let iptc = props[kCGImagePropertyIPTCDictionary] as? [CFString: Any] {
        print("-- IPTC IIM (ImageIO)")
        for key in [
            kCGImagePropertyIPTCCaptionAbstract, kCGImagePropertyIPTCByline,
            kCGImagePropertyIPTCCredit, kCGImagePropertyIPTCHeadline, kCGImagePropertyIPTCCity,
            kCGImagePropertyIPTCCountryPrimaryLocationName, kCGImagePropertyIPTCKeywords,
            kCGImagePropertyIPTCDateCreated, kCGImagePropertyIPTCTimeCreated,
        ] {
            if let value = iptc[key] { print("\(key): \(value)") }
        }
    } else {
        print("-- IPTC IIM: none")
    }

    if let exif = props[kCGImagePropertyExifDictionary] as? [CFString: Any] {
        print("-- EXIF")
        for key in [
            kCGImagePropertyExifDateTimeOriginal, kCGImagePropertyExifOffsetTimeOriginal,
            kCGImagePropertyExifLensModel, kCGImagePropertyExifISOSpeedRatings,
            kCGImagePropertyExifFNumber, kCGImagePropertyExifExposureTime,
            kCGImagePropertyExifFocalLength, kCGImagePropertyExifPixelXDimension,
            kCGImagePropertyExifPixelYDimension,
        ] {
            if let value = exif[key] { print("\(key): \(value)") }
        }
    }
    if let tiff = props[kCGImagePropertyTIFFDictionary] as? [CFString: Any] {
        for key in [kCGImagePropertyTIFFMake, kCGImagePropertyTIFFModel, kCGImagePropertyTIFFSoftware] {
            if let value = tiff[key] { print("\(key): \(value)") }
        }
    }

    if let metadata = CGImageSourceCopyMetadataAtIndex(source, 0, nil) {
        print("-- XMP (ImageIO CGImageMetadata)")
        for path in [
            "dc:description", "dc:creator", "dc:subject", "photoshop:Credit", "photoshop:Headline",
            "photoshop:City", "photoshop:Country", "photoshop:DateCreated",
        ] {
            guard let tag = CGImageMetadataCopyTagWithPath(metadata, nil, path as CFString) else { continue }
            var value: Any? = CGImageMetadataTagCopyValue(tag)
            if let array = value as? [CGImageMetadataTag] {
                value = array.compactMap { CGImageMetadataTagCopyValue($0) }
            }
            print("\(path): \(value ?? "nil")")
        }
    }
}

let files = CommandLine.arguments.dropFirst()
if files.isEmpty {
    print("usage: verify-export-metadata.swift <file.jpg> ...")
    exit(2)
}
files.forEach(dump)
