//! Embedded static assets for the web UI.
//!
//! This module uses rust-embed to bundle the frontend build output
//! directly into the binary, eliminating the need for separate static files.
//!
//! When the "static" feature is not enabled, serves a simple message
//! indicating that static assets are not available.

use axum::{
    extract::Path,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
#[cfg(not(feature = "static"))]
use std::path::PathBuf;
#[cfg(not(feature = "static"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

#[cfg(not(feature = "static"))]
static SERVING_STATIC_DIR: AtomicBool = AtomicBool::new(false);

/// In-process frontend asset resolver hook (e.g. Tauri embedded `asset_resolver()`).
pub type FrontendAssetResolver = Arc<dyn Fn(&str) -> Option<(Vec<u8>, String)> + Send + Sync>;

static CUSTOM_ASSET_RESOLVER: OnceLock<FrontendAssetResolver> = OnceLock::new();

/// Register a process-wide fallback asset resolver for the API server.
pub fn register_frontend_asset_resolver(resolver: FrontendAssetResolver) {
    let _ = CUSTOM_ASSET_RESOLVER.set(resolver);
}

/// Reject a (percent-decoded) request path that could escape the asset root before it
/// reaches a filesystem-backed resolver: the Tauri dev resolver `fs::read`s whatever it
/// is given and keeps `..` components, so `/..%2F..%2FCargo.toml` must never get that far.
/// Rejects backslashes, control bytes, and `.` / `..` segments; returns the path with
/// its leading slashes removed.
fn sanitize_asset_path(raw_path: &str) -> Option<&str> {
    let trimmed = raw_path.trim_start_matches('/');
    if trimmed.chars().any(|c| c == '\\' || c.is_control()) {
        return None;
    }
    if trimmed.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }
    Some(trimmed)
}

#[cfg(not(feature = "static"))]
fn resolve_custom_asset(raw_path: &str) -> Option<(Vec<u8>, String)> {
    let trimmed = sanitize_asset_path(raw_path)?;
    if trimmed.starts_with("api/") || trimmed.starts_with("ws") {
        return None;
    }
    let resolver = CUSTOM_ASSET_RESOLVER.get()?;
    if trimmed.is_empty() {
        return resolver("index.html");
    }
    if let Some(hit) = resolver(trimmed) {
        return Some(hit);
    }
    let is_file = trimmed
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.contains('.'));
    if !is_file {
        return resolver("index.html");
    }
    None
}

/// Resolve the runtime directory containing built frontend assets (`index.html`),
/// honoring `NEOMIND_WEB_DIR` first and probing standard deployment/workspace paths.
#[cfg(not(feature = "static"))]
pub fn resolve_web_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("NEOMIND_WEB_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let dir = PathBuf::from(trimmed);
            return dir.join("index.html").is_file().then_some(dir);
        }
    }

    let mut candidates = vec![PathBuf::from("/var/www/neomind"), PathBuf::from("web/dist")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("../web"));
            candidates.push(exe_dir.join("web"));
            candidates.push(exe_dir.join("web/dist"));
            candidates.push(exe_dir.join("../web/dist"));
            candidates.push(exe_dir.join("../../web/dist"));
            candidates.push(exe_dir.join("../Resources/web"));
        }
    }

    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}

/// Check whether frontend assets are actually served by this API server process.
pub fn has_frontend_assets() -> bool {
    #[cfg(feature = "static")]
    {
        has_embedded_assets()
    }
    #[cfg(not(feature = "static"))]
    {
        SERVING_STATIC_DIR.load(Ordering::Relaxed)
            || CUSTOM_ASSET_RESOLVER
                .get()
                .is_some_and(|r| r("index.html").is_some())
    }
}

#[cfg(feature = "static")]
use rust_embed::RustEmbed;

#[cfg(feature = "static")]
/// Embedded static files from the web frontend build.
/// The `static/` directory should contain the output of `npm run build` from web/.
#[derive(RustEmbed)]
#[folder = "static/"]
#[prefix = ""]
struct Assets;

/// Fallback to index.html for SPA routing.
/// This ensures that routes like /dashboard work client-side.
#[cfg(feature = "static")]
fn get_asset_path(path: &str) -> String {
    // Remove leading slash
    let path = path.trim_start_matches('/');

    // For empty path or API routes, return index
    if path.is_empty() || path.starts_with("api/") || path.starts_with("ws") {
        return "index.html".to_string();
    }

    // Check if the file exists in assets
    if Assets::get(path).is_some() {
        return path.to_string();
    }

    // For SPA routes, fall back to index.html
    // This handles client-side routing
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    // If no extension, it's likely a SPA route - serve index.html
    if ext.is_empty() {
        return "index.html".to_string();
    }

    // Otherwise, try the path as-is (404 if not found)
    path.to_string()
}

