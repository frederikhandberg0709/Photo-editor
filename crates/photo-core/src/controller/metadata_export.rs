//! Milestone 5 controller APIs: IPTC metadata editing, newsroom export presets, and
//! single/batch JPEG export.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{
    active_photo_id_in_manifest, default_newsroom_presets, export_fingerprint,
    refresh_export_state, AppController,
};
use crate::edit::PhotoEditGraph;
use crate::error::CoreError;
use crate::export::{
    export_photo_jpeg, ExportEngine, ExportEvent, ExportJobSummary, ExportOutcome, ExportSettings,
    ExportSource,
};
use crate::model::{
    ExportCollisionPolicy, ExportPreset, IptcMetadata, IptcMetadataPatch, PhotoItem,
};

/// Merges persisted presets with the built-ins: every built-in is present (stored overrides
/// win when valid), followed by valid custom presets in their stored order.
pub fn merge_export_presets(stored: Vec<ExportPreset>) -> Vec<ExportPreset> {
    let defaults = default_newsroom_presets();
    let builtin_ids: HashSet<String> = defaults.iter().map(|p| p.id.clone()).collect();
    let mut out: Vec<ExportPreset> = defaults
        .into_iter()
        .map(|default| {
            stored
                .iter()
                .find(|p| p.id == default.id)
                .cloned()
                .map(|mut p| {
                    p.is_builtin = true;
                    p
                })
                .and_then(|p| p.validated().ok())
                .unwrap_or(default)
        })
        .collect();
    let mut seen = builtin_ids;
    for mut preset in stored {
        if preset.id.trim().is_empty() || !seen.insert(preset.id.clone()) {
            continue;
        }
        preset.is_builtin = false;
        if let Ok(valid) = preset.validated() {
            out.push(valid);
        }
    }
    out
}

impl AppController {
    // -------------------------------------------------------------------------
    // IPTC metadata
    // -------------------------------------------------------------------------

