//! Editor de escritorio de Musubi (§6.9).
//!
//! Solo traduce entre la interfaz y `musubi-pipeline`: no tiene lógica
//! editorial. Lo único que guarda por su cuenta es la lista de proyectos
//! recientes.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard;
mod closing;
mod commands;
mod detecting;
mod dto;
mod error;
mod images;
mod importing;
mod installing;
mod jobs;
mod recents;
mod workspace;

// Con `dev`, la ventana carga la interfaz del servidor de desarrollo.
#[cfg(all(dev, not(debug_assertions)))]
compile_error!("compila la versión de publicación con `npm run tauri -- build`");

use std::io::{self, Write};
use std::panic::Location;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tauri::webview::NewWindowResponse;
use tauri::{App, Emitter, Manager, Url, WebviewWindowBuilder, WindowEvent};
use tracing_subscriber::EnvFilter;

use clipboard::Clipboard;
use closing::{CLOSE_REQUESTED, Closing};
use commands::Shared;
use importing::Importing;
use jobs::Jobs;
use musubi_pipeline::Locations;
use recents::Recents;

const MAIN_WINDOW: &str = "main";

/// En una compilación de depuración, puerto en el que WebView2 atiende el
/// protocolo de DevTools y carpeta de su perfil. Las usan las pruebas de
/// extremo a extremo: WebView2 ignora sus propias variables de entorno si la
/// aplicación se ejecuta como administrador, que es lo que hace la CI.
#[cfg(debug_assertions)]
const DEBUG_PORT: &str = "MUSUBI_DESKTOP_DEBUG_PORT";
#[cfg(debug_assertions)]
const DEBUG_PROFILE: &str = "MUSUBI_DESKTOP_PROFILE";

