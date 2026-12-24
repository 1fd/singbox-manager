//! Embedded SPA. `web/dist` is compiled into the binary so the production
//! artifact is a single executable; unknown `/api/*` paths stay JSON 404s.
use axum::{
    body::Body,
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use include_dir::{include_dir, Dir};

static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/web/dist");

const API_404: &str = r#"{"error":{"code":"NOT_FOUND","message":"API endpoint not found"}}"#;

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") || path == "health" || path == "ready" {
        return json_404();
    }

    let candidate = if path.is_empty() { "index.html" } else { path };
    if let Some(file) = ASSETS.get_file(candidate) {
        return file_response(candidate, file.contents());
    }

    // SPA history fallback (e.g. /policy, /tasks).
    if let Some(index) = ASSETS.get_file("index.html") {
        return file_response("index.html", index.contents());
    }
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "frontend not built: run npm run build in client/",
    )
        .into_response()
}

fn file_response(name: &str, bytes: &[u8]) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_of(name))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if name.starts_with("assets/") {
        builder = builder.header(header::CACHE_CONTROL, "public, max-age=31536000, immutable");
    } else {
        builder = builder.header(header::CACHE_CONTROL, "no-cache");
    }
    builder
        .body(Body::from(bytes.to_vec()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn json_404() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "application/problem+json; charset=utf-8")],
        API_404,
    )
        .into_response()
}

fn mime_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
