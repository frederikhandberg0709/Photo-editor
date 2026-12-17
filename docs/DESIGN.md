# UI Design Guide

Read this before designing or implementing any screen in `apps/ios`, `apps/desktop`, `apps/android`, or a future native AppKit macOS app.

## 1. Design Philosophy

Photo-editor is a field tool for electronic news gathering (ENG) photographers working on deadline. Every visual decision serves one rule: **the photograph is the sole hero; the interface gets out of the way.**

- **Clean & Minimalistic:** Strip chrome down to what the photographer needs right now. Secondary or infrequent actions belong in menus, context menus, or collapsible inspector sheets—never permanently crowding the canvas.
- **Color-Accurate Neutral Canvas:** Unlike entertainment apps, an editorial photo editor must never bias exposure or white-balance judgment. The editing viewport sits on a calibrated neutral dark gray/charcoal backdrop (with an optional neutral light workspace for bright outdoor glare), free of chromatic tints or ambient artwork bleed.
- **Liquid Glass Chrome (Apple Platforms):** On iOS/iPadOS (and macOS if a native AppKit frontend is added), floating chrome—top toolbars, tab pills, collapsible inspector panels, filmstrip rails, and quick-action capsules—uses Apple's **Liquid Glass** language so controls float weightlessly over the canvas while preserving spatial context and legibility.
- **Speed Under Deadline:** Every core action (flagging selects, switching tabs, toggling Before/After, 100% focus zoom, applying blur to AI-detected faces/plates, exporting) is reachable in 1–2 taps or a single keyboard shortcut.

---

## 2. Liquid Glass System (iOS / iPadOS & Future macOS AppKit)

### Material Hierarchy

Liquid Glass is reserved for **navigation and control chrome floating above content**—never applied to the photo itself, never stacked glass-on-glass redundantly, and never obscuring fine image edges during crop or blur drawing.

| Surface | iOS / iPadOS 26+ (UIKit) | Fallback (iOS 17–25) | Future macOS (AppKit) | Behavior |
| --- | --- | --- | --- | --- |
| Primary floating toolbars, top tab bar, action capsules | `UIVisualEffectView(effect: UIGlassEffect(style: .regular))` inside `UIGlassContainerEffect` | `UIBlurEffect(style: .systemChromeMaterial)` + subtle `0.5 pt` hairline border | `NSGlassEffectView` (`regular`) | Morphs smoothly when controls expand/collapse; automatically adapts legibility to the photo underneath. |
| Collapsible inspector & Layers panel (iPad/iPhone) | `UIGlassEffect(style: .regular)` floating sheet/sidebar with `20–24 pt` corner radius | `UIBlurEffect(style: .systemThickMaterial)` | `NSGlassEffectView` / `NSVisualEffectView(.hudWindow)` | Detaches slightly from screen edge (`12 pt` inset on iPad) so the canvas breathes around it; slides away completely during full-screen inspection or canvas gestures. |
| Subtle canvas HUD chips (zoom %, Before/After badge, AI detection count pill) | `UIGlassEffect(style: .clear)` or `regular` interactive capsule | `UIBlurEffect(style: .systemUltraThinMaterial)` | `NSGlassEffectView` (`clear`) | Auto-fades to low prominence during active pan/zoom or brush/region drag. |
| Interactive glass buttons (Flag, Undo, Export, Add Tab) | `UIButton.Configuration.glass()` / `.prominentGlass()` (for primary **Export** / **Apply Blur**) | Translucent capsule with `0.94` press scale | Glass bezel / `NSButton` borderless glass | Tactile press spring, subtle specular highlight, clear active tint. |
| Photo canvas backdrop | Solid neutral calibrated matte (`#141416` dark / `#E8E8EC` light) — **never glass** | Same solid neutral matte | Same solid neutral matte | Guarantees accurate exposure, highlight, shadow, and white-balance judgment. |

### Liquid Glass Rules

1. **Group neighboring floating controls in a `UIGlassContainerEffect`** so adjacent pills (e.g., Undo/Redo, Before/After, Tool switcher, Tab bar) share coherent refraction and fluidly merge/separate without harsh seams.
2. **Reserve `.prominentGlass()` / filled accent for one primary action per screen** (e.g., **Export N Photos**, **Import Selected**, or **Apply Blur** to selected AI detections).
3. **Auto-dim/hide chrome while manipulating the canvas:** When dragging a crop handle, straightening dial, or blur region, collapse non-essential chrome or dim inspector panels slightly so the full frame is unobstructed.
4. **Respect Reduce Transparency & Increase Contrast:** When `UIAccessibility.isReduceTransparencyEnabled` is true, swap glass effects for high-contrast solid neutral surfaces (`#1F1F23` dark / `#F5F5F7` light) with crisp `1 pt` borders.

