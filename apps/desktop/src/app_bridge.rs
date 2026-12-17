use std::path::PathBuf;

use cxx_qt_lib::QString;
use photo_core::AppController;

#[cxx_qt::bridge]
mod ffi {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, core_version, READ, CONSTANT, cxx_name = "coreVersion")]
        #[qproperty(i32, schema_version, READ, CONSTANT, cxx_name = "schemaVersion")]
        #[qproperty(i32, preset_count, READ, CONSTANT, cxx_name = "presetCount")]
        type PhotoBridge = super::PhotoBridgeRust;
    }
}

pub struct PhotoBridgeRust {
    _controller: Option<AppController>,
    core_version: QString,
    schema_version: i32,
    preset_count: i32,
}

impl Default for PhotoBridgeRust {
    fn default() -> Self {
        let data_dir = default_data_dir();
        let controller = AppController::new(&data_dir).ok();
        let (version, schema_version, preset_count) = match &controller {
            Some(ctrl) => {
                let summary = ctrl.workspace_summary();
                (
                    summary.core_version,
                    summary.schema_version as i32,
                    ctrl.export_presets().len() as i32,
                )
            }
            None => (
                photo_core::core_version().to_string(),
                photo_core::PROJECT_SCHEMA_VERSION as i32,
                0,
            ),
        };

        Self {
            _controller: controller,
            core_version: QString::from(&version),
            schema_version,
            preset_count,
        }
    }
}

fn default_data_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        #[cfg(target_os = "macos")]
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Photo-editor");
        }
        #[cfg(not(target_os = "macos"))]
        {
            return PathBuf::from(home).join(".local").join("share").join("photo-editor");
        }
    }
    std::env::temp_dir().join("photo-editor")
}
