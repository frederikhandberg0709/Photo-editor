//! Milestone 6 controller APIs: portable `.photoproject` / `.photoproject.zip` export,
//! read-only integrity inspection, and transactional import.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{default_newsroom_presets, AppController};
use crate::error::CoreError;
use crate::model::{ExportPreset, ProjectManifest};
use crate::package::{
    import_project_package_into_store, inspect_project_package as inspect_package_on_disk,
    write_project_package, PackageExportInputs, PackageExportOptions, PackageExportReport,
    PackageImportOptions, PackageImportReport, PackageInspectionReport,
};
use crate::store::ProjectStore;

impl AppController {
    /// Snapshots a project and its effective export preset overrides so packaging can run
    /// completely outside controller locks (e.g. from `photo-ffi`).
    pub fn prepare_project_package_inputs(
        &self,
        project_id: &str,
        options: &PackageExportOptions,
    ) -> Result<PackageExportInputs, CoreError> {
        let manifest = match &self.active_project {
            Some(active) if active.id == project_id => active.clone(),
            _ => self.store.load_manifest(project_id)?,
        };

        let project_dir = if self.store.data_dir().as_os_str().is_empty() {
            None
        } else {
            Some(self.store.project_dir(&manifest.id)?)
        };

        let mut overrides: Vec<ExportPreset> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        for preset in &manifest.export_preset_overrides {
            if !preset.id.trim().is_empty() && seen_ids.insert(preset.id.clone()) {
                if let Ok(valid) = preset.clone().validated() {
                    overrides.push(valid);
                }
            }
        }

        if options.include_workspace_preset_overrides {
            let defaults: HashMap<String, ExportPreset> = default_newsroom_presets()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect();
            for preset in &self.export_presets {
                if seen_ids.contains(&preset.id) {
                    continue;
                }
                let is_override = match defaults.get(&preset.id) {
                    Some(default_preset) => default_preset != preset,
                    None => true,
                };
                if is_override && seen_ids.insert(preset.id.clone()) {
                    overrides.push(preset.clone());
                }
            }
        }

        Ok(PackageExportInputs {
            manifest,
            project_dir,
            export_preset_overrides: overrides,
        })
    }

    /// Exports any project in the workspace (active or closed) to a self-contained
    /// `.photoproject` directory or `.photoproject.zip` archive.
    pub fn export_project_package(
        &self,
        project_id: &str,
        destination: impl AsRef<Path>,
        options: &PackageExportOptions,
    ) -> Result<PackageExportReport, CoreError> {
        let inputs = self.prepare_project_package_inputs(project_id, options)?;
        write_project_package(&inputs, destination.as_ref(), options)
    }

    /// Exports the currently open project to a self-contained portable package.
    pub fn export_active_project_package(
        &self,
        destination: impl AsRef<Path>,
        options: &PackageExportOptions,
    ) -> Result<PackageExportReport, CoreError> {
        let project_id = self
            .active_project
            .as_ref()
            .ok_or(CoreError::NoActiveProject)?
            .id
            .clone();
        self.export_project_package(&project_id, destination, options)
    }

    /// Performs read-only security and SHA-256 integrity verification of a portable project package.
    pub fn inspect_project_package(
        &self,
        package_path: impl AsRef<Path>,
    ) -> Result<PackageInspectionReport, CoreError> {
        inspect_package_on_disk(package_path.as_ref())
    }

    /// Snapshots `(store, existing_project_ids)` so heavy ZIP extraction and SHA-256 verification
    /// can execute completely outside controller locks before calling
    /// [`Self::commit_imported_project_package`].
    pub fn prepare_project_package_import(&self) -> (ProjectStore, HashSet<String>) {
        let existing_ids: HashSet<String> = self
            .project_index
            .iter()
            .map(|e| e.summary.id.clone())
            .collect();
        (self.store.clone(), existing_ids)
    }

    /// Commits a verified, staged project package into the workspace index (and optionally opens it
    /// or imports its custom presets) under a brief write lock.
    pub fn commit_imported_project_package(
        &mut self,
        imported_manifest: ProjectManifest,
        report: PackageImportReport,
        options: &PackageImportOptions,
    ) -> Result<PackageImportReport, CoreError> {
        let (_, now_millis) = self.next_timestamps();
        let sort_millis = imported_manifest.last_edited_unix_millis.max(now_millis);
        self.upsert_index_entry(imported_manifest.summary(), sort_millis)?;
        self.revisions.projects += 1;

        if options.import_export_presets_to_workspace
            && !imported_manifest.export_preset_overrides.is_empty()
        {
            let existing_preset_ids: HashSet<String> =
                self.export_presets.iter().map(|p| p.id.clone()).collect();
            let mut next_presets = self.export_presets.clone();
            let mut added_any = false;
            for preset in &imported_manifest.export_preset_overrides {
                if !preset.is_builtin && !existing_preset_ids.contains(&preset.id) {
                    next_presets.push(preset.clone());
                    added_any = true;
                }
            }
            if added_any {
                self.store.save_export_presets(&next_presets)?;
                self.export_presets = next_presets;
                self.revisions.export_presets += 1;
            }
        }

        let replaced_active = self
            .active_project
            .as_ref()
            .is_some_and(|active| active.id == imported_manifest.id);

        if replaced_active || options.open_after_import {
            let _ = self.open_project(&imported_manifest.id)?;
        }

        Ok(report)
    }

    /// Verifies and transactionally imports a `.photoproject` directory or `.photoproject.zip`
    /// archive into this workspace.
    pub fn import_project_package(
        &mut self,
        package_path: impl AsRef<Path>,
        options: &PackageImportOptions,
    ) -> Result<PackageImportReport, CoreError> {
        let (store, existing_ids) = self.prepare_project_package_import();
        let (imported_manifest, report) = import_project_package_into_store(
            &store,
            package_path.as_ref(),
            options,
            &existing_ids,
        )?;
        self.commit_imported_project_package(imported_manifest, report, options)
    }
}
