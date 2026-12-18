# iOS & iPadOS App Milestones

Photo-editor for iPhone and iPad is a universal, **pure-UIKit** app in `apps/ios`. It calls the shared Rust core through the UniFFI facade in `crates/photo-ffi` (Swift module `PhotoFFI`, built by `scripts/build-ffi-apple.sh`).

Read [about.md](about.md), [DESIGN.md](DESIGN.md) (Liquid Glass UI & ENG layout), [architecture.md](architecture.md), and [backend-milestones.md](backend-milestones.md) before starting work.

---

## Ground Rules

- **UIKit only (no SwiftUI).** UIKit gives deterministic 120 Hz ProMotion scroll/zoom/gesture handling, direct `CALayer` / `MTKView` / `UIScrollView` control, and zero layout thrashing while editing high-resolution RAW/JPEG photos.
- **No business logic in Swift.** Project state, edit parameters, layer ordering, undo/redo stacks, tab state, IPTC serialization, project packaging, and final JPEG export live in `photo-core`. Swift owns gestures, Metal/Core Image real-time viewport rendering, security-scoped file access, Liquid Glass presentation, and native Apple Neural Engine inference.
- **Native Apple Neural Engine (ANE) for AI Detection.** Face and license-plate detection run 100% on-device using Apple's **Vision** framework (`VNDetectFaceRectanglesRequest`) and a Core ML license-plate model configured with `.all` compute units (prioritizing the Neural Engine), feeding normalized bounding boxes into `photo-core`.
- **Liquid Glass UI.** Floating chrome, tab bars, tool capsules, and collapsible inspectors follow [DESIGN.md](DESIGN.md) using UIKit Liquid Glass (`UIGlassEffect` / `UIGlassContainerEffect`, with opaque high-contrast surfaces when Reduce Transparency is on) over a strictly neutral, color-accurate canvas.
- **Universal from day one.** Every screen works on both iPad (regular, Split View, Slide Over, Stage Manager) and iPhone (compact) from one shared codebase.
- **Zero spend.** Default builds work with Xcode's free Personal Team via gitignored `apps/ios/Config/Local.xcconfig`.
- **Minimum OS:** iOS / iPadOS 27.0 (Liquid Glass is always available; no `#available` fallbacks), matching `IPHONEOS_DEPLOYMENT_TARGET` in `scripts/build-ffi-apple.sh`.

---

## Status at a Glance

Legend: ✅ implemented · 🟡 in progress · ⬜ not started

| # | Milestone | Status | Summary |
| --- | --- | --- | --- |
| 1 | Project Scaffold & FFI Pipeline | ✅ | Universal UIKit Xcode project, automatic Rust FFI build phase, `PhotoStore`, Liquid Glass-ready shell, `PhotoEditorTests` |
| 2 | Projects & Import (Device, SD Cards & External Drives) | ✅ | Projects grid, New/Open/Rename/Share, security-scoped bookmarks, USB-C SD card & drive import with multi-select |
| 3 | Review, 100% Focus Check & Selects | ✅ | High-FPS thumbnail grid, All/Selects Liquid Glass filter, full-screen 100% zoom inspection, Flag/Unflag, scroll restoration |
| 4 | Edit Shell, Multi-Photo Tabs & Metal/CI Viewport | ✅ | Multi-photo tab strip (iPad) / tab pill + overview (iPhone), filmstrip, 120 Hz Metal/Core Image non-destructive preview, Undo/Redo, Before/After |
| 5 | Crop, Straighten & Light/Color Controls | ✅ | Interactive crop frame & straighten dial, collapsible Liquid Glass Light & Color inspector matching Rust export math |
| 6 | General Layer Stack, Blur Regions & Placed Images | ✅ | Canvas draw/move/resize/rotate handles, Blur region border radius & intensity, transparent PNG logo import & opacity, Layers panel |
| 7 | Apple Neural Engine AI Detection (Faces & License Plates) | ✅ | On-device Vision + Core ML ANE detector, canvas bounding indicators, multi-select detections, batch blur with radius & intensity |
| 8 | IPTC Captions, Newsroom Export & Cross-Platform Handoff | ⬜ | Caption/Byline/Credit editor, newsroom JPEG presets, single/batch export, `.photoproject` AirDrop/Files sharing |
| 9 | iPadOS Pro Ergonomics, Accessibility & Hardware Validation | ⬜ | Hardware keyboard shortcuts, pointer hover, Apple Pencil precision, multi-window, VoiceOver, Dynamic Type, Reduce Transparency, physical device sign-off |
| 10 | Core ML Tensor Runner for the Trained Plate Model | ⬜ | Bundled plate model on the ANE through `PlatformTensorRunner`; decoding and tiling shared in Rust; text fallback kept only without a model |

---

## Milestone Details

### Milestone 1 — Project Scaffold & FFI Pipeline (✅ Done)

**Deliverables**
- `apps/ios/PhotoEditor.xcodeproj` (universal iPhone + iPad UIKit app target + `PhotoEditorTests` unit test target + shared scheme).
- `Base.xcconfig` + `Local.xcconfig.example` (gitignored `Local.xcconfig` for Personal Team overrides).
- Xcode Run Script phase executing `scripts/build-ffi-apple.sh` for the active SDK (`--sim-only` / `--device-only`, `--release` for Release) with Makefile `.d` dependency tracking so Xcode skips rebuilding Rust when unchanged.
- `AppDelegate` + `SceneDelegate` (multi-scene capable), `PhotoStore` owning `PhotoController` with dedicated background FFI queue, and minimal Liquid Glass-styled UIKit root controller proving live Rust FFI connectivity.