    /// Returns the editorial IPTC metadata of a catalog photo.
    pub fn photo_metadata(&self, photo_id: &str) -> Result<IptcMetadata, CoreError> {
        self.get_photo(photo_id)
            .map(|p| p.metadata.clone())
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))
    }

    /// Replaces a photo's IPTC metadata (normalized and validated) and persists the project.
    pub fn update_photo_metadata(
        &mut self,
        photo_id: &str,
        metadata: IptcMetadata,
    ) -> Result<PhotoItem, CoreError> {
        let normalized = metadata.normalized()?;
        self.set_metadata_for(&[(photo_id.to_string(), normalized)])?;
        self.get_photo(photo_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))
    }

    /// Applies `patch` (e.g. byline + credit) to every photo in `photo_ids` in one persisted
    /// update. Validation is all-or-nothing. Returns how many photos actually changed.
    pub fn apply_metadata_to_photos(
        &mut self,
        photo_ids: &[String],
        patch: &IptcMetadataPatch,
    ) -> Result<u32, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let mut unique = HashSet::new();
        let mut updates = Vec::with_capacity(photo_ids.len());
        for photo_id in photo_ids {
            if !unique.insert(photo_id.as_str()) {
                continue;
            }
            let photo = manifest
                .photos
                .iter()
                .find(|p| &p.id == photo_id)
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            updates.push((
                photo_id.clone(),
                photo.metadata.patched(patch).normalized()?,
            ));
        }
        self.set_metadata_for(&updates)
    }

    /// Writes already-normalized metadata, persisting once and bumping revisions if anything
    /// changed. Returns the number of photos changed.
    fn set_metadata_for(&mut self, updates: &[(String, IptcMetadata)]) -> Result<u32, CoreError> {
        let (changed, active_touched) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            for (photo_id, _) in updates {
                if !manifest.photos.iter().any(|p| &p.id == photo_id) {
                    return Err(CoreError::NotFound(format!("photo not found: {photo_id}")));
                }
            }
            let active = active_photo_id_in_manifest(manifest);
            let mut changed = 0u32;
            let mut active_touched = false;
            for (photo_id, metadata) in updates {
                if let Some(photo) = manifest.photos.iter_mut().find(|p| &p.id == photo_id) {
                    if photo.metadata != *metadata {
                        photo.metadata = metadata.clone();
                        refresh_export_state(photo, manifest.photo_edits.get(photo_id));
                        changed += 1;
                        active_touched |= active.as_deref() == Some(photo_id.as_str());
                    }
                }
            }
            (changed, active_touched)
        };
        if changed > 0 {
            self.persist_active_project_edit()?;
            self.revisions.catalog += 1;
            if active_touched {
                self.revisions.active_photo += 1;
            }
        }
        Ok(changed)
    }

    // -------------------------------------------------------------------------
    // Completed flag
    // -------------------------------------------------------------------------

    /// Sets the Completed workflow flag on `photo_ids`. Returns the number of photos changed.
    pub fn set_edit_completed(
        &mut self,
        photo_ids: &[String],
        completed: bool,
    ) -> Result<u32, CoreError> {
        let (changed, active_touched) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            let targets: HashSet<&str> = photo_ids.iter().map(String::as_str).collect();
            for &id in &targets {
                if !manifest.photos.iter().any(|p| p.id == id) {
                    return Err(CoreError::NotFound(format!("photo not found: {id}")));
                }
            }
            let active = active_photo_id_in_manifest(manifest);
            let mut changed = 0u32;
            let mut active_touched = false;
            for photo in &mut manifest.photos {
                if targets.contains(photo.id.as_str()) && photo.is_edit_completed != completed {
                    photo.is_edit_completed = completed;
                    changed += 1;
                    active_touched |= active.as_deref() == Some(photo.id.as_str());
                }
            }
            (changed, active_touched)
        };
        if changed > 0 {
            self.persist_active_project_edit()?;
            self.revisions.catalog += 1;
            if active_touched {
                self.revisions.active_photo += 1;
            }
        }
        Ok(changed)
    }

    /// Toggles the Completed workflow flag on one photo and returns the new state.
    pub fn toggle_edit_completed(&mut self, photo_id: &str) -> Result<bool, CoreError> {
        let completed = !self
            .get_photo(photo_id)
            .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?
            .is_edit_completed;
        self.set_edit_completed(&[photo_id.to_string()], completed)?;
        Ok(completed)
    }

    // -------------------------------------------------------------------------
    // Export status
    // -------------------------------------------------------------------------

    /// Records that `photo_ids` were exported and delivered (e.g. saved to the Photos library)
    /// with their current edits and metadata. `is_export_current` stays `true` until either
    /// changes. Returns the number of photos marked.
    pub fn mark_photos_exported(&mut self, photo_ids: &[String]) -> Result<u32, CoreError> {
        if photo_ids.is_empty() {
            return Ok(0);
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let (marked, active_touched) = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            let targets: HashSet<&str> = photo_ids.iter().map(String::as_str).collect();
            for &id in &targets {
                if !manifest.photos.iter().any(|p| p.id == id) {
                    return Err(CoreError::NotFound(format!("photo not found: {id}")));
                }
            }
            let active = active_photo_id_in_manifest(manifest);
            let mut marked = 0u32;
            let mut active_touched = false;
            for photo in &mut manifest.photos {
                if !targets.contains(photo.id.as_str()) {
                    continue;
                }
                let graph = manifest.photo_edits.get(&photo.id);
                photo.exported_fingerprint = Some(export_fingerprint(graph, &photo.metadata));
                photo.exported_unix_secs = Some(now_secs);
                photo.is_export_current = true;
                marked += 1;
                active_touched |= active.as_deref() == Some(photo.id.as_str());
            }
            (marked, active_touched)
        };
        self.persist_active_project_edit()?;
        self.revisions.catalog += 1;
        if active_touched {
            self.revisions.active_photo += 1;
        }
        Ok(marked)
    }

    // -------------------------------------------------------------------------
    // Export presets
    // -------------------------------------------------------------------------

    pub fn get_export_preset(&self, preset_id: &str) -> Option<&ExportPreset> {
        self.export_presets.iter().find(|p| p.id == preset_id)
    }

    /// Returns the active project's export preset overrides, or an empty slice if no project is open.
    pub fn project_export_preset_overrides(&self) -> &[ExportPreset] {
        self.active_project
            .as_ref()
            .map(|p| p.export_preset_overrides.as_slice())
            .unwrap_or(&[])
    }

    /// Replaces the active project's export preset overrides (validated and persisted with the project).
    pub fn set_project_export_preset_overrides(
        &mut self,
        presets: Vec<ExportPreset>,
    ) -> Result<Vec<ExportPreset>, CoreError> {
        if self.active_project.is_none() {
            return Err(CoreError::NoActiveProject);
        }
        let builtin_ids: HashSet<String> = default_newsroom_presets()
            .into_iter()
            .map(|p| p.id)
            .collect();
        let mut seen = HashSet::with_capacity(presets.len());
        let mut validated = Vec::with_capacity(presets.len());
        for mut preset in presets {
            preset.id = preset.id.trim().to_string();
            if preset.id.is_empty() {
                return Err(CoreError::InvalidPreset(
                    "project export preset override id cannot be empty".to_string(),
                ));
            }
            if !seen.insert(preset.id.clone()) {
                return Err(CoreError::InvalidPreset(format!(
                    "duplicate project export preset override id '{}'",
                    preset.id
                )));
            }
            preset.is_builtin = builtin_ids.contains(&preset.id);
            validated.push(preset.validated()?);
        }

        let changed = {
            let manifest = self
                .active_project
                .as_mut()
                .ok_or(CoreError::NoActiveProject)?;
            if manifest.export_preset_overrides == validated {
                false
            } else {
                manifest.export_preset_overrides = validated.clone();
                true
            }
        };

        if changed {
            self.persist_active_project_edit()?;
            self.revisions.export_presets += 1;
        }
        Ok(validated)
    }

    /// Returns the effective export presets for the active project: workspace presets with any
    /// matching active-project overrides applied, plus any project-only custom presets appended.
    pub fn effective_export_presets(&self) -> Vec<ExportPreset> {
        let overrides = self.project_export_preset_overrides();
        if overrides.is_empty() {
            return self.export_presets.clone();
        }
        let mut out: Vec<ExportPreset> = self
            .export_presets
            .iter()
            .map(|wp| {
                overrides
                    .iter()
                    .find(|ov| ov.id == wp.id)
                    .cloned()
                    .unwrap_or_else(|| wp.clone())
            })
            .collect();
        let mut seen: HashSet<String> = out.iter().map(|p| p.id.clone()).collect();
        for ov in overrides {
            if seen.insert(ov.id.clone()) {
                out.push(ov.clone());
            }
        }
        out
    }

    fn require_export_preset(&self, preset_id: &str) -> Result<ExportPreset, CoreError> {
        if let Some(ov) = self
            .project_export_preset_overrides()
            .iter()
            .find(|p| p.id == preset_id)
        {
            return Ok(ov.clone());
        }
        self.get_export_preset(preset_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("export preset not found: {preset_id}")))
    }

    fn commit_export_presets(&mut self, presets: Vec<ExportPreset>) -> Result<(), CoreError> {
        self.store.save_export_presets(&presets)?;
        self.export_presets = presets;
        self.revisions.export_presets += 1;
        Ok(())
    }

    /// Creates a custom preset from `draft` (its `id` and `is_builtin` are ignored).
    pub fn create_export_preset(&mut self, draft: ExportPreset) -> Result<ExportPreset, CoreError> {
        let preset = ExportPreset {
            id: format!("custom-{}", uuid::Uuid::new_v4()),
            is_builtin: false,
            ..draft
        }
        .validated()?;
        let mut presets = self.export_presets.clone();
        presets.push(preset.clone());
        self.commit_export_presets(presets)?;
        Ok(preset)
    }

    /// Updates an existing preset (built-in or custom) identified by `preset.id`.
    pub fn update_export_preset(
        &mut self,
        preset: ExportPreset,
    ) -> Result<ExportPreset, CoreError> {
        let existing = self.require_export_preset(&preset.id)?;
        let updated = ExportPreset {
            is_builtin: existing.is_builtin,
            ..preset
        }
        .validated()?;
        if updated == existing {
            return Ok(updated);
        }
        let mut presets = self.export_presets.clone();
        if let Some(slot) = presets.iter_mut().find(|p| p.id == updated.id) {
            *slot = updated.clone();
        }
        self.commit_export_presets(presets)?;
        Ok(updated)
    }

    /// Deletes a custom preset. Built-in presets cannot be deleted (use reset instead).
    pub fn delete_export_preset(&mut self, preset_id: &str) -> Result<(), CoreError> {
        let existing = self.require_export_preset(preset_id)?;
        if existing.is_builtin {
            return Err(CoreError::InvalidPreset(format!(
                "built-in export preset '{preset_id}' cannot be deleted"
            )));
        }
        let presets = self
            .export_presets
            .iter()
            .filter(|p| p.id != preset_id)
            .cloned()
            .collect();
        self.commit_export_presets(presets)
    }

    /// Restores a built-in preset to its shipped values.
    pub fn reset_export_preset(&mut self, preset_id: &str) -> Result<ExportPreset, CoreError> {
        let default = default_newsroom_presets()
            .into_iter()
            .find(|p| p.id == preset_id)
            .ok_or_else(|| {
                CoreError::InvalidPreset(format!("'{preset_id}' is not a built-in export preset"))
            })?;
        self.update_export_preset(default)
    }

    // -------------------------------------------------------------------------
    // Single & batch export
    // -------------------------------------------------------------------------

    /// Shared handle to the background export engine (usable without controller locks).
    pub fn export_engine(&self) -> Arc<ExportEngine> {
        Arc::clone(&self.export_engine)
    }

    /// Resolves self-contained export inputs for `photo_ids` (in order, duplicates removed).
    pub fn prepare_export_sources(
        &self,
        photo_ids: &[String],
    ) -> Result<Vec<ExportSource>, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let project_dir = if self.store.data_dir().as_os_str().is_empty() {
            None
        } else {
            Some(self.store.project_dir(&manifest.id)?)
        };
        let mut seen = HashSet::new();
        let mut sources = Vec::with_capacity(photo_ids.len());
        for photo_id in photo_ids {
            if !seen.insert(photo_id.as_str()) {
                continue;
            }
            let photo = manifest
                .photos
                .iter()
                .find(|p| &p.id == photo_id)
                .ok_or_else(|| CoreError::NotFound(format!("photo not found: {photo_id}")))?;
            sources.push(ExportSource {
                photo_id: photo.id.clone(),
                file_name: photo.file_name.clone(),
                source_path: PathBuf::from(&photo.source_path),
                format: photo.format,
                edit_graph: manifest
                    .photo_edits
                    .get(&photo.id)
                    .cloned()
                    .unwrap_or_else(PhotoEditGraph::new),
                project_dir: project_dir.clone(),
                metadata: photo.metadata.clone(),
            });
        }
        if sources.is_empty() {
            return Err(CoreError::InvalidArgument(
                "no photos selected for export".to_string(),
            ));
        }
        Ok(sources)
    }

    /// Builds export settings for an explicit (possibly ad-hoc/unsaved) `preset`, validating bounds
    /// and protecting every catalog source photo from being replaced.
    pub fn prepare_export_settings_with_preset(
        &self,
        preset: ExportPreset,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<ExportSettings, CoreError> {
        let manifest = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?;
        let preset = preset.validated()?;
        let destination_dir = destination_dir.as_ref().to_path_buf();
        if destination_dir.as_os_str().is_empty() {
            return Err(CoreError::InvalidArgument(
                "export destination folder is empty".to_string(),
            ));
        }
        Ok(ExportSettings {
            preset,
            destination_dir,
            collision_policy,
            protected_paths: manifest
                .photos
                .iter()
                .map(|p| PathBuf::from(&p.source_path))
                .collect(),
            max_parallel: 0,
        })
    }

    /// Builds export settings for `preset_id`, protecting every catalog source photo (and the
    /// project's own files) from being replaced.
    pub fn prepare_export_settings(
        &self,
        preset_id: &str,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<ExportSettings, CoreError> {
        let preset = self.require_export_preset(preset_id)?;
        self.prepare_export_settings_with_preset(preset, destination_dir, collision_policy)
    }

    /// Exports one photo synchronously on the calling thread.
    pub fn export_photo(
        &self,
        photo_id: &str,
        preset_id: &str,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<ExportOutcome, CoreError> {
        let source = self
            .prepare_export_sources(&[photo_id.to_string()])?
            .remove(0);
        let settings =
            self.prepare_export_settings(preset_id, destination_dir, collision_policy)?;
        export_photo_jpeg(&source, &settings, None)
    }

    /// Exports one photo synchronously using an explicit/ad-hoc `ExportPreset` without mutating
    /// saved workspace or project presets.
    pub fn export_photo_with_preset(
        &self,
        photo_id: &str,
        preset: ExportPreset,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<ExportOutcome, CoreError> {
        let source = self
            .prepare_export_sources(&[photo_id.to_string()])?
            .remove(0);
        let settings =
            self.prepare_export_settings_with_preset(preset, destination_dir, collision_policy)?;
        export_photo_jpeg(&source, &settings, None)
    }

    /// Starts a background batch export and returns its job ID. Progress arrives through
    /// [`AppController::drain_export_events`].
    pub fn start_export(
        &self,
        photo_ids: &[String],
        preset_id: &str,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<u64, CoreError> {
        let sources = self.prepare_export_sources(photo_ids)?;
        let settings =
            self.prepare_export_settings(preset_id, destination_dir, collision_policy)?;
        self.export_engine.start_batch(sources, settings)
    }

    /// Starts a background batch export using an explicit/ad-hoc `ExportPreset` without mutating
    /// saved workspace or project presets.
    pub fn start_export_with_preset(
        &self,
        photo_ids: &[String],
        preset: ExportPreset,
        destination_dir: impl AsRef<Path>,
        collision_policy: ExportCollisionPolicy,
    ) -> Result<u64, CoreError> {
        let sources = self.prepare_export_sources(photo_ids)?;
        let settings =
            self.prepare_export_settings_with_preset(preset, destination_dir, collision_policy)?;
        self.export_engine.start_batch(sources, settings)
    }

    pub fn cancel_export(&self, job_id: u64) -> bool {
        self.export_engine.cancel_job(job_id)
    }

    pub fn cancel_all_exports(&self) -> usize {
        self.export_engine.cancel_all()
    }

    pub fn drain_export_events(&self) -> Vec<ExportEvent> {
        self.export_engine.drain_events()
    }

    pub fn export_job_summary(&self, job_id: u64) -> Option<ExportJobSummary> {
        self.export_engine.job_summary(job_id)
    }

    pub fn wait_for_export_job(&self, job_id: u64, timeout: Duration) -> Option<ExportJobSummary> {
        self.export_engine.wait_for_job(job_id, timeout)
    }
}
