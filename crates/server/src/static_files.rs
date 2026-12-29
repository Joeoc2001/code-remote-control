use std::path::Path;

use anyhow::Context;
use axum::Router;
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::middleware::map_response;
use axum::response::{Html, Response};
use axum::routing::get;
use tower_http::services::ServeDir;

pub fn client_files(dist: &Path) -> anyhow::Result<Router> {
    let index_path = dist.join("index.html");
    let index =
        std::fs::read_to_string(&index_path).with_context(|| format!("Could not read {}", index_path.display()))?;
    let index = Router::new().fallback_service(get(move || async move { Html(index) }));
    let files = ServeDir::new(dist).append_index_html_on_directories(false).precompressed_gzip().fallback(index);
    Ok(Router::new().fallback_service(files).layer(map_response(revalidate)))
}

async fn revalidate(mut response: Response) -> Response {
    response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=0"));
    response
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, IF_MODIFIED_SINCE, LAST_MODIFIED};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;

    fn dist() -> TempDir {
        let dist = tempfile::tempdir().unwrap();
        std::fs::create_dir(dist.path().join("assets")).unwrap();
        for (path, contents) in [
            ("index.html", "<!doctype html>"),
            ("assets/app.js", "js"),
            ("assets/app.css", "css"),
            ("assets/app.wasm", "wasm"),
            ("assets/font.woff2", "font"),
            ("favicon.ico", "icon"),
            ("logo.svg", "svg"),
        ] {
            std::fs::write(dist.path().join(path), contents).unwrap();
        }
        dist
    }

    async fn fetch(dist: &TempDir, request: Request) -> Response {
        client_files(dist.path()).unwrap().oneshot(request).await.unwrap()
    }

    async fn fetch_text(dist: &TempDir, path: &str) -> (StatusCode, String, String) {
        let response = fetch(dist, Request::get(path).body(Body::empty()).unwrap()).await;
        let status = response.status();
        let content_type = response.headers()[CONTENT_TYPE].to_str().unwrap().to_string();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, content_type, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn files_have_the_content_type_browsers_require() {
        let dist = dist();
        for (path, content_type, body) in [
            ("/assets/app.js", "text/javascript", "js"),
            ("/assets/app.css", "text/css", "css"),
            ("/assets/app.wasm", "application/wasm", "wasm"),
            ("/assets/font.woff2", "font/woff2", "font"),
            ("/favicon.ico", "image/x-icon", "icon"),
            ("/logo.svg", "image/svg+xml", "svg"),
        ] {
            assert_eq!(fetch_text(&dist, path).await, (StatusCode::OK, content_type.into(), body.into()), "{path}");
        }
    }

    #[tokio::test]
    async fn every_other_path_serves_the_index() {
        let dist = dist();
        for path in
            ["/", "/tasks", "/view/abc", "/assets", "/assets/", "/assets/gone.js", "/index.html/", "/%2e%2e/etc"]
        {
            let (status, content_type, body) = fetch_text(&dist, path).await;
            assert_eq!(
                (status, content_type.as_str(), body.as_str()),
                (StatusCode::OK, "text/html; charset=utf-8", "<!doctype html>"),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn files_are_revalidated_on_every_use() {
        let dist = dist();
        let response = fetch(&dist, Request::get("/assets/app.js").body(Body::empty()).unwrap()).await;
        assert_eq!(response.headers()[CACHE_CONTROL], "public, max-age=0");
        let last_modified = response.headers()[LAST_MODIFIED].clone();
        let request = Request::get("/assets/app.js").header(IF_MODIFIED_SINCE, last_modified).body(Body::empty());
        assert_eq!(fetch(&dist, request.unwrap()).await.status(), StatusCode::NOT_MODIFIED);
    }

    #[test]
    fn a_missing_client_is_an_error() {
        let error = client_files(Path::new("/nonexistent")).unwrap_err();
        assert_eq!(error.to_string(), "Could not read /nonexistent/index.html");
    }

    #[tokio::test]
    async fn serves_the_gzipped_copy_of_a_file_only_to_clients_that_accept_it() {
        let dist = dist();
        std::fs::write(dist.path().join("assets/app.wasm.gz"), "gzipped").unwrap();
        for (accepted, expected_encoding, expected_body) in
            [("gzip, br", Some("gzip"), "gzipped"), ("br", None, "wasm")]
        {
            let request =
                Request::get("/assets/app.wasm").header(ACCEPT_ENCODING, accepted).body(Body::empty()).unwrap();
            let response = fetch(&dist, request).await;
            let encoding = response.headers().get(CONTENT_ENCODING).map(|value| value.to_str().unwrap().to_string());
            assert_eq!(response.headers()[CONTENT_TYPE], "application/wasm");
            assert_eq!(encoding.as_deref(), expected_encoding);
            assert_eq!(to_bytes(response.into_body(), usize::MAX).await.unwrap(), expected_body);
        }
    }
}
