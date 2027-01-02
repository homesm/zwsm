//! The web UI's files, built into the program (`ui/dist`, gzip-compressed at build time by
//! `tools/embed_ui.py` into `src/ui_files.rs`).

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::app::App;

#[path = "ui_files.rs"]
mod files;

pub fn router() -> Router<std::sync::Arc<App>> {
    Router::new().route("/", get(index)).route("/{*path}", get(file))
}

fn serve(path: &str) -> Response {
    let Some((ctype, gz)) = files::get(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut r = gz.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    r
}

async fn index() -> Response {
    serve("index.html")
}

async fn file(Path(path): Path<String>) -> Response {
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match files::get(&path) {
        Some(_) => serve(&path),
        // Client-side routes load the app.
        None => serve("index.html"),
    }
}
