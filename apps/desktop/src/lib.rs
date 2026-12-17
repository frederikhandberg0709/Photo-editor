mod app_bridge;

use std::{
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QString, QUrl};

pub fn run() -> ExitCode {
    let mut app = QGuiApplication::new();
    app.pin_mut()
        .set_application_name(&QString::from("Photo-editor"));
    app.pin_mut()
        .set_application_version(&QString::from(env!("CARGO_PKG_VERSION")));

    let mut engine = QQmlApplicationEngine::new();
    let failed = Arc::new(AtomicBool::new(false));
    let _connection = engine.pin_mut().on_object_creation_failed({
        let failed = Arc::clone(&failed);
        move |_, _| failed.store(true, Ordering::Relaxed)
    });

    engine
        .pin_mut()
        .load(&QUrl::from("qrc:/qt/qml/Photo/Editor/qml/Main.qml"));

    if failed.load(Ordering::Relaxed) || app.pin_mut().exec() != 0 {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