### Non-Apple Platforms (Qt QML Desktop & Android Compose)

Keep the same calm, minimalistic, photo-first layout and token hierarchy while feeling idiomatic on each OS:
- **Desktop (Qt 6 / QML on macOS, Windows, Linux):** Neutral dark/light canvas, translucent frosted panels (`MultiEffect` blur with `0.5–1 px` hairline borders that brighten subtly on hover), crisp Lucide vector icons, rubber-banding scroll views, and zero heavy window chrome.
- **Android (Jetpack Compose / Material 3):** Neutral dark/light canvas, M3 tonal elevation surfaces and subtle translucent floating toolbars, edge-to-edge layout, Material Symbols icons.

---

## 3. Color Tokens

Never hardcode colors in views. Define semantic tokens in each frontend (`AppTheme` in UIKit, `ThemePalette.qml` in Qt, `PhotoEditorTheme` in Compose).

| Token | Dark Mode (Default) | Light Mode | Usage |
| --- | --- | --- | --- |
| `canvasBackdrop` | `#121214` (pure neutral) | `#E5E5EA` | Behind the active photo in Review and Edit. Zero chromatic cast. |
| `surfaceBase` | `#1A1A1D` | `#F5F5F7` | Projects grid, Import grid, Export view background. |
| `surfaceElevated` | `#242428` | `#FFFFFF` | Cards, non-glass fallback sheets, modal dialogs. |
| `borderHairline` | `rgba(255,255,255,0.10)` | `rgba(0,0,0,0.08)` | Subtle container and divider borders. |
| `borderHover` | `rgba(255,255,255,0.22)` | `rgba(0,0,0,0.18)` | Hover/focus border intensity boost on desktop & iPad pointer. |
| `textPrimary` | `rgba(255,255,255,0.94)` | `rgba(0,0,0,0.90)` | Titles, active tab labels, primary values. |
| `textSecondary` | `rgba(255,255,255,0.65)` | `rgba(0,0,0,0.60)` | Metadata, IPTC hints, timestamps. |
| `textMuted` | `rgba(255,255,255,0.42)` | `rgba(0,0,0,0.40)` | File extensions, inactive badges, ruler ticks. |
| `accentPrimary` | `#0A84FF` (system blue) | `#007AFF` | Primary action (Export, Import Selected, active tool, active tab indicator). |
| `flagSelect` | `#FF9F0A` (editorial amber) | `#E08600` | Flagged "Select" badge—immediately scannable without clashing with skin tones. |
| `aiDetected` | `#30D158` (unselected) / `#0A84FF` (selected) | `#248A3D` / `#007AFF` | AI-detected face & license plate bounding outlines. |
| `destructive` | `#FF453A` | `#D70015` | Delete layer, discard edits, remove project. |

---

## 4. Typography, Spacing & Iconography

- **Font family:** System UI sans-serif (`SF Pro` on Apple, system sans on Desktop/Android).
- **Tabular figures everywhere numbers move:** Exposure (`+0.35 EV`), contrast, straighten degrees (`-1.4°`), crop ratios, zoom (`100%`), blur intensity, pixel dimensions (`2048 × 1365`), and photo counts **must** use monospaced/tabular digits (`UIFont.monospacedDigitSystemFont`) so sliders never jitter.
- **Type scale:**
  - Screen title (Projects / Export): `28 pt` Bold (collapses cleanly into navigation bar).
  - Section / Inspector group title: `15 pt` Semibold.
  - Tab label / Layer row / Control label: `13 pt` Medium.
  - Readout value / Badge / Metadata: `12 pt` Regular/Medium (tabular).
  - Micro label (filmstrip index, file format badge `RAW` / `JPG`): `10 pt` Semibold uppercase, `+0.5 pt` tracking.