**Exit Criteria**
- Clean checkout builds for iOS Simulator via `xcodebuild` and passes `PhotoEditorTests`.
- App launches on iPhone and iPad simulators displaying the live `photo-core` version from Rust.

---

### Milestone 2 — Projects & Import (Device, Memory Cards & External Drives) (✅ Done)

**Dependency:** Backend Milestone 1 & 3.

**Deliverables**
- **Projects screen:** `UICollectionView` compositional layout showing recent projects (16:10 cover thumbnail, project name, photo/select count, last edited time), top **New Project** & **Open Project** Liquid Glass buttons, and `UIContextMenuInteraction` / `⋯` menu for **Rename**, **Share Project**, and **Delete**.
- **Security-scoped storage access:** `BookmarkManager` persisting security-scoped bookmarks for external folders, memory cards, and Files locations, automatically wrapping FFI access in `startAccessingSecurityScopedResource` / `stopAccessingSecurityScopedResource`.
- **Import screen:**
  - Source picker supporting **Photos Library** (`PHPickerViewController`), **Files / Memory Cards / External USB-C Drives** (`UIDocumentPickerViewController` folder/file modes).
  - Multi-select thumbnail grid with `RAW` / `JPG` badges, swipe-to-multi-select gesture, focused high-res preview pane on iPad (and long-press peek on iPhone), and floating Liquid Glass **Import Selected (N)** button with background import progress.

**Exit Criteria**
- Importing a mix of RAW (DNG/CR3/NEF/ARW) and JPEG files from a USB-C SD card reader or Files folder succeeds without modifying source files, and projects persist cleanly across relaunches.

**Implementation Notes**
- **Projects:** `ProjectsViewController` + `ProjectCardCell` (cover from `get_or_generate_project_cover_thumbnail`). **Open Project** imports a `.photoproject` folder / `.photoproject.zip` from Files (`import_project_package`, conflict → copy); **Share Project** packages a `.photoproject.zip` via `export_project_package` and presents `UIActivityViewController`. The project home became the Review grid (`ReviewViewController`) in Milestone 3.
- **Storage access:** `BookmarkManager` (`Sources/Store`) persists up to 12 recent card/drive/folder bookmarks in `<data>/import-locations.json`; `SecurityScopedAccess` tokens balance start/stop and are held by the background import job until it finishes.
- **Import:** `ImportViewController` with source strip (Photos · Card / Drive / Folder · Files · recent locations), folder sections, tap / one-finger swipe (`SwipeSelectionModel`) / two-finger multi-select, iPad preview pane and iPhone long-press peek. Folder discovery and RAW/JPEG classification come from `photo-core` (`scan_import_folder`, `classify_import_files`, `classify_photo_path`); pre-import thumbnails use ImageIO downsampling (embedded RAW previews).
- **Background import:** `ImportCoordinator` always uses `CopyToProject` (cards get ejected; Photos exports are temporary), polls `drain_import_events`, and keeps running when the Import screen is dismissed. `photo-core` de-duplicates copy-imports by SHA-256 content hash, so re-importing a card never duplicates frames.
- **After import:** starting an import closes the Import screen; the project grid shows each photo as soon as it is copied (`ImportCoordinator.pendingPhotos`) and the catalog version replaces it when the job commits.
- **Viewer (early, ahead of Milestone 3):** `PhotoViewerViewController` — Photos-style zoom transition from/to the grid cell, horizontal paging with page gap, pinch/double-tap zoom with pan, tap to hide chrome, swipe down to dismiss. Pages show the cached thumbnail, then the proxy tier. Milestone 3 adds true 100% (full-resolution) inspection, Flag/Edit actions and prefetching.
- **Photos library:** `PhotoLibraryStager` copies RAW/JPEG originals byte-for-byte; HEIC/PNG are transcoded to a JPEG copy with ImageIO (metadata preserved) because `photo-core` decodes RAW + JPEG only.

---

### Milestone 3 — Review, 100% Focus Check & Selects (✅ Done)

**Dependency:** Backend Milestone 1 & 3.

**Deliverables**
- **Review thumbnail grid:** `UICollectionView` with prefetching (`UICollectionViewDataSourcePrefetching`) requesting thumbnails from `photo-core`'s priority queue.
- **Filter bar:** Floating Liquid Glass segmented control (**All Photos** | **Selects**) with live counts.
- **Full-screen focus loupe:** Paging full-screen photo viewer (`UIPageViewController` / horizontal paging `UICollectionView`) with nested `UIScrollView` zoom:
  - Double-tap toggles instantaneously between Fit-to-Screen and true **100% (1:1 pixel)** focus inspection centered on the tap point.
  - Floating Liquid Glass action pill for **Flag / Unflag** and **Edit** (opens/focuses the photo in an Edit tab).
  - Swipe down to dismiss back to the exact grid scroll position and selection.

**Exit Criteria**
- Scrolling a 500-photo shoot stays smooth at display refresh rate on physical hardware without memory spikes.
- Returning from full-screen inspection or switching between Review and Edit preserves the exact selected photo and grid position.