/// Serve an embedded static file.
///
/// # Arguments
/// * `path` - The file path relative to the static directory
///
/// # Behavior
/// - If static assets are embedded, serves them with correct MIME type
/// - If static assets are not embedded, returns a helpful message
/// - For SPA routes, falls back to index.html
#[cfg(feature = "static")]
pub async fn serve_asset(Path(path): Path<String>) -> impl IntoResponse {
    // Embedded assets are a keyed lookup, so traversal cannot read outside them —
    // but reject the shape outright so both builds treat it identically.
    let Some(safe_path) = sanitize_asset_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asset_path = get_asset_path(safe_path);

    Assets::get(&asset_path)
        .map(|file| {
            let mime = mime_guess::from_path(&asset_path)
                .first_or_octet_stream()
                .to_string();

            // Enable caching for static assets
            let cache_control = if asset_path.ends_with(".html") {
                "no-cache, no-store, must-revalidate"
            } else {
                "public, max-age=31536000, immutable"
            };

            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(&mime)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_str(cache_control)
                    .unwrap_or_else(|_| HeaderValue::from_static("public, max-age=3600")),
            );

            (headers, file.data.to_vec()).into_response()
        })
        .unwrap_or_else(|| {
            // File not found - for SPA routes, serve index.html
            if let Some(index) = Assets::get("index.html") {
                let html = String::from_utf8(index.data.to_vec()).unwrap_or_else(|_| {
                    "<!DOCTYPE html><html><body>App loading...</body></html>".to_string()
                });

                // Inject 404 status for actual missing assets
                if asset_path.contains('.') {
                    (StatusCode::NOT_FOUND, html).into_response()
                } else {
                    let mut headers = HeaderMap::new();
                    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
                    (headers, html).into_response()
                }
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        })
}

/// Serve an embedded static file (fallback when static feature is disabled).
#[cfg(not(feature = "static"))]
pub async fn serve_asset(Path(path): Path<String>) -> impl IntoResponse {
    // `path` is percent-decoded by axum: `/..%2F..%2Fx` arrives here as `/../../x`.
    let Some(trimmed) = sanitize_asset_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    // For API routes, return 404 (they should be handled elsewhere)
    if trimmed.starts_with("api/") || trimmed.starts_with("ws") {
        return StatusCode::NOT_FOUND.into_response();
    }

    if let Some((bytes, mime)) = resolve_custom_asset(trimmed) {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
        );
        return (StatusCode::OK, headers, bytes).into_response();
    }

    // Return a helpful message when static assets are not embedded
    let html = r#"