- **Spacing scale:** `4 / 8 / 12 / 16 / 20 / 24 pt`. Minimum touch target on iOS/iPadOS and Android is `44 × 44 pt`.
- **Corner radii:** `8 pt` (thumbnails, compact pills), `12 pt` (layer rows, inspector cards), `16–20 pt` (project cards, floating panels), full capsule (`height / 2`) for Liquid Glass toolbars and tabs.
- **Icons:**
  - iOS/iPadOS & macOS AppKit: **SF Symbols** (consistent Medium weight, hierarchical rendering for state).
  - Desktop Qt QML: **Lucide** vector icons (`24 px` viewbox, `2 px` stroke).
  - Android: **Material Symbols** (Rounded, `24 dp`).
  - Never use raw emoji as UI chrome icons.

---

## 5. Multi-Photo Tab Functionality

Editing multiple photos rapidly—comparing exposures across a sequence, copying captions, or bouncing between two breaking-news frames—is a core requirement.

### Behavior
- Opening a photo from **Review** or **Projects** opens (or focuses) a **Tab** in the Edit workspace.
- Each tab preserves its own transient viewport state (zoom scale, pan offset, active tool group, selected layer) alongside its Rust-owned photo ID and edit/dirty state.
- Tabs display: compact square thumbnail (`20 × 20 pt`), short filename (faded extension), optional **Flagged** amber dot, and an **Unsaved/Edited** subtle indicator.
- Drag-to-reorder tabs, close individual tabs (or close others), and `⌘W` / `⌘1..9` / `⌃⇥` switching on iPadOS & Desktop.
- **No data loss on tab switch:** Edits are non-destructive and immediately committed to the project's edit session in `photo-core`.

### Platform Presentation
- **iPad & Desktop:** A sleek horizontal floating **Liquid Glass tab strip** along the top of the Edit workspace (centered between the back/project button and primary Export/Inspector toggles), plus a `+` button to pick another photo from the project and a grid overview button when many tabs are open.
- **iPhone (compact width):** A compact Liquid Glass **tab pill** in the top navigation bar showing the active photo title + tab count badge (e.g., `3`). Swiping horizontally on the pill switches adjacent tabs; tapping opens a smooth **Tab Overview** card grid (matching modern iOS Safari / HappyNotes tab ergonomics).

---

## 6. Workflow Screens & Layout Blueprints

The workflow flows cleanly from **Projects → Import → Review ↔ Edit → Export**, with Review and Edit sharing the current photo selection.

### 6.1 Projects
- Header with **New Project** (prominent) and **Open Project**.
- Clean responsive grid of project cards: 16:10 cover photo, project name, photo/select count, and last-edited relative timestamp.
- Each card's `⋯` menu provides **Rename**, **Share Project** (packages editable project + source images + layer assets), and **Delete**.

### 6.2 Import
- Source picker sidebar/segmented strip: **Device / Files**, **Memory Cards**, **External Drives**.
- Multi-select thumbnail grid with `RAW` / `JPG` format pill, focused preview pane (on iPad/Desktop; long-press or inspect button on iPhone), and floating Liquid Glass **Import Selected (N)** capsule.

### 6.3 Review
- Thumbnail grid occupies almost the entire screen.
- Top floating Liquid Glass segmented filter: **All Photos** | **Selects**.
- Tap any photo for full-screen focus inspection: double-tap or pinch for instant **100% (1:1 pixel)** focus check, swipe left/right between shots, tap **Flag** (or press `F`) to mark/unmark selects, tap **Edit** (or press `E`) to open directly in an Edit tab. Returning to the grid restores the exact scroll position.

### 6.4 Edit (Canvas, Tabs, Filmstrip, Layers & AI Detection)

```text
┌──────────────────────────────────────────────────────────────────────────┐
│ [◀ Review]   [ 🖼 IMG_0412 × | 🖼 IMG_0418 ● × | + ]   [↩][↪] [◐] [Export]│  <- Liquid Glass bar + Tabs
├──────────────────────────────────────────────────────┬───────────────────┤
│                                                      │ [Crop][Light]     │  <- Desktop: docked sidebar
│                                                      │ [Blur][Caption]   │     iPad: collapsible glass panel
│                                                      │ [Layers]          │     iPhone: bottom sheet
│                   PHOTO CANVAS                       ├───────────────────┤
│           (neutral calibrated backdrop)              │ Layers            │
│                                                      │ ┌───────────────┐ │
│        ┌ ─ ─ ─ ┐  <- AI detected face (tap/multi)    │ │ 👁 Logo.png   │ │
│        │  😊   │     select to blur                  │ │ 👁 Blur #2    │ │
│        └ ─ ─ ─ ┘                                     │ │ 👁 Blur #1    │ │
│                                                      │ │ 🖼 Source     │ │
│                                                      │ └───────────────┘ │
│                                                      │ Selected Controls │
│   [ 100% ]   [ ✨ AI Detect: 3 faces · 1 plate ]     │ Strength  ━━●━━   │
├──────────────────────────────────────────────────────┴───────────────────┤
│  [ ▭ ][ ▭ ][ ▭ ][ ★ ▭ ][ ▭ ][ ▭ ][ ▭ ]   (collapsible filmstrip rail)    │
└──────────────────────────────────────────────────────────────────────────┘
```