**Implementation Notes**
- **Review grid:** `ReviewViewController` + `ReviewThumbnailCell` (Sources/UI/Review). Thumbnails come from `RenditionPipeline` (Sources/Store): visible cells enqueue `enqueue_rendition` at `.visible`, `UICollectionViewDataSourcePrefetching` at `.prefetch`; requests for one photo share a job (priority raised via `reprioritize_decode_job`), and jobs nobody waits for are cancelled (`cancel_decode_job`). The pipeline is the **single consumer of `drain_decode_events`** (polled at ~60 Hz only while jobs are outstanding). Rendition JPEGs are decoded at a bucketed cell pixel size by `ImageLoader` so cache hits complete synchronously. Uncommitted import photos fall back to ImageIO on the managed copy.
- **Filter bar:** `ReviewFilterBar`, a glass-hosted `UISegmentedControl` floating under the navigation bar (`additionalSafeAreaInsets` reserve its space; the grid scrolls underneath). Counts come from `catalog_counts` plus uncommitted import photos. Switching filters keeps the same moment of the shoot on screen (anchor photo, or the nearest surviving Select).
- **Selects:** Flag/Unflag from the loupe pill, `F`, or the thumbnail context menu (`toggle_flag`). While the loupe is open the grid is patched in place; Selects membership refreshes when it closes so the dismiss animation still finds its cell.
- **Focus loupe:** `PhotoViewerViewController` + `ZoomingPhotoCell`. Image tiers: grid thumbnail → screen-sized display image → full-resolution tiles (`TiledImageView`, a `CATiledLayer` whose detail levels reach 1:1). `LoupeImageLoader` follows the backend contract for culling: RAW shows the embedded full-size camera JPEG (`decode_photo` with `fastPreview`, so loupe colours match the thumbnails), JPEG decodes the original with ImageIO (no FFI copy). Display images are prefetched for neighbouring pages; full resolution is decoded only for the settled page (~0.3 s after paging stops) and released when it scrolls away. Double-tap / `Z` / the zoom chip animate between Fit and true 100% with a Photos-style critically damped spring (CADisplayLink at up to 120 Hz; the tapped pixel glides to the screen centre, any touch interrupts), honouring Reduce Motion (`LoupeZoomMath`); pinch goes to 200% of 1:1.
- **Position:** the photo last shown in the loupe is persisted with `set_last_viewed_photo` (debounced), so returning from the loupe or Edit, or reopening the project, scrolls back to it.
- **Edit:** the loupe's **Edit** (`E`) and the context menu call `open_tab` (open or focus) and push the Milestone 4 `EditWorkspaceViewController`.
- **Keyboard (early, ahead of Milestone 9):** loupe `←`/`→`, `F`, `E`, `Z`, `Esc`.

---

### Milestone 4 — Edit Workspace, Multi-Photo Tabs & Metal/Core Image Viewport (✅ Done)

**Dependency:** Backend Milestone 1, 2 & 4.

**Deliverables**
- **Multi-photo Tab system:**
  - **iPad:** Floating Liquid Glass horizontal tab strip along the top of the Edit workspace (`thumbnail + filename + flagged dot + close button + add tab`), drag-to-reorder tabs, and Tab Overview button.
  - **iPhone:** Compact Liquid Glass tab pill with horizontal swipe-to-switch adjacent tabs and tap-to-open **Tab Overview** card grid.
  - Switching tabs restores per-tab zoom/pan, active tool, and selected layer instantaneously.
- **120 Hz Metal / Core Image viewport (`PhotoCanvasView`):**
  - `MTKView` backed by a shared `CIContext` (`MTLDevice`) rendering the active photo proxy + live non-destructive adjustments and overlays directly on the GPU.
  - Smooth pinch-to-zoom, pan, double-tap 100% zoom, and press-and-hold (or toolbar toggle) **Before / After** instant comparison.
- **Filmstrip rail:** Collapsible bottom thumbnail strip synced with Review's active filter for one-tap jumping between shots.
- **Top chrome:** Liquid Glass toolbar housing **Undo**, **Redo**, **Flag**, **Before/After**, **Inspector toggle**, and **Export**.

**Exit Criteria**
- Opening 8+ photos in tabs and switching rapidly between them causes zero UI hitching and preserves per-tab zoom and edits.
- GPU preview stays locked at 60–120 fps during pinch/zoom and rapid Before/After toggling.