fn main() -> tauri::Result<()> {
    hide_panic_messages();
    init_tracing();
    let jobs = Arc::new(Jobs::default());
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Shared::default())
        .manage(Importing::new(Locations::system(), Arc::clone(&jobs)))
        .manage(jobs)
        .manage(Closing::default())
        .manage(Clipboard::default())
        .register_asynchronous_uri_scheme_protocol(images::SCHEME, |context, request, responder| {
            if context.webview_label() != MAIN_WINDOW {
                return responder.respond(images::not_found());
            }
            let app = context.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let response = images::respond(&app.state::<Shared>().lock(), &request);
                responder.respond(response);
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::read_home,
            commands::open_recent,
            commands::forget_recent,
            commands::choose_project,
            commands::choose_pages,
            commands::choose_destination,
            commands::create_project,
            commands::complete_import,
            commands::read_models,
            commands::plan_models,
            commands::install_models,
            commands::detect,
            commands::cancel_work,
            commands::close_project,
            commands::read_page,
            commands::explain_image,
            commands::page_image_path,
            commands::copy_text,
            commands::edit_page,
            commands::undo_edit,
            commands::redo_edit,
            commands::finish_closing,
            commands::keep_open,
        ])
        .setup(|app| {
            app.manage(Recents::new(settings_directory(app)));
            Ok(create_window(app)?)
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && !window.state::<Closing>().request(Instant::now())
                && window.emit(CLOSE_REQUESTED, ()).is_ok()
            {
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
}

/// Sustituye el aviso de pánico por uno sin su mensaje, que podría llevar
/// texto del capítulo o rutas del usuario, igual que la CLI.
fn hide_panic_messages() {
    std::panic::set_hook(Box::new(|panic| {
        // `eprintln!` provocaría otro pánico si stderr está cerrado.
        let _ = writeln!(io::stderr(), "{}", panic_notice(panic.location()));
    }));
}

/// Del código solo muestra el nombre del archivo y la línea: su ruta es la del
/// equipo que compiló.
fn panic_notice(location: Option<&Location<'_>>) -> String {
    let location = location.map_or_else(String::new, |location| {
        let name = location.file().rsplit(['/', '\\']).next();
        format!(" ({}:{})", name.unwrap_or_default(), location.line())
    });
    format!("Error interno de Musubi{location}. Lo que ya estaba guardado se conserva.")
}

/// Trazas en stderr. Las de las dependencias que usan `log` no se recogen:
/// pueden llevar rutas y direcciones.
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .log_internal_errors(false)
        .finish();
    // Sin trazas, la aplicación funciona igual.
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// Carpeta de la aplicación en el perfil local del usuario. La de
/// configuración no sirve: Windows puede copiarla a otros equipos. Las pruebas
/// de extremo a extremo usan la suya para no tocarla.
fn settings_directory(app: &App) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(profile) = std::env::var_os(DEBUG_PROFILE) {
        return Some(profile.into());
    }
    app.path().app_local_data_dir().ok()
}

/// Crea la ventana de `tauri.conf.json` sin permitir que salga de la
/// aplicación ni que abra otras.
fn create_window(app: &App) -> tauri::Result<()> {
    let config = app.config();
    let window = config
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .ok_or(tauri::Error::WindowNotFound)?;
    // En desarrollo la interfaz la sirve Vite.
    let development = cfg!(dev).then(|| config.build.dev_url.clone()).flatten();
    #[cfg(debug_assertions)]
    let port = std::env::var(DEBUG_PORT)
        .ok()
        .and_then(|port| port.parse().ok());
    #[cfg(not(debug_assertions))]
    let port = None;
    let builder = WebviewWindowBuilder::from_config(app, window)?;
    #[cfg(debug_assertions)]
    let builder = match std::env::var_os(DEBUG_PROFILE) {
        Some(profile) => builder.data_directory(profile.into()),
        None => builder,
    };
    builder
        // Recargar o imprimir no tienen sentido aquí, y recargar perdería lo que
        // aún no se ha guardado.
        .browser_accelerator_keys(false)
        .additional_browser_args(&browser_arguments(cfg!(dev), port))
        .on_navigation(move |url| is_own_page(url, development.as_ref()))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    Ok(())
}

/// Deja a WebView2 sin red. La política de contenido no cubre la navegación y,
/// cuando `on_navigation` la rechaza, WebView2 ya ha hecho la petición. Los
/// protocolos de la aplicación no salen a la red.
fn browser_arguments(development: bool, debug_port: Option<u16>) -> String {
    // Al indicar argumentos se pierden los que pone Tauri.
    const DEFAULTS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
    let except = if development {
        ",EXCLUDE localhost"
    } else {
        ""
    };
    let debug = debug_port.map_or_else(String::new, |port| {
        format!(" --remote-debugging-port={port}")
    });
    format!("{DEFAULTS} --host-resolver-rules=\"MAP * ~NOTFOUND{except}\"{debug}")
}

/// `url` es de la propia interfaz.
fn is_own_page(url: &Url, development: Option<&Url>) -> bool {
    match development {
        Some(own) => url.origin() == own.origin(),
        None if cfg!(windows) => {
            url.scheme() == "http"
                && url.host_str() == Some("tauri.localhost")
                && url.port().is_none()
        }
        None => url.scheme() == "tauri" && url.host_str() == Some("localhost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vuelve a ejecutar esta misma prueba, que en el proceso hijo falla a
    /// propósito.
    #[test]
    fn a_panic_does_not_show_its_message() {
        const CHILD: &str = "MUSUBI_DESKTOP_PANIC";
        let secret = "先輩 C:/manga/capítulo";
        if std::env::var_os(CHILD).is_some() {
            hide_panic_messages();
            panic!("{secret}");
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::a_panic_does_not_show_its_message",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(!output.status.success());
        assert!(text.contains("Error interno de Musubi (main.rs:"), "{text}");
        assert!(!text.contains("先輩") && !text.contains("manga"), "{text}");
    }

    #[test]
    fn webview2_only_opens_a_debugging_port_if_asked() {
        let arguments = browser_arguments(false, None);
        assert!(arguments.contains("MAP * ~NOTFOUND\""), "{arguments}");
        assert!(!arguments.contains("remote-debugging"), "{arguments}");
        let arguments = browser_arguments(false, Some(9222));
        assert!(arguments.contains("MAP * ~NOTFOUND\""), "{arguments}");
        assert!(arguments.ends_with(" --remote-debugging-port=9222"));
    }

    #[test]
    fn the_window_only_shows_its_own_pages() {
        let url = |text: &str| Url::parse(text).unwrap();
        let own = if cfg!(windows) {
            "http://tauri.localhost/index.html"
        } else {
            "tauri://localhost/index.html"
        };
        assert!(is_own_page(&url(own), None));
        for other in [
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "file:///C:/Windows/win.ini",
            "http://musubi-page.localhost/1/x",
            "data:text/html,hola",
            "about:blank",
        ] {
            assert!(!is_own_page(&url(other), None), "{other}");
        }
        let vite = url("http://localhost:1420/");
        assert!(is_own_page(&url("http://localhost:1420/src/"), Some(&vite)));
        assert!(!is_own_page(&url("http://localhost:1421/"), Some(&vite)));
    }

    /// `Cargo.toml` es el único sitio donde se cambia la versión. El historial
    /// tiene que explicarla.
    #[test]
    fn the_changelog_explains_this_version() {
        let changelog = include_str!("../../../../CHANGELOG.md");
        let heading = format!("\n## [{}]", env!("CARGO_PKG_VERSION"));
        assert!(changelog.contains(&heading), "falta {heading:?}");
        for copy in [
            include_str!("../../package.json"),
            include_str!("../tauri.conf.json"),
        ] {
            assert!(!copy.contains("\"version\""), "la versión está repetida");
        }
    }
}