- **Center:** Maximum-area GPU-accelerated photo canvas with smooth pinch-to-zoom, pan, double-tap 100% toggle, and press-and-hold (or toolbar button) **Before / After** comparison.
- **Bottom:** Compact collapsible **Filmstrip** for rapid stepping across shots in the project (synchronized with Review's active filter).
- **Tool Groups:** **Crop & Straighten**, **Light & Color** (Exposure, Contrast, Highlights, Shadows, White Balance Temp/Tint), **Blur**, **Caption & Credits** (IPTC), and **Layers**.
- **General Layer Stack:**
  - Bottom fixed layer: **Source Photo** (crop, straighten, light & color).
  - Overlay layers above: **Blur Regions** (move, resize handles, border radius, blur intensity) and **Placed Images** (e.g., transparent PNG station/agency logos with move, resize with aspect-ratio lock by default, rotate, opacity).
  - Layers panel supports tap-to-select (synced with canvas selection), rename, drag-to-reorder, visibility eye toggle, and delete.
- **AI Detection UX (Apple Neural Engine on iOS/iPadOS):**
  - Trigger **Detect Objects** (or auto-scan in the Blur tool) to detect faces and license plates on-device via the Apple Neural Engine.
  - Detected objects render as crisp, minimal rounded dashed outlines directly over the photo—never cluttering with heavy labels.
  - Tap individual outlines (or drag-select / **Select All Faces** / **Select All Plates**) to multi-select detections.
  - A compact floating Liquid Glass action bar appears while detections are selected: **Border Radius** slider, **Blur Intensity** slider, and **Apply Blur (N)**, which creates editable blur layers (grouped or individual) in the layer stack.

### 6.5 Export
- Top summary strip: queued photos (active photo or flagged Selects) with thumbnail strip and count.
- Newsroom preset selector (e.g., *Wire Standard 2048px · 85%*, *Web Fast 1600px · 80%*, *Full Resolution · 92%*, plus custom presets).
- Explicit controls for max dimensions, JPEG quality, destination folder/share sheet, and an **IPTC Metadata Included** indicator summarizing Caption, Byline, and Credit coverage (flagging any queued photo missing a caption).
- Single clear primary button: **Export 1 Photo** or **Export N Photos**.

---

## 7. Motion & Interaction

- **Snappy editorial timing:** `120 ms` micro-interactions (button press, flag toggle), `200–250 ms` spring panel/sheet transitions, `0 ms` instant pixel switch on Before/After hold so the eye can accurately compare edits.
- **120 Hz ProMotion target on iPad Pro / iPhone Pro:** Never block the main thread with image decoding, AI inference, or disk I/O. Pan, pinch, slider scrub, and blur-handle drag must remain locked to display refresh rate.
- **Haptics (iOS/iPadOS):** Light impact when snapping straighten to `0.0°`, hitting default slider ticks, flagging a select, or toggling an AI detection selection.

## 8. Accessibility

- Every control exposes clear accessibility labels, traits, and values (e.g., `"Exposure, plus 0.50 EV"`).
- Full Dynamic Type support for inspector panels, lists, and settings without clipping controls.
- Full hardware keyboard support on iPadOS & Desktop (`F` Flag, `Z` 100% Zoom, `\` Before/After, `⌘Z`/`⇧⌘Z` Undo/Redo, `⌘E` Export, `⌘W` Close Tab, `←`/`→` Next/Prev photo).
- Reduce Motion replaces spring transitions with fast cross-dissolves; Reduce Transparency swaps glass for opaque high-contrast surfaces.
