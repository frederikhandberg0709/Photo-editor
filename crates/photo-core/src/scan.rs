//! Read-only discovery of importable photos inside a folder (memory card `DCIM` trees, external
//! USB-C drives, or Files locations).
//!
//! Scanning never opens file contents and never writes anything: it only lists directory entries
//! and stats them, so mounting a camera card and browsing it before import is always safe.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::CoreError;
use crate::metadata::classify_photo_format;
use crate::model::PhotoFormat;

/// Default maximum directory depth walked below the scan root (camera cards use
/// `DCIM/100CANON/IMG_0001.CR3`, so 8 levels is generous while bounding pathological trees).
pub const IMPORT_SCAN_DEFAULT_MAX_DEPTH: u32 = 8;

/// Hard cap on candidates returned by a single scan to bound memory on huge drives.
pub const IMPORT_SCAN_MAX_CANDIDATES: usize = 50_000;

/// Options controlling an import folder scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportScanOptions {
    /// Walk sub-folders (camera cards nest photos under `DCIM/<NNN>XXXXX`).
    pub recursive: bool,
    /// Maximum depth below the root that is visited when `recursive` is set.
    pub max_depth: u32,
}

impl Default for ImportScanOptions {
    fn default() -> Self {
        Self {
            recursive: true,
            max_depth: IMPORT_SCAN_DEFAULT_MAX_DEPTH,
        }
    }
}

/// A supported photo discovered by [`scan_import_candidates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCandidate {
    pub path: PathBuf,
    pub file_name: String,
    /// Folder relative to the scan root using `/` separators (empty for the root itself).
    pub relative_dir: String,
    pub format: PhotoFormat,
    pub file_size_bytes: u64,
    pub modified_unix_secs: Option<i64>,
}

/// Result of scanning a folder for importable photos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportScanReport {
    pub candidates: Vec<ImportCandidate>,
    pub raw_count: u32,
    pub jpeg_count: u32,
    /// Regular files that were skipped because their format is not supported.
    pub skipped_unsupported: u32,
    /// Sub-folders that could not be read (permission or I/O errors).
    pub unreadable_dirs: Vec<String>,
    /// `true` when the scan stopped at [`IMPORT_SCAN_MAX_CANDIDATES`].
    pub truncated: bool,
}

/// Lists supported RAW/JPEG photos under `root` without reading or modifying any file contents.
///
/// Hidden entries (`.Trashes`, `.Spotlight-V100`, AppleDouble `._IMG_0001.CR3` resource forks) and
/// symbolic links are skipped. Candidates are sorted by folder, then by file name using natural
/// (numeric-aware) ordering so `IMG_2.JPG` precedes `IMG_10.JPG`.
pub fn scan_import_candidates(
    root: &Path,
    options: &ImportScanOptions,
) -> Result<ImportScanReport, CoreError> {
    let meta = fs::metadata(root)?;
    if !meta.is_dir() {
        return Err(CoreError::InvalidArgument(format!(
            "import scan root is not a folder: {}",
            root.display()
        )));
    }

    let mut report = ImportScanReport::default();
    // Read the root strictly so an unreadable root surfaces as an error rather than an empty scan.
    let root_entries = fs::read_dir(root)?;
    let mut stack: Vec<(PathBuf, u32)> = Vec::new();
    visit_dir(
        root,
        root,
        root_entries,
        0,
        options,
        &mut report,
        &mut stack,
    );
    while let Some((dir, depth)) = stack.pop() {
        if report.truncated {
            break;
        }
        match fs::read_dir(&dir) {
            Ok(entries) => visit_dir(root, &dir, entries, depth, options, &mut report, &mut stack),
            Err(_) => report.unreadable_dirs.push(relative_dir(root, &dir)),
        }
    }

    report.candidates.sort_by(|a, b| {
        natural_cmp(&a.relative_dir, &b.relative_dir)
            .then_with(|| natural_cmp(&a.file_name, &b.file_name))
    });
    report.unreadable_dirs.sort();
    Ok(report)
}