**Implementation Notes**
- **Workspace:** `EditWorkspaceViewController` (Sources/UI/Edit) hides the navigation bar and draws its own Liquid Glass chrome; edge/content pop swipes are disabled while editing so they never fight canvas panning (back button / `Esc`). Review pushes it with its active filter.
- **Tabs:** order, active tab and `TabViewState` live in `photo-core` (`open_tab`, `activate_tab`, `reorder_tab`, `close_tab`, `update_tab_view_state`). iPad/regular width: `EditTabStripView` (thumbnail, filename with faded extension, flagged dot, edited dot, close, long-press drag to reorder, context menu Close / Close Other Tabs) plus **+** (`AddTabPickerViewController`) and **Tab Overview**. iPhone/compact: `EditTabPillView` (swipe to switch adjacent tabs, VoiceOver adjustable, tap for overview). `TabOverviewViewController` is a Safari-style card grid; cards of edited photos are rendered with their edits.
- **Per-tab state:** zoom (`1` = Fit) and pan (normalized offset of the visible centre, `0` = centred) round-trip through `TabViewState` (`CanvasViewport`); tool and selected layer are preserved untouched. Viewports are cached in memory and persisted when switching away or leaving.
- **Instant switching:** `EditImageLoader` keeps the decoded 2048 px editing proxy (`photo-core` `Proxy` tier, demosaiced `FullQuality`) of every open tab in memory and prefetches them when the workspace opens; a tab switch only rebuilds a lazy Core Image graph (measured well under one frame in `EditWorkspaceTests`). Uncached tabs show the grid thumbnail first, then the proxy.
- **Canvas:** `PhotoCanvasView` is an on-demand `MTKView` (sRGB layer, `CADisableMinimumFrameDurationOnPhone` for 120 Hz on iPhone) drawn by one shared Metal-backed `CIContext` (`RenderContext`, non-linear sRGB working space, half-float intermediates), under a transparent `UIScrollView` that provides native pinch/pan/deceleration; each frame only re-maps the graph into the drawable. Double-tap / `Z` / the zoom chip spring between Fit and true 100% (full-resolution pixels); zooming past the proxy's density swaps in the full-resolution original (ImageIO for JPEG, `decode_photo` `FullQuality` for RAW), released on tab switch. Nearest-neighbour sampling beyond 2:1.
- **Preview math:** `EditPreviewRenderer` follows `crates/photo-core/RENDER_MATH.md` — geometry via `photo-core`'s `compute_safe_crop_transform` (same integral output size), Light & Color and the blur-region SDF mask as Metal Core Image kernels compiled at runtime (`CIKernel.kernels(withMetalString:)`, no offline Metal toolchain needed), Gaussian blur regions and Source-Over placed images. GPUs without dynamic-library support (e.g. the Simulator) fall back to an exact-math 3D LUT and `CIRoundedRectangleGenerator`. Parity tests against `render_photo_with_graph`: Light & Color ≥ 48 dB (56.6 dB on the LUT path; the kernel is bit-exact against the CPU reference), crop + blur region ≥ 42 dB.
- **Before / After:** press-and-hold on the canvas, the toolbar toggle or `\`. Before keeps the current crop & straighten so pixels line up, and drops tone and overlays; switching is a pure redraw.
- **Chrome:** Undo / Redo (`undo`/`redo`, `⌘Z`/`⇧⌘Z`), Flag (`F`), Before/After, Inspector (`⌘I`; read-only file info, Light & Color / crop values, layer stack and history — the container Milestone 5's tools plug into) and Export. iPad: top-bar glass toolbar and a floating inspector panel. iPhone: the top bar keeps back, the tab pill and (since Milestone 5) the tools button, and everything else lives in a native **⋯** menu (Undo/Redo stay open for repeated steps, Light & Color, Crop & Straighten, Flag, Show Before, Info, Export ▸ presets); Info opens as a native sheet (medium/large detents, canvas stays live behind the medium detent and the sheet follows tab switches and undo). A single tap on the photo hides all chrome. Export is a quick share for now: pick a newsroom preset, `photo-core` renders the JPEG, then the share sheet (Milestone 8 adds the Export screen).
- **Filmstrip:** `EditFilmstripView`, a collapsible glass rail (state remembered) showing Review's filter with a filter menu; changing it in either place updates both (`ReviewFilter.didChangeNotification`). Tap or `←`/`→` opens or focuses the photo's tab; open tabs are marked.
- **Keyboard (early, ahead of Milestone 9):** `⌘W`, `⌘1…9`, `⌃⇥`/`⌃⇧⇥`, `⌘Z`/`⇧⌘Z`, `F`, `Z`, `\`, `⌘I`, `←`/`→`, `Esc`.

---

### Milestone 5 — Crop, Straighten & Light/Color Controls (✅ Done)

**Dependency:** Backend Milestone 2 & 4.

**Deliverables**
- **Adaptive inspector container:** Collapsible floating Liquid Glass panel on iPad (dockable left/right or collapsed to maximize canvas) and sleek detent-based Liquid Glass bottom sheet on iPhone.
- **Crop & Straighten tool:**
  - Interactive rule-of-thirds crop overlay with corner/edge handles, aspect ratio presets (Free, Original, 3:2, 4:3, 16:9, 1:1), 90° rotate, and tactile tick-wheel **Straighten** dial (`-45°..=+45°`) with haptic detent at `0.0°`.
  - Auto-zooms/clamps smoothly so straightening never shows empty corners.
- **Light & Color tool:**
  - Precision sliders with tabular EV/numeric readouts and double-tap-to-reset for **Exposure**, **Contrast**, **Highlights**, **Shadows**, **White Balance (Temp & Tint)**, plus **Reset Adjustments**.
  - Continuous slider drags use `photo-core` gesture transactions so one drag = one Undo step.
- **Render parity test:** Automated XCTest comparing GPU `CIImage` preview output against `photo-core`'s reference CPU render within strict tolerance.

**Exit Criteria**
- Live slider scrubbing renders at full frame rate with zero lag, commits as a single undo entry on release, and visually matches the Rust exported JPEG.

**Implementation Notes**
- **Inspector container:** `EditToolPanelView` (Sources/UI/Edit/Tools) — a page switcher (**Light** · **Crop** · **Info**) above the active tool. iPad / regular width: the floating Liquid Glass panel, docked right or left (dock button in its header, remembered) and collapsed with its close button, the toolbar's inspector toggle or `⌘I`; Fit keeps the photo clear of it on either side. iPhone: `EditToolSheetViewController`, a native detent sheet (compact detent sized for Crop, medium for Light & Color; Liquid Glass at partial detents) opened from the sliders button next to **⋯** or the ⋯ menu's **Light & Color** / **Crop & Straighten**. The canvas stays live and interactive behind both detents and Fit follows the sheet's top edge. Info stays its own sheet on iPhone. The chosen page is written to the tab's `active_tool`, so each tab reopens on its own tool.
- **Light & Color:** `LightColorPanelView` with `AdjustmentSlider`s for Exposure (`±5 EV`, `+0.35 EV`), Contrast, Highlights, Shadows and White Balance Temperature / Tint (`−100…+100`, gradient tracks), tabular readouts, centre-origin fill, relative dragging (the thumb never jumps; only horizontal pans start, so the panel still scrolls), a soft haptic detent at 0, double-tap to reset and **Reset Adjustments**. A drag is one `photo-core` gesture (`begin_gesture` → `update_gesture` per step → `commit_gesture`) labelled with the slider's name, so Undo reads e.g. "Undo Exposure"; resets are labelled one-step gestures. Each step rebuilds only the lazy Core Image graph (Metal kernel on device, exact LUT on the Simulator) and redraws.
- **Crop & Straighten:** while the Crop page is visible the canvas switches to `CropToolController`: the whole photo (Light & Color applied) is drawn through an explicit transform (`CanvasCropPresentation`) and turned so the crop frame is an upright rectangle (`CropSpace`: `d = Mᵀ(q − centre)`, the same matrix `photo-core` samples with). `CropOverlayView` draws the dimmed surround, rule-of-thirds grid (a finer grid while straightening), corner and edge handles. Handles resize with the photo held still (aspect lock, minimum size, and binary-searched photo bounds so the frame never leaves the turned image; free drags slide along an edge), then the frame glides back to fill the canvas (critically damped, Reduce Motion aware). Dragging inside moves the photo under a fixed frame. The `StraightenDialView` tick wheel (`−45°…+45°`, 1° selection haptics, impact detent at `0.0°`, double-tap to level) turns the photo under a fixed frame; the frame is `photo-core`'s safe-clamped crop (`compute_safe_crop_transform`), so it zooms smoothly and never shows an empty corner. Aspect presets (Free, Original, 1:1, 3:2, 4:3, 16:9 with a landscape/portrait flip) go through `set_crop_aspect_ratio_lock`, 90° left/right through `rotate_photo_quarter_turn`, **Reset** restores the full uncropped frame. Each drag / straighten is one undo step ("Crop", "Straighten"). **Done**, `C`, `Return` or `Esc` leave crop mode; the canvas then shows the cropped result at Fit. Chrome dims while a handle or the dial is dragged.
- **photo-core change:** `rotate_photo_quarter_turn` now turns the crop rectangle and any fixed aspect lock with the image (a 3:2 landscape crop becomes the 2:3 portrait crop of the same pixels), so rotating never reframes the photo.
- **Notifications:** `PhotoStore.editsDidChange` is now always delivered on a later main-queue turn; the workspace ignores graphs it has already applied and anything posted mid-gesture.
- **Parity & tests:** `EditWorkspaceTests` compare the GPU preview with `render_photo_with_graph`: all six Light & Color sliders ≥ 48 dB, crop + straighten + quarter turn ≥ 40 dB / ΔE ≤ 0.75, full composite (crop, straighten, all sliders, rotated blur region) ≥ 40 dB / ΔE ≤ 0.80. `CropToolTests` cover the crop math (frame ↔ requested rect round trip, bounds, aspect-locked resize in a tilted photo, quarter turns, display fit), overlay hit testing, one-undo-step slider and crop gestures through the real workspace, aspect presets with undo, and the iPhone sheet.
- **Keyboard (early, ahead of Milestone 9):** `C` Crop, `Return` / `Esc` finish crop.

---

### Milestone 6 — General Layer Stack, Blur Regions & Placed Images (✅ Done)

**Dependency:** Backend Milestone 2 & 4.

**Deliverables**
- **Blur Region tool:**
  - Draw new blur regions directly on the photo canvas by dragging.
  - Select any blur region by tapping it on the canvas or in the Layers panel; drag to move, drag corner/edge handles to resize, adjust **Border Radius** (rectangle → rounded rect → pill/oval) and **Blur Intensity** live on the GPU.
- **Placed Image tool (Logos & Overlays):**
  - Import transparent PNG (or JPEG) overlays from Files or Photos into the project's asset store.
  - Direct canvas manipulation: move, pinch/handle resize (aspect ratio locked by default, optional unlock), two-finger or handle rotate, and **Opacity** slider.
- **Layers panel:**
  - Unified layer stack showing placed images and blur regions above the fixed **Source Photo** layer.
  - Supports tap-to-select, rename, drag-to-reorder z-order, eye visibility toggle, duplicate, and swipe-to-delete.

**Exit Criteria**
- Multiple overlapping blur regions and transparent PNG logos manipulate smoothly on canvas, reorder accurately in the Layers panel, undo/redo cleanly, and export identically via `photo-core`.

**Implementation Notes**
- **Layers page:** a fourth inspector page (**Light** · **Crop** · **Layers** · **Info** on iPad, the panel is now 340 pt wide; **Light** · **Crop** · **Layers** in the iPhone tools sheet, medium detent, and **Layers & Blur** in the ⋯ menu). `LayersPanelView` (Sources/UI/Edit/Layers) scrolls as one column so it works at the iPhone sheet's short detent. It shows **Draw Blur** / **Add Image**, the selected layer's controls, then the unified stack topmost-first with the fixed, locked **Source Photo** at the bottom (eye toggle, placed-image thumbnails). The selected layer's controls are **Border Radius** and **Blur Intensity** for blur regions; **Opacity**, **Rotation** and the aspect-ratio lock for placed images; plus Duplicate and Delete. Rows: tap to select (synced with the canvas), long-press and drag to reorder (`reorder_layer`), swipe for Duplicate / Delete, context menu for Rename… / Duplicate / Show-Hide / Delete. The tab's `active_tool` records `blur` / `placed_image` and its `selected_layer_id` the selection, so every tab reopens on its own layer.
- **Canvas manipulation:** while the Layers page is visible, `LayerToolController` drives `LayerOverlayView`, which sits above the canvas (like the crop overlay) but only claims touches on the **selected** layer's handles and body, or anywhere on the photo while Draw Blur is armed. Every other touch falls through to the canvas, so pan, pinch-zoom, double-tap and Before behave exactly as without the tool. A pinch resizes a layer only when both fingers are on it. Corner and edge handles resize with the opposite side held still, even on rotated boxes (placed images keep their ratio while locked and then show corner handles only). The knob above a placed image rotates it, snapping to quarter turns with a haptic. Dragging the body moves the layer. Pinch scales about the centre, and a two-finger twist rotates placed images. One-finger and two-finger input can hand over mid-gesture without a jump (re-based manipulation). Geometry never leaves the photo: drags stop at the edge and the free axis keeps sliding. From any other tool (or with the inspector closed), tapping a visible blur region or placed image selects it and opens Layers: the iPad inspector, or the iPhone tools sheet. Inside Layers, taps select layers (repeated taps cycle through overlapping ones), and tapping empty canvas clears the selection before it toggles chrome. `LayerOverlayView` draws dashed outlines for every visible overlay and the selection's accent outline, handles and the rounded blur-mask shape. Chrome dims while a layer is dragged. Overlays and handles hide while Before is shown.
- **Draw Blur:** armed from the panel or `B`. Dragging on the photo creates the region at touch-down and it follows the finger live on the GPU. A tap instead creates a default region (¼ of the short side) centred on the tap. Either way it is one undo step ("Draw Blur" / "Add Blur Region"), the new region is selected and Draw Blur disarms. New regions use the last chosen radius and intensity.
- **Undo:** every drag, pinch/twist and slider scrub is one `photo-core` gesture labelled by what it did ("Move Image", "Resize Blur", "Rotate Image", "Blur Intensity", "Opacity", …). Panel actions are single transactions ("Reorder Layer", "Delete Layer", "Duplicate Layer", "Rename Layer", "Toggle Layer Visibility", "Add Placed Image").
- **Placed images:** **Add Image** → Files (`UIDocumentPickerViewController`, PNG/JPEG/any image, picked as a copy) or Photos (`PHPickerViewController`, current representation so PNG transparency survives). `PlacedImageImporter` stages sRGB/untagged, upright PNG/JPEG byte-for-byte. Anything else, including wide-gamut / Adobe RGB profiles, EXIF-rotated JPEGs, HEIC and TIFF, becomes an upright sRGB PNG, because `photo-core` composites asset pixels as stored. `import_project_asset` validates the file and copies it into the project's `assets/` (deduplicated by content hash) off the main thread. The layer is named after the file, placed centred at 30 % of the photo in the asset's own aspect ratio, aspect-locked and selected.
- **Preview parity fixes:** the preview now loads placed assets the way `photo-core` does (no colour management, stored orientation). Placed-image opacity is applied to alpha only: `CIColorMatrix` works on un-premultiplied colour, so the Milestone 4 code had applied opacity twice to colour. A new parity test renders a crop, two overlapping blur regions (one rotated, round), a rotated semi-transparent PNG logo at 85 % opacity and a hidden full-frame blur, and asserts the full-composite threshold (≥ 40 dB / mean ΔE ≤ 0.80) against `render_photo_with_graph`.
- **photo-core change:** `update_placed_image` takes aspect-locked bounds that already carry the locked ratio as given and only re-fits a mismatched ratio, so an anchored handle resize near the photo's edge is never shifted.
- **Tests:** `LayerToolTests` covers box ↔ bounds mapping, anchored and aspect-locked resize of rotated boxes, edge clamping with sliding, move / pinch limits, handle hit testing, knob snapping, draw clipping, initial logo bounds, importer normalization, and workspace integration through `photo-core`: Draw Blur drag and tap, slider undo steps, tap selection and cycling, undo/redo following the selection, logo move, pinch + twist and handle resize, panel reorder / visibility / duplicate / delete / rename with undo, touch claiming (selected layer only, never during Before), the iPhone sheet and render parity.
- **Keyboard (early, ahead of Milestone 9):** `L` Layers, `B` Draw Blur, `⌘D` duplicate layer, `⌫` delete layer, `Esc` cancels Draw Blur, then clears the selection.

---

### Milestone 7 — Apple Neural Engine AI Detection (Faces & License Plates) (✅ Done)

**Dependency:** Backend Milestone 7.

**Deliverables**
- **On-device ANE detection engine (`AppleNeuralDetector`):**
  - Face detection via Apple **Vision** (`VNDetectFaceRectanglesRequest`, latest revision) running on the Apple Neural Engine.
  - License-plate detection via a bundled lightweight **Core ML** object-detection model (`.mlmodelc` compiled at build time, `MLModelConfiguration.computeUnits = .all` targeting the Neural Engine) with Vision `VNCoreMLRequest`.
  - Runs asynchronously off the main thread on the oriented proxy image, returning normalized bounding boxes, class labels, and confidence scores to `photo-core`.
- **Canvas detection overlay & multi-select:**
  - Displays crisp minimal indicators around every detected face and license plate (distinct from committed blur layers).
  - Tap detections individually to toggle multi-select, or use quick Liquid Glass chips: **Select All Faces**, **Select All Plates**, **Clear**.
  - Floating Liquid Glass manipulation bar while objects are selected: live preview of **Border Radius** and **Blur Intensity**, and **Apply Blur (N)** to commit editable blur layers into the stack.

**Exit Criteria**
- Detection completes in `< 150 ms` on Apple Silicon iPad/iPhone without blocking canvas pan/zoom.
- Multi-selecting 4 faces and 2 license plates, tuning border radius & intensity, and applying creates 6 editable blur layers in one undoable action and persists cleanly in the project.

**Implementation Notes**
- **Detector (`Sources/Detection/AppleNeuralDetector.swift`):** one `AppleNeuralDetector` per kind, each also a `PlatformObjectDetector`. Faces: `VNDetectFaceRectanglesRequest` at its newest supported revision (signature `apple.vision.face` / `vn-rev<N>`). Plates (signature `apple.plate`): the bundled `LicensePlateDetector.mlmodelc` through `VNCoreMLRequest` (`MLModelConfiguration.computeUnits = .all`, version `coreml-<model version>`). Every Vision request selects the Neural Engine on each compute stage that offers it (`supportedComputeStageDevices` → `setComputeDevice`); the Simulator only has the CPU. Vision's lower-left boxes become `photo-core`'s top-left normalized inputs, clipped to the image.
- **Plate model & build:** a new **Compile Core ML Models** build phase compiles every `*.mlmodel` / `*.mlpackage` in `apps/ios/Resources/Models` into the bundle (`xcrun coremlcompiler`), so a model is a drop-in (see that folder's README; e.g. a free Create ML object detector). **No model is checked in yet** — no plate model with a redistribution-friendly license was available — so plates currently come from the fallback: Vision's on-device text recognizer (fast path) finds short upper-case alphanumeric strings with a digit on a plate-shaped line, grown to the enclosing rectangle from `VNDetectRectanglesRequest` (version `vision-text-1`). Both back ends share the detector ID, so adding a model supersedes cached fallback results instead of adding to them.
- **Running detection (`PhotoStore+Detection.swift`):** per detector, `has_cached_detections` first (empty results are cached too), then inference on the **editing proxy already decoded in memory** (`photo-core`'s oriented `Proxy` tier) and `submit_detections`; with no proxy in memory `photo-core` decodes its own and calls the detector back (`run_object_detector`). Face and plate detectors run concurrently on a background queue, so the canvas keeps panning and zooming and the run takes as long as the slower one. **Scan Again** forces a re-run.
- **Detect mode (`Sources/UI/Edit/Detection`):** entered from **Detect Faces & Plates** in the Layers page, the sparkles button in the iPad toolbar capsule, the iPhone **⋯** menu or `D`; the tab's `active_tool` becomes `ai_detect`, so each tab reopens in it. `DetectionToolController` owns the run state and selection actions; `DetectionOverlayView` draws minimal rounded outlines from `projected_detections` (already through crop / straighten / quarter turns): dashed `aiDetected` green, solid accent blue with a faint fill when selected, a faint dotted outline once a detection has its blur layer. The overlay never takes touches: canvas taps are forwarded, so pinch / pan / double-tap work on top of faces; the smallest box under a tap toggles (light haptic). VoiceOver gets one element per detection ("Face 2", selected / blurred) that toggles it.
- **Floating bar (`DetectionBarView`):** a Liquid Glass panel at the bottom of the canvas area (full width on iPhone, 420 pt centred beside the inspector on iPad): "3 faces · 1 plate" (spinner while detecting), Scan Again, Done; chips **All Faces**, **All Plates**, **Clear** (`select_all_by_kind`, `clear_detection_selection`). With a selection it grows **Border Radius** / **Blur Intensity** sliders and the prominent **Apply Blur (N)**. Fit reserves the expanded bar's height while detecting, so selecting never moves the photo.
- **Live preview & apply:** while detections are selected the canvas renders a preview graph — the real graph plus the blur region each selected detection would get (oriented bounds + rotation from `photo-core`, grown by the same 15 % padding; an already-blurred detection previews on its own layer) — on the GPU, without touching `photo-core`. **Apply Blur (N)** (or `Return`) calls `create_blur_layers_from_selection_with_options` (linked to the detection, existing linked layers updated in place, selection cleared): one undo step, "Blur Detected Objects". Slider values are shared with Draw Blur's "last chosen" settings.
- **Interplay:** the Layers tool is suspended while detecting (the Layers page shows the stack and **Done Detecting**); selecting a layer row, Draw Blur, Add Image, the Crop page or (iPhone) the tools sheet ends detection. Before (button or press-and-hold) and hidden chrome hide the outlines and the preview. `Esc` clears the selection, then leaves detection.
- **Tests:** `DetectionTests` cover box conversion, signatures, plate heuristics, proxy decoding, the text fallback on a rendered plate, Vision on a 2048 px proxy (the `< 150 ms` budget is asserted on devices; the Simulator runs Vision on the CPU), `photo-core` caching incl. empty results and the callback path, preview padding, and the workspace end to end: 4 faces + 2 plates selected by tap and chip, tuned, applied → 6 linked blur layers matching the preview geometry, one undo / redo step, persisted across a reopen; re-apply updates linked layers in place; tab tool memory, Crop / Draw Blur hand-over, Before, Fit clearance and the iPhone sheet hand-over.
- **Keyboard (early, ahead of Milestone 9):** `D` Detect, `Return` Apply Blur, `Esc` clear selection / leave.

---

### Milestone 8 — IPTC Captions, Newsroom Export & Project Sharing

**Dependency:** Backend Milestone 5 & 6.

**Deliverables**
- **Caption & Credits panel:** Clean keyboard-friendly form for **Caption**, **Byline**, and **Credit**, quick newsroom templates / recent bylines, and optional "Apply Byline & Credit to All Selects".
- **Export screen:**
  - Shows queued photos (current photo or Selects) and total count at top.
  - Newsroom JPEG preset picker + editable dimensions & quality controls + destination picker (Files, Photos Library, Share Sheet).
  - Explicit **IPTC Metadata** status badge (warning if any queued photo is missing a caption).
  - Primary button labeled **Export 1 Photo** or **Export N Photos** with cancellable progress indicator backed by `photo-core`'s export engine.
- **Cross-platform Project Sharing:**
  - **Share Project** packages the `.photoproject` bundle via `photo-core` and presents `UIActivityViewController` (AirDrop to Mac, Files, external drive).
  - Opening a `.photoproject` bundle from Files or AirDrop registers a custom UTType (`org.photoeditor.project`) and imports cleanly into the Projects list with selects, tabs, layer stacks, logos, and captions intact.

**Exit Criteria**
- Exported JPEGs contain valid UTF-8 IPTC captions/bylines/credits readable by macOS Preview, Photo Mechanic, and ExifTool.
- A project started on iPad transfers via AirDrop to Desktop and opens with identical selects, crop, adjustments, blur layers, placed logos, and captions.

---

### Milestone 9 — iPadOS Pro Ergonomics, Accessibility & Hardware Validation

**Deliverables**
- **iPadOS productivity:** Hardware keyboard shortcuts (`F` Flag, `Z` 100% zoom, `\` Before/After, `⌘Z`/`⇧⌘Z` Undo/Redo, `⌘W` Close Tab, `⌘1..9` Switch Tab, `⌘E` Export), trackpad pointer hover effects (`UIPointerInteraction`), Apple Pencil precision drawing for blur regions, Stage Manager / Split View responsive resizing, and multi-window scene support.
- **Liquid Glass & Accessibility audit:** Verify VoiceOver announcements, Dynamic Type scaling, Reduce Motion, Reduce Transparency, and Increase Contrast across iPhone & iPad in Dark and Light modes.
- **Physical device validation:** End-to-end field-workflow pass on physical iPhone and iPad hardware (USB-C SD card import → 200-photo review & 100% focus culling → multi-tab editing → ANE face/plate detection & blur → IPTC captioning → batch JPEG export → AirDrop project handoff).

**Exit Criteria**
- Zero memory warnings or crashes during a 200-photo RAW+JPEG field test on physical iPad/iPhone.
- All automated `PhotoEditorTests` and `cargo test --workspace` suites pass cleanly.

---

### Milestone 10 — Core ML Tensor Runner for the Trained Plate Model

**Dependency:** Backend Milestone 9. Full design: [license-plate-detection.md](license-plate-detection.md). Can ship before Milestones 8 and 9.

**Deliverables**
- **`CoreMLTensorRunner` (`Sources/Detection`):** implements `PlatformTensorRunner`; loads `LicensePlateDetector.mlmodelc` once with `MLModelConfiguration.computeUnits = .all`, wraps each `TensorDto` in an `MLMultiArray`, runs `prediction(from:)` and returns the named output arrays. No Vision and no box decoding in Swift.
- **Bundling:** `LicensePlateDetector.mlpackage` and `LicensePlateDetector.manifest.json` in `Resources/Models` (the existing **Compile Core ML Models** phase compiles the model; the manifest is copied as a resource).
- **Wiring (`PhotoStore+Detection.swift`):** plates run through `run_tensor_detector` with the bundled manifest, concurrently with Vision faces as today. With no model bundled, `AppleNeuralDetector`'s text fallback (`vision-text-1`) still runs; with a model, only the model's plates are shown.
- **Detect mode:** unchanged UI; plate boxes come from the model. The bar's "No faces or plates found" state appears only after both detectors finish.

**Exit Criteria**
- Xcode's Core ML performance report shows the plate model running on the Neural Engine on a physical iPhone and iPad.
- A full detection run (faces + plates, full frame + tiles) completes in `< 150 ms` on a physical Apple Silicon iPhone / iPad without blocking canvas pan / zoom.
- `PhotoEditorTests` cover the runner on rendered plates in the Simulator, and the on-device suite asserts parity with the ONNX reference within Backend Milestone 9's tolerance.
