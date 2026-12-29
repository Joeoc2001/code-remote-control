use std::sync::Arc;

use axum::body::to_bytes;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use http::header::CONTENT_TYPE;
use http::request::Parts;
use http::{HeaderMap, StatusCode};
use http_body_util::LengthLimitError;
use serde_json::{Map, Value, json};
use url::form_urlencoded;

use crate::app::App;

mod config_templates;
mod containers;
mod forges;
mod quick_prompts;
mod tasks;
mod watched_repos;

const JSON_BODY_LIMIT_BYTES: usize = 100 * 1024;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .merge(tasks::router(app.clone()))
        .merge(quick_prompts::router(app.clone()))
        .merge(watched_repos::router(app.clone()))
        .merge(config_templates::router(app.clone()))
        .merge(containers::router(app.clone()))
        .merge(forges::router(app))
        .route("/api/", any(unknown_path))
        .route("/api/{*path}", any(unknown_path))
        .method_not_allowed_fallback(unknown_path)
        .route_layer(from_fn(finish_after_disconnect))
}

async fn finish_after_disconnect(request: Request, next: Next) -> ApiResult {
    tokio::spawn(next.run(request)).await.map_err(anyhow::Error::from).or_fail("Internal server error")
}

async fn unknown_path() -> ApiError {
    not_found("Not found")
}

#[derive(Debug)]
struct ApiError(StatusCode, String);

type ApiResult<T = Response> = Result<T, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad_request(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, error.into())
}

fn not_found(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, error.into())
}

fn conflict(error: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, error.into())
}

trait OrFail<T> {
    fn or_fail(self, error: &str) -> ApiResult<T>;
}

impl<T> OrFail<T> for anyhow::Result<T> {
    fn or_fail(self, error: &str) -> ApiResult<T> {
        self.map_err(|cause| {
            eprintln!("{error}: {cause:?}");
            ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
        })
    }
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

struct JsonBody(Value);

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = ApiError;

    async fn from_request(request: Request, _state: &S) -> ApiResult<Self> {
        if !is_json(request.headers()) {
            return Ok(JsonBody(json!({})));
        }
        let bytes = to_bytes(request.into_body(), JSON_BODY_LIMIT_BYTES).await.map_err(|err| {
            if err.into_inner().is::<LengthLimitError>() {
                ApiError(StatusCode::PAYLOAD_TOO_LARGE, "request entity too large".to_string())
            } else {
                bad_request("request aborted")
            }
        })?;
        if bytes.is_empty() {
            return Ok(JsonBody(json!({})));
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|err| bad_request(err.to_string()))?;
        if !body.is_object() && !body.is_array() {
            return Err(bad_request("The request body must be a JSON object or array"));
        }
        Ok(JsonBody(body))
    }
}

struct QueryParams(Value);

impl<S: Send + Sync> FromRequestParts<S> for QueryParams {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let mut params = Map::new();
        for (key, value) in form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()) {
            let name = key.split('[').next().unwrap_or_default().to_string();
            let is_plain = name == key && !params.contains_key(&name);
            params.insert(name, if is_plain { json!(value) } else { json!([value]) });
        }
        Ok(QueryParams(Value::Object(params)))
    }
}

fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(flag)) => !flag,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

#[cfg(test)]
mod tests;