/// Scans a list of individually picked files (e.g. a multi-selection from a document picker),
/// classifying each without reading its contents. Unsupported and non-regular files are counted
/// in `skipped_unsupported`; input order is preserved.
pub fn classify_import_files<P: AsRef<Path>>(paths: &[P]) -> ImportScanReport {
    let mut report = ImportScanReport::default();
    for path in paths {
        let path = path.as_ref();
        let Ok(meta) = fs::metadata(path) else {
            report.skipped_unsupported += 1;
            continue;
        };
        if !meta.is_file() {
            report.skipped_unsupported += 1;
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            report.skipped_unsupported += 1;
            continue;
        };
        if is_hidden_name(file_name) {
            report.skipped_unsupported += 1;
            continue;
        }
        match classify_photo_format(path) {
            Some(format) => push_candidate(&mut report, path, file_name, "", format, &meta),
            None => report.skipped_unsupported += 1,
        }
    }
    report
}

fn visit_dir(
    root: &Path,
    dir: &Path,
    entries: fs::ReadDir,
    depth: u32,
    options: &ImportScanOptions,
    report: &mut ImportScanReport,
    stack: &mut Vec<(PathBuf, u32)>,
) {
    let rel_dir = relative_dir(root, dir);
    for entry in entries.flatten() {
        if report.truncated {
            return;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_hidden_name(name) {
            continue;
        }
        // `file_type` never follows symlinks, so link loops cannot trap the walker.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if options.recursive && depth < options.max_depth {
                stack.push((path, depth + 1));
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        match classify_photo_format(&path) {
            Some(format) => {
                let Ok(meta) = entry.metadata() else { continue };
                push_candidate(report, &path, name, &rel_dir, format, &meta);
            }
            None => report.skipped_unsupported += 1,
        }
    }
}

fn push_candidate(
    report: &mut ImportScanReport,
    path: &Path,
    file_name: &str,
    rel_dir: &str,
    format: PhotoFormat,
    meta: &fs::Metadata,
) {
    if report.candidates.len() >= IMPORT_SCAN_MAX_CANDIDATES {
        report.truncated = true;
        return;
    }
    match format {
        PhotoFormat::Raw => report.raw_count += 1,
        PhotoFormat::Jpeg => report.jpeg_count += 1,
    }
    let modified_unix_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    report.candidates.push(ImportCandidate {
        path: path.to_path_buf(),
        file_name: file_name.to_string(),
        relative_dir: rel_dir.to_string(),
        format,
        file_size_bytes: meta.len(),
        modified_unix_secs,
    });
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

fn relative_dir(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root)
        .map(|rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default()
}

/// Case-insensitive natural ordering: digit runs compare numerically.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let an = take_digits(&mut ai);
                let bn = take_digits(&mut bi);
                let at = an.trim_start_matches('0');
                let bt = bn.trim_start_matches('0');
                let ord = at.len().cmp(&bt.len()).then_with(|| at.cmp(bt));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ac), Some(bc)) => {
                let ord = ac.to_lowercase().cmp(bc.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn take_digits(iter: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut out = String::new();
    while let Some(c) = iter.peek().copied() {
        if !c.is_ascii_digit() {
            break;
        }
        out.push(c);
        iter.next();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("photo-scan-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn scans_camera_card_tree_naturally_sorted_and_skips_hidden() {
        let root = temp_root("card");
        touch(&root.join("DCIM/100CANON/IMG_10.CR3"), b"raw10");
        touch(&root.join("DCIM/100CANON/IMG_2.JPG"), b"jpg2");
        touch(&root.join("DCIM/100CANON/IMG_2.CR3"), b"raw2");
        touch(&root.join("DCIM/100CANON/._IMG_2.CR3"), b"appledouble");
        touch(&root.join("DCIM/101CANON/IMG_0001.nef"), b"nef");
        touch(&root.join("DCIM/100CANON/MVI_0003.MP4"), b"video");
        touch(&root.join(".Trashes/IMG_9.JPG"), b"trash");
        touch(&root.join("MISC/notes.txt"), b"txt");

        let report = scan_import_candidates(&root, &ImportScanOptions::default()).unwrap();
        let names: Vec<_> = report
            .candidates
            .iter()
            .map(|c| format!("{}/{}", c.relative_dir, c.file_name))
            .collect();
        assert_eq!(
            names,
            vec![
                "DCIM/100CANON/IMG_2.CR3",
                "DCIM/100CANON/IMG_2.JPG",
                "DCIM/100CANON/IMG_10.CR3",
                "DCIM/101CANON/IMG_0001.nef",
            ]
        );
        assert_eq!(report.raw_count, 3);
        assert_eq!(report.jpeg_count, 1);
        assert_eq!(report.skipped_unsupported, 2);
        assert!(!report.truncated);
        assert_eq!(report.candidates[0].file_size_bytes, 4);
        assert!(report.candidates[0].modified_unix_secs.is_some());
        assert_eq!(report.candidates[3].format, PhotoFormat::Raw);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn non_recursive_scan_only_lists_root_files() {
        let root = temp_root("flat");
        touch(&root.join("a.jpg"), b"a");
        touch(&root.join("sub/b.jpg"), b"b");
        let report = scan_import_candidates(
            &root,
            &ImportScanOptions {
                recursive: false,
                max_depth: IMPORT_SCAN_DEFAULT_MAX_DEPTH,
            },
        )
        .unwrap();
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].relative_dir, "");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn depth_limit_is_respected() {
        let root = temp_root("depth");
        touch(&root.join("a/b/c/deep.jpg"), b"x");
        let shallow = scan_import_candidates(
            &root,
            &ImportScanOptions {
                recursive: true,
                max_depth: 2,
            },
        )
        .unwrap();
        assert!(shallow.candidates.is_empty());
        let deep = scan_import_candidates(&root, &ImportScanOptions::default()).unwrap();
        assert_eq!(deep.candidates.len(), 1);
        assert_eq!(deep.candidates[0].relative_dir, "a/b/c");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scanning_a_file_or_missing_path_is_an_error() {
        let root = temp_root("err");
        let file = root.join("x.jpg");
        touch(&file, b"x");
        assert!(matches!(
            scan_import_candidates(&file, &ImportScanOptions::default()),
            Err(CoreError::InvalidArgument(_))
        ));
        assert!(
            scan_import_candidates(&root.join("missing"), &ImportScanOptions::default()).is_err()
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_never_modifies_sources() {
        let root = temp_root("ro");
        let path = root.join("DCIM/IMG_1.ARW");
        touch(&path, b"original raw bytes");
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        scan_import_candidates(&root, &ImportScanOptions::default()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original raw bytes");
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn classify_import_files_preserves_order_and_counts_unsupported() {
        let root = temp_root("files");
        touch(&root.join("b.DNG"), b"dng");
        touch(&root.join("a.jpeg"), b"jpg");
        touch(&root.join("c.heic"), b"heic");
        let report = classify_import_files(&[
            root.join("b.DNG"),
            root.join("a.jpeg"),
            root.join("c.heic"),
            root.join("missing.jpg"),
            root.clone(),
        ]);
        let names: Vec<_> = report
            .candidates
            .iter()
            .map(|c| c.file_name.as_str())
            .collect();
        assert_eq!(names, vec!["b.DNG", "a.jpeg"]);
        assert_eq!(report.raw_count, 1);
        assert_eq!(report.jpeg_count, 1);
        assert_eq!(report.skipped_unsupported, 3);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn natural_ordering() {
        let mut v = vec!["IMG_10", "img_2", "IMG_1", "IMG_02a", "DSC"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["DSC", "IMG_1", "img_2", "IMG_02a", "IMG_10"]);
    }
}
