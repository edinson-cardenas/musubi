//! Protocolo con el que la interfaz carga la imagen de una página (§6.9).
//!
//! Solo entiende `<sesión>/<ID de página>` del proyecto abierto y responde con
//! su PNG original. Todo lo demás es un 404: no recibe rutas ni da acceso a
//! otros recursos.

use musubi_pipeline::PageId;
use tauri::http::{Method, Request, Response, StatusCode, header};

use crate::error::{CommandError, ErrorCode};
use crate::workspace::Workspace;

pub const SCHEME: &str = "musubi-page";

/// Dirección de una página. En Windows, WebView2 sirve los protocolos propios
/// como `http://<protocolo>.localhost`.
pub fn url(session: u32, page: PageId) -> String {
    if cfg!(windows) {
        format!("http://{SCHEME}.localhost/{session}/{page}")
    } else {
        format!("{SCHEME}://localhost/{session}/{page}")
    }
}

/// Lee la imagen que pide `request`.
pub fn respond(workspace: &Workspace, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some((session, page)) = target(request) else {
        return not_found();
    };
    match workspace.image(session, page) {
        Ok(png) => response(StatusCode::OK, "image/png", png),
        Err(error) => failed(&error),
    }
}

/// La interfaz pregunta el motivo con `explain_image`.
pub fn failed(error: &CommandError) -> Response<Vec<u8>> {
    if error.code == ErrorCode::Busy {
        response(StatusCode::SERVICE_UNAVAILABLE, "text/plain", Vec::new())
    } else {
        not_found()
    }
}

pub fn not_found() -> Response<Vec<u8>> {
    response(StatusCode::NOT_FOUND, "text/plain", Vec::new())
}

/// Sesión y página de una dirección escrita exactamente como la de [`url`].
fn target(request: &Request<Vec<u8>>) -> Option<(u32, &str)> {
    let uri = request.uri();
    if request.method() != Method::GET || uri.query().is_some() {
        return None;
    }
    let (session, page) = uri.path().strip_prefix('/')?.split_once('/')?;
    let id: PageId = page.parse().ok()?;
    let number: u32 = session.parse().ok()?;
    (id.to_string() == page && number.to_string() == session).then_some((number, page))
}

fn response(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if let Ok(value) = content_type.parse() {
        headers.insert(header::CONTENT_TYPE, value);
    }
    // Sin caché: la imagen se vuelve a comprobar cada vez y no queda en el
    // disco fuera del proyecto.
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    response
}
