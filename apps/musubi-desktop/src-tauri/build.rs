//! Prepara los recursos de Tauri y declara los comandos de la aplicación.

/// Al declararlos, una ventana solo puede llamar a los que le da su capacidad.
const COMMANDS: &[&str] = &[
    "read_home",
    "open_recent",
    "forget_recent",
    "choose_project",
    "choose_pages",
    "choose_destination",
    "create_project",
    "complete_import",
    "read_models",
    "plan_models",
    "install_models",
    "detect",
    "cancel_work",
    "close_project",
    "read_page",
    "explain_image",
    "page_image_path",
    "copy_text",
    "edit_page",
    "undo_edit",
    "redo_edit",
    "finish_closing",
    "keep_open",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    if let Err(error) = tauri_build::try_build(attributes) {
        println!("cargo::error=no se pudo preparar Tauri: {error:#}");
    }
}
