use std::path::PathBuf;

use photo_core::{
    AppController, CoreError, EditTool, ImportMode, PhotoFilter, TabViewState,
    PROJECT_SCHEMA_VERSION,
};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn minimal_jpeg(tag: u8) -> Vec<u8> {
    vec![0xFF, 0xD8, 0xFF, 0xFE, 0x00, 0x03, tag, 0xFF, 0xD9]
}

#[test]
fn index_self_heals_when_projects_index_json_is_deleted_or_corrupted() {
    let root = temp_dir("photo-m1-self-heal");
    let data_dir = root.join("data");

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let p1 = ctrl.create_project("Morning Press").unwrap();
    let p2 = ctrl.create_project("Evening Rally").unwrap();
    assert_eq!(ctrl.list_projects().len(), 2);

    // Flush async persistence, then delete projects_index.json completely.
    ctrl.flush_persistence().unwrap();
    let index_path = data_dir.join("projects_index.json");
    assert!(index_path.is_file());
    std::fs::remove_file(&index_path).unwrap();

    let recovered = AppController::new(&data_dir).unwrap();
    assert_eq!(recovered.list_projects().len(), 2);
    assert_eq!(recovered.list_projects()[0].id, p2.id);
    assert_eq!(recovered.list_projects()[1].id, p1.id);

    // Corrupt projects_index.json and verify graceful fallback discovery.
    std::fs::write(&index_path, "{ not valid json").unwrap();
    let recovered2 = AppController::new(&data_dir).unwrap();
    assert_eq!(recovered2.list_projects().len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rejects_unsupported_schema_version_and_path_traversal_ids() {
    let root = temp_dir("photo-m1-security");
    let data_dir = root.join("data");

    let mut ctrl = AppController::new(&data_dir).unwrap();
    assert!(matches!(
        ctrl.open_project("../escape"),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        ctrl.delete_project("foo/bar"),
        Err(CoreError::InvalidArgument(_))
    ));

    let project = ctrl.create_project("Future Test").unwrap();
    let manifest_path = data_dir
        .join("projects")
        .join(&project.id)
        .join("manifest.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    json["schema_version"] = serde_json::json!(PROJECT_SCHEMA_VERSION + 99);
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&json).unwrap()).unwrap();

    let err = ctrl.open_project(&project.id).unwrap_err();
    assert!(matches!(
        err,
        CoreError::UnsupportedSchemaVersion { found, supported }
            if found == PROJECT_SCHEMA_VERSION + 99 && supported == PROJECT_SCHEMA_VERSION
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn flagging_is_atomic_syncs_tabs_and_preserves_last_viewed_photo() {
    let root = temp_dir("photo-m1-selects");
    let data_dir = root.join("data");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    let mut paths = Vec::new();
    for i in 0..4u8 {
        let p = src_dir.join(format!("IMG_{i}.jpg"));
        std::fs::write(&p, minimal_jpeg(i)).unwrap();
        paths.push(p);
    }

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let project = ctrl.create_project("Press Pool").unwrap();
    let report = ctrl
        .import_photos(&paths, ImportMode::ReferenceInPlace)
        .unwrap();
    let ids: Vec<String> = report.imported.iter().map(|p| p.id.clone()).collect();

    // Open a tab on photo 0 and set last_viewed_photo to photo 2.
    let tab0 = ctrl.open_tab(&ids[0]).unwrap();
    assert_eq!(ctrl.last_viewed_photo_id(), Some(ids[0].as_str()));
    ctrl.set_last_viewed_photo(Some(&ids[2])).unwrap();
    assert_eq!(ctrl.last_viewed_photo_id(), Some(ids[2].as_str()));

    // Atomic failure when an invalid photo ID is included in toggle_flags.
    let err = ctrl.toggle_flags(&[ids[0].clone(), "missing-id".to_string()]);
    assert!(matches!(err, Err(CoreError::NotFound(_))));
    assert!(!ctrl.get_photo(&ids[0]).unwrap().is_flagged);

    // Valid batch toggle updates catalog, project select_count, and open tab's is_flagged.
    let rev_before = ctrl.revisions();
    ctrl.toggle_flags(&[ids[0].clone(), ids[2].clone()]).unwrap();
    let rev_after = ctrl.revisions();
    assert!(rev_after.catalog > rev_before.catalog);
    assert!(rev_after.projects > rev_before.projects);
    assert!(rev_after.tabs > rev_before.tabs);
    assert!(rev_after.active_photo > rev_before.active_photo);

    assert_eq!(ctrl.list_photos(PhotoFilter::Selects).len(), 2);
    assert!(ctrl
        .list_tabs()
        .iter()
        .find(|t| t.id == tab0.id)
        .unwrap()
        .is_flagged);

    // No-op set_flagged returns 0 and does not bump catalog revision.
    let rev_noop = ctrl.revisions();
    assert_eq!(ctrl.set_flagged(&[ids[0].clone()], true).unwrap(), 0);
    assert_eq!(ctrl.revisions().catalog, rev_noop.catalog);

    // Reopen and verify last_viewed_photo_id persisted.
    ctrl.close_project();
    ctrl.open_project(&project.id).unwrap();
    assert_eq!(ctrl.last_viewed_photo_id(), Some(ids[2].as_str()));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn remove_photos_updates_tabs_cover_and_never_deletes_external_originals() {
    let root = temp_dir("photo-m1-remove");
    let data_dir = root.join("data");
    let src_dir = root.join("external");
    std::fs::create_dir_all(&src_dir).unwrap();

    let p0 = src_dir.join("P0.jpg");
    let p1 = src_dir.join("P1.jpg");
    std::fs::write(&p0, minimal_jpeg(10)).unwrap();
    std::fs::write(&p1, minimal_jpeg(20)).unwrap();

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("Removal Test").unwrap();
    let r_ref = ctrl
        .import_photos(std::slice::from_ref(&p0), ImportMode::ReferenceInPlace)
        .unwrap();
    let r_copy = ctrl
        .import_photos(std::slice::from_ref(&p1), ImportMode::CopyToProject)
        .unwrap();

    let id0 = r_ref.imported[0].id.clone();
    let id1 = r_copy.imported[0].id.clone();
    let managed_copy_path = PathBuf::from(&r_copy.imported[0].source_path);
    assert!(managed_copy_path.is_file());

    ctrl.open_tab(&id0).unwrap();
    ctrl.open_tab(&id1).unwrap();
    assert_eq!(
        ctrl.active_project().unwrap().cover_photo_id.as_deref(),
        Some(id0.as_str())
    );

    // Removing photo 0 (referenced) closes its tab, moves cover to photo 1, keeps p0 untouched on disk.
    assert_eq!(ctrl.remove_photos(std::slice::from_ref(&id0)).unwrap(), 1);
    assert!(p0.is_file());
    assert_eq!(ctrl.list_tabs().len(), 1);
    assert_eq!(
        ctrl.active_project().unwrap().cover_photo_id.as_deref(),
        Some(id1.as_str())
    );

    // Removing photo 1 (managed copy) cleans up the managed copy but leaves external p1 untouched.
    assert_eq!(ctrl.remove_photos(&[id1]).unwrap(), 1);
    assert!(p1.is_file());
    assert!(!managed_copy_path.exists());
    assert!(ctrl.list_tabs().is_empty());
    assert_eq!(ctrl.active_tab_id(), None);
    assert_eq!(ctrl.active_project().unwrap().cover_photo_id, None);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tab_view_state_sanitizes_invalid_floats_and_revisions_stay_monotonic() {
    let root = temp_dir("photo-m1-tabs-revs");
    let data_dir = root.join("data");
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    let p = src_dir.join("IMG.jpg");
    std::fs::write(&p, minimal_jpeg(7)).unwrap();

    let mut ctrl = AppController::new(&data_dir).unwrap();
    let p1 = ctrl.create_project("Proj A").unwrap();
    let report = ctrl
        .import_photos(&[p], ImportMode::ReferenceInPlace)
        .unwrap();
    let tab = ctrl.open_tab(&report.imported[0].id).unwrap();

    // Invalid NaN/extreme view state values are safely sanitized.
    let updated = ctrl
        .update_tab_view_state(
            &tab.id,
            TabViewState {
                active_tool: EditTool::AiDetect,
                zoom_scale: f32::NAN,
                pan_x: 999.0,
                pan_y: f32::NEG_INFINITY,
                selected_layer_id: Some("layer-42".to_string()),
            },
        )
        .unwrap();
    assert_eq!(updated.view_state.zoom_scale, 1.0);
    assert_eq!(updated.view_state.pan_x, 10.0);
    assert_eq!(updated.view_state.pan_y, 0.0);
    assert_eq!(updated.view_state.active_tool, EditTool::AiDetect);

    // Out-of-bounds reorder fails cleanly.
    assert!(matches!(
        ctrl.reorder_tab(&tab.id, 5),
        Err(CoreError::InvalidArgument(_))
    ));

    // Close all tabs preserves last_viewed_photo_id.
    ctrl.close_all_tabs().unwrap();
    assert!(ctrl.list_tabs().is_empty());
    assert_eq!(
        ctrl.last_viewed_photo_id(),
        Some(report.imported[0].id.as_str())
    );

    // Closing and reopening projects never resets monotonic revision counters.
    let before_switch = ctrl.revisions();
    ctrl.close_project();
    let after_close = ctrl.revisions();
    assert!(after_close.catalog > before_switch.catalog);
    assert!(after_close.tabs > before_switch.tabs);
    assert!(after_close.active_photo > before_switch.active_photo);

    ctrl.open_project(&p1.id).unwrap();
    let after_reopen = ctrl.revisions();
    assert!(after_reopen.catalog > after_close.catalog);
    assert!(after_reopen.tabs > after_close.tabs);
    assert!(after_reopen.active_photo > after_close.active_photo);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_import_dedupes_by_content_so_reimporting_a_card_never_duplicates() {
    let root = temp_dir("photo-m1-copy-dedupe");
    let data_dir = root.join("data");
    let card = root.join("card/DCIM/100CANON");
    std::fs::create_dir_all(&card).unwrap();
    let a = card.join("IMG_0001.JPG");
    let b = card.join("IMG_0002.JPG");
    std::fs::write(&a, minimal_jpeg(1)).unwrap();
    std::fs::write(&b, minimal_jpeg(2)).unwrap();
    // Same bytes under a different name/path (e.g. a second card slot backup).
    let a_backup = root.join("card/DCIM/100CANON_B/IMG_0001.JPG");
    std::fs::create_dir_all(a_backup.parent().unwrap()).unwrap();
    std::fs::write(&a_backup, minimal_jpeg(1)).unwrap();

    let mut ctrl = AppController::new(&data_dir).unwrap();
    ctrl.create_project("Card").unwrap();

    // Within one batch the duplicate frame is skipped before copying.
    let first = ctrl
        .import_photos(
            &[a.clone(), b.clone(), a_backup.clone()],
            ImportMode::CopyToProject,
        )
        .unwrap();
    assert_eq!(first.imported.len(), 2);
    assert_eq!(
        first.skipped_duplicates,
        vec![a_backup.to_string_lossy().into_owned()]
    );

    // Re-inserting the card and importing again copies nothing new.
    let second = ctrl
        .import_photos(&[a.clone(), b.clone()], ImportMode::CopyToProject)
        .unwrap();
    assert!(second.imported.is_empty());
    assert_eq!(second.skipped_duplicates.len(), 2);
    assert_eq!(ctrl.list_photos(PhotoFilter::All).len(), 2);

    // Only the two managed copies exist in the project's sources folder.
    let source_dir = PathBuf::from(&first.imported[0].source_path)
        .parent()
        .unwrap()
        .to_path_buf();
    assert_eq!(std::fs::read_dir(&source_dir).unwrap().count(), 2);
    // Originals untouched.
    assert_eq!(std::fs::read(&a).unwrap(), minimal_jpeg(1));

    // Concurrent background jobs of the same card: commit-time guard keeps one copy each.
    let c = root.join("card/IMG_0003.JPG");
    std::fs::write(&c, minimal_jpeg(3)).unwrap();
    let j1 = ctrl
        .start_import_photos(std::slice::from_ref(&c), ImportMode::CopyToProject)
        .unwrap();
    let j2 = ctrl
        .start_import_photos(std::slice::from_ref(&c), ImportMode::CopyToProject)
        .unwrap();
    for job in [j1, j2] {
        let _ = ctrl
            .import_engine()
            .wait_for_job(job, std::time::Duration::from_secs(10));
    }
    let added = ctrl.commit_import_job(j1).unwrap() + ctrl.commit_import_job(j2).unwrap();
    assert_eq!(added, 1);
    assert_eq!(ctrl.list_photos(PhotoFilter::All).len(), 3);
    assert_eq!(std::fs::read_dir(&source_dir).unwrap().count(), 3);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn managed_copies_survive_the_data_directory_moving() {
    // iOS gives the app a new container path on reinstall; projects must keep working.
    let root = temp_dir("photo-m1-relocate");
    let old_data = root.join("Container-A/Photo-editor");
    let new_data = root.join("Container-B/Photo-editor");
    let card = root.join("card");
    std::fs::create_dir_all(&card).unwrap();
    let original = card.join("FX304251.jpeg");
    std::fs::write(&original, minimal_jpeg(42)).unwrap();

    let project_id = {
        let mut ctrl = AppController::new(&old_data).unwrap();
        let project = ctrl.create_project("Relocated").unwrap();
        ctrl.import_photos(std::slice::from_ref(&original), ImportMode::CopyToProject)
            .unwrap();
        ctrl.flush_persistence().unwrap();
        project.id
    };
    std::fs::create_dir_all(new_data.parent().unwrap()).unwrap();
    std::fs::rename(&old_data, &new_data).unwrap();

    // Simulate an earlier launch that saw the stale paths and persisted `is_missing: true`.
    let manifest_path = new_data
        .join("projects")
        .join(&project_id)
        .join("manifest.json");
    let raw = std::fs::read_to_string(&manifest_path).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let photo = &mut json["photos"][0];
    assert!(photo["source_path"]
        .as_str()
        .unwrap()
        .contains("Container-A"));
    photo["is_missing"] = serde_json::Value::Bool(true);
    std::fs::write(&manifest_path, serde_json::to_string(&json).unwrap()).unwrap();

    let mut ctrl = AppController::new(&new_data).unwrap();
    ctrl.open_project(&project_id).unwrap();
    let photos = ctrl.list_photos(PhotoFilter::All);
    assert_eq!(photos.len(), 1);
    let photo = &photos[0];
    assert!(photo.is_managed_copy);
    assert!(!photo.is_missing, "stale missing flag is cleared");
    assert!(
        PathBuf::from(&photo.source_path).starts_with(&new_data),
        "{} should live under the new data dir",
        photo.source_path
    );
    assert!(PathBuf::from(&photo.source_path).is_file());
    assert_eq!(ctrl.refresh_missing_status().unwrap(), 0);
    assert_eq!(ctrl.catalog_counts().missing, 0);

    let _ = std::fs::remove_dir_all(&root);
}
