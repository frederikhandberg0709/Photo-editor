# Newsroom JPEG Export & Metadata Specification (`photo-core`, Milestone 5)

`photo-core` is the single authoritative exporter: every platform produces the same JPEG
bytes for the same project (same pixels, same metadata segments, same order).

Code: `src/export/` (`mod.rs` pipeline, `iptc.rs`, `xmp.rs`, `exif.rs`, `jpeg.rs`, `engine.rs`)
and `src/controller/metadata_export.rs` (controller APIs).

## 1. Editorial metadata model (`IptcMetadata`)

| Field      | IPTC IIM (APP13)              | XMP (APP1)                                    | Limit (UTF-8 bytes) |
|------------|-------------------------------|-----------------------------------------------|---------------------|
| `caption`  | 2:120 Caption-Abstract        | `dc:description` (`rdf:Alt`, `x-default`)     | 8,000, multi-line   |
| `byline`   | 2:80 By-line                  | `dc:creator` (`rdf:Seq`)                      | 256                 |
| `credit`   | 2:110 Credit                  | `photoshop:Credit`                            | 256                 |
| `headline` | 2:105 Headline                | `photoshop:Headline`                          | 256                 |
| `city`     | 2:90 City                     | `photoshop:City`                              | 256                 |
| `country`  | 2:101 Country-PrimaryLocationName | `photoshop:Country`                       | 256                 |
| `keywords` | 2:25 Keywords (repeated)      | `dc:subject` (`rdf:Bag`)                      | 64 × 128            |
| *(capture date)* | 2:55 DateCreated + 2:60 TimeCreated | `photoshop:DateCreated` (ISO 8601) | from EXIF       |

Normalization (`IptcMetadata::normalized`, applied on every edit and again at export):
CR/CRLF → LF; control characters removed; the caption keeps line breaks (trailing spaces per
line trimmed), all other fields become a single trimmed line; keywords are trimmed, empty ones
dropped and de-duplicated case-insensitively. Over-limit values are rejected
(`InvalidArgument`), never silently truncated. Empty fields are omitted from files.

IIM length limits from the 1990s spec (e.g. 32 bytes for By-line) are intentionally *not*
enforced: modern readers (ExifTool, Photo Mechanic, Photoshop, Apple ImageIO) accept longer
values, and truncating a journalist's name is worse than exceeding an advisory limit.

Batch editing: `apply_metadata_to_photos(ids, IptcMetadataPatch)` — `None` keeps a field,
`Some("")` clears it, `append_keywords` merges instead of replacing. All photos are validated
before any is changed; one manifest write; returns the number of photos actually changed.

## 2. Embedded segments (in order, right after SOI / JFIF APP0)

1. **APP1 EXIF** (`Exif\0\0`, big-endian TIFF) — when `preserve_camera_exif`:
   IFD0 `Make`, `Model`, `Orientation = 1`, `Software`, `DateTime`; Exif IFD `ExposureTime`,
   `FNumber`, `ISO`, `ExifVersion 0232`, `DateTimeOriginal`, `DateTimeDigitized`,
   `OffsetTimeOriginal`, `FocalLength`, `PixelXDimension`/`PixelYDimension` (= output size),
   `LensMake`, `LensModel`. A fresh block is written instead of copying the camera block,
   so there is no stale thumbnail (IFD1), no maker notes with dangling offsets, no GPS or
   serial numbers, and the orientation always matches the already-rotated pixels.
2. **APP1 XMP** (`http://ns.adobe.com/xap/1.0/\0`) — when `embed_iptc` and metadata is set.
   Line breaks are written as `&#xA;` so they survive XML attribute normalization; 2 KB padding.
3. **APP2 ICC_PROFILE** — the source profile (chunked), since pixels stay in the source space.
4. **APP13 Photoshop 3.0** — IRB `0x0404` with IIM (record 1:90 = `ESC % G` declares UTF-8,
   2:00 RecordVersion = 4, then datasets in ascending order) and IRB `0x0425` holding the MD5
   of the IIM block, which tells Photoshop/MWG-compliant readers that IIM and XMP are in sync.

Any pre-existing EXIF/XMP/ICC/Photoshop segments in the encoder output are replaced.

## 3. Presets (`ExportPreset`)

Built-ins: `wire-standard` (2048 px / Q85), `fast-field` (1600 px / Q80), `full-res` (Q92).
Built-ins are editable and resettable but not deletable; custom presets get `custom-<uuid>`
IDs. All presets persist atomically in `<data_dir>/export_presets.json`; on load every
built-in is guaranteed present and invalid/corrupt entries fall back to defaults.

Validation: non-empty name ≤ 128 bytes, `jpeg_quality` 1..=100, `max_long_edge_px` 0 (full
resolution) or 16..=65,500. `allow_upscale` (default `false`) is the only way a photo is
enlarged (Lanczos3); otherwise the long edge is only ever reduced.

## 4. Pipeline per photo

1. `Skip` policy + existing target → reported as skipped *before* rendering.
2. Authoritative render (`render_source_photo_file_cancellable`, Lanczos3, RGB8) with the
   preset's long edge, then optional upscale.
3. JPEG encode at preset quality; splice metadata segments.
4. Atomic write: hidden `.<stem>.<uuid>.partial` in the destination → `fsync` → publish.

Collision policies (`ExportCollisionPolicy`):

- `Uniquify` (default): `name.jpg`, `name-2.jpg`, … published with `hard_link`, which fails
  if the name exists, so concurrent exports and other apps are never clobbered
  (filesystems without hard links fall back to check-then-rename).
- `Overwrite`: atomic `rename` over an earlier export. Catalog source photos are protected by
  file identity (device + inode on Unix), so an original is never replaced; a `-N` name is
  used instead.
- `Skip`: existing files are left untouched and reported.

File names derive from the source file stem with path separators, reserved characters,
control characters and leading dots neutralized.

## 5. Batch engine & cancellation

`start_export` returns a job ID immediately; `ExportEngine` runs on its own threads
(`min(2, cores)` photos in parallel by default, bounded for mobile memory). Events
(`drain_export_events`): `JobStarted`, `PhotoStarted`, `PhotoFinished{status}`
(`Completed`/`Skipped`/`Failed`/`Cancelled`), `JobFinished`. Each carries `processed/total`,
where `processed` increases by exactly one per `PhotoFinished`.

Cancellation is checked before decode, between render stages, after encode, after the temp
write and after `fsync`. A cancelled or failing photo always removes its `.partial` file
(drop guard); photos already published stay as complete, valid JPEGs; not-yet-started
photos are reported as `Cancelled`, so `completed + skipped + failed + cancelled == total`.
Per-photo panics are caught and reported as `Failed`, never poisoning the batch.

## 6. Verification

- Rust: `cargo test -p photo-core --test milestone5` (round trip, Unicode, multi-line
  captions, EXIF preservation, presets, resize, 25-photo batch progress/collisions,
  cancellation cleanup) and `read_jpeg_metadata` / `read_jpeg_file_metadata` (FFI).
- Independent reader (macOS): `swift scripts/verify-export-metadata.swift <export.jpg>`
  dumps what Apple ImageIO reads from the IIM, XMP and EXIF blocks.