<!DOCTYPE html>
<html>
<head>
    <title>NeoMind - Static Assets Not Available</title>
    <style>
        body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
               max-width: 600px; margin: 100px auto; padding: 20px; line-height: 1.6; }
        h1 { color: #333; }
        .info { background: #f5f5f5; padding: 15px; border-radius: 5px; margin: 20px 0; }
        code { background: #e0e0e0; padding: 2px 6px; border-radius: 3px; }
    </style>
</head>
<body>
    <h1>NeoMind API Server</h1>
    <div class="info">
        <p><strong>Static assets are not embedded.</strong></p>
        <p>To enable the web UI, rebuild with:</p>
        <pre><code>cargo build --features static</code></pre>
        <p>Or build the frontend separately:</p>
        <pre><code>cd web && npm run build && cp -r dist/* ../crates/api/static/</code></pre>
    </div>
    <p>The API server is running. You can access the API endpoints directly.</p>
</body>
</html>
    "#;

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
    (headers, html.to_string()).into_response()
}

/// Serve the main index.html entry point.
#[cfg(feature = "static")]
pub async fn serve_index() -> impl IntoResponse {
    Assets::get("index.html")
        .map(|file| {
            let html = String::from_utf8(file.data.to_vec())
                .unwrap_or_else(|_| "<!DOCTYPE html><html><body>Error loading app</body></html>".to_string());
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
            (headers, html)
        })
        .unwrap_or_else(|| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
            (headers, "<!DOCTYPE html><html><body>NeoMind UI not found. Please run: cd web && npm run build</body></html>".to_string())
        })
        .into_response()
}

/// Serve the main index.html entry point (fallback when static feature is disabled).
#[cfg(not(feature = "static"))]
pub async fn serve_index() -> impl IntoResponse {
    if let Some((bytes, mime)) = resolve_custom_asset("") {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&mime).unwrap_or_else(|_| HeaderValue::from_static("text/html")),
        );
        return (StatusCode::OK, headers, bytes).into_response();
    }

    let html = r#"
<!DOCTYPE html>
<html>
<head>
    <title>NeoMind</title>
    <style>
        body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
               max-width: 600px; margin: 100px auto; padding: 20px; line-height: 1.6; }
        h1 { color: #333; }
        .info { background: #f5f5f5; padding: 15px; border-radius: 5px; margin: 20px 0; }
        code { background: #e0e0e0; padding: 2px 6px; border-radius: 3px; }
    </style>
</head>
<body>
    <h1>NeoMind API Server</h1>
    <div class="info">
        <p><strong>Static assets are not embedded.</strong></p>
        <p>To enable the web UI, rebuild with:</p>
        <pre><code>cargo build --features static</code></pre>
    </div>
    <p>The API server is running. Access the API via <code>/api/*</code> endpoints.</p>
</body>
</html>
    "#;

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
    (headers, html.to_string()).into_response()
}

/// Check if embedded assets are available.
#[cfg(feature = "static")]
pub fn has_embedded_assets() -> bool {
    Assets::get("index.html").is_some()
}

/// Check if embedded assets are available (fallback when static feature is disabled).
#[cfg(not(feature = "static"))]
pub fn has_embedded_assets() -> bool {
    false
}

/// Get a list of embedded asset paths (for debugging).
#[cfg(feature = "static")]
pub fn list_embedded_assets() -> Vec<&'static str> {
    // rust-embed doesn't provide a way to list all files at compile time
    // This is a placeholder for potential future use
    vec!["index.html"]
}

/// Get a list of embedded asset paths (fallback when static feature is disabled).
#[cfg(not(feature = "static"))]
pub fn list_embedded_assets() -> Vec<&'static str> {
    vec![]
}

/// Configure static file serving using embedded assets (compile-time).
#[cfg(feature = "static")]
pub fn configure_static_file_serving<S>(router: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    // A single catch-all serves everything. A dedicated `/assets/*path` route
    // used to sit here, but axum's `Path<String>` extracts ONLY the wildcard
    // segment — for `/assets/index.js` that is `index.js` without the
    // `assets/` prefix — so `Assets::get` missed every hashed asset and the
    // SPA fell back to a 404 index (blank page). The catch-all captures the
    // full path and matches `/assets/...` equally well.
    let static_routes = Router::new()
        .route("/*path", get(serve_asset))
        .route("/", get(serve_index));
    router.merge(static_routes)
}

/// Configure static file serving using runtime directory or registered resolver.
#[cfg(not(feature = "static"))]
pub fn configure_static_file_serving<S>(router: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    if let Some(web_dir) = resolve_web_dir() {
        use tower_http::services::{ServeDir, ServeFile};
        SERVING_STATIC_DIR.store(true, Ordering::Relaxed);
        tracing::info!("Serving frontend static files from: {}", web_dir.display());
        let index_path = web_dir.join("index.html");
        // ServeDir handles static files; Cache-Control is set by the per-path
        // middleware in router.rs (cache_headers_layer) applied to the fallback.
        router.fallback_service(ServeDir::new(&web_dir).fallback(ServeFile::new(index_path)))
    } else {
        SERVING_STATIC_DIR.store(false, Ordering::Relaxed);
        tracing::info!("No frontend web directory found, using custom resolver or API-only mode");
        let static_routes = Router::new()
            .route("/*path", get(serve_asset))
            .route("/", get(serve_index));
        router.merge(static_routes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_has_embedded_assets() {
        // Should return a boolean without panicking
        let _ = has_embedded_assets();
        let _ = has_frontend_assets();
    }

    #[test]
    fn test_list_embedded_assets() {
        // Should return a vector without panicking
        let _ = list_embedded_assets();
    }

    // `Path<String>` hands us the percent-DECODED path, so these are the shapes a
    // `/..%2F..%2FCargo.toml` request actually reaches the resolver with.
    #[test]
    fn sanitize_asset_path_rejects_traversal_and_keeps_normal_paths() {
        assert_eq!(sanitize_asset_path("/"), Some(""));
        assert_eq!(sanitize_asset_path("index.html"), Some("index.html"));
        assert_eq!(
            sanitize_asset_path("/assets/index-BXkLRotI.js"),
            Some("assets/index-BXkLRotI.js")
        );
        assert_eq!(
            sanitize_asset_path("//assets/app.css"),
            Some("assets/app.css")
        );

        // Dot segments, in any position.
        assert_eq!(sanitize_asset_path("/../../Cargo.toml"), None);
        assert_eq!(sanitize_asset_path("../../../../../../../etc/hosts"), None);
        assert_eq!(sanitize_asset_path("assets/../../secrets.redb"), None);
        assert_eq!(sanitize_asset_path("./index.html"), None);
        assert_eq!(sanitize_asset_path("assets/./app.js"), None);

        // Backslashes and control bytes.
        assert_eq!(sanitize_asset_path("..\\..\\Cargo.toml"), None);
        assert_eq!(sanitize_asset_path("assets\\app.js"), None);
        assert_eq!(sanitize_asset_path("a\u{0}b.js"), None);
        assert_eq!(sanitize_asset_path("a\nb.js"), None);
    }

    #[cfg(feature = "static")]
    #[test]
    fn test_get_asset_path() {
        // Root path should serve index.html
        assert_eq!(get_asset_path("/"), "index.html");
        assert_eq!(get_asset_path(""), "index.html");

        // API routes should serve index.html (for SPA)
        assert_eq!(get_asset_path("/api/test"), "index.html");

        // Known assets should use their path
        assert_eq!(get_asset_path("/assets/index.js"), "assets/index.js");

        // SPA routes without extension should serve index.html
        assert_eq!(get_asset_path("/dashboard"), "index.html");
        assert_eq!(get_asset_path("/devices"), "index.html");
    }
}
