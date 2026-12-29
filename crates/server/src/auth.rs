use std::borrow::Cow;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use subtle::ConstantTimeEq;
use url::form_urlencoded;

const COOKIE_NAME: &str = "crc_access";
const COOKIE_MAX_AGE_SECONDS: i64 = 30 * 24 * 60 * 60;
const QUERY_PARAMETER: &str = "access_token";

pub struct AccessToken(String);

impl AccessToken {
    pub fn new(token: impl Into<String>) -> Arc<Self> {
        Arc::new(AccessToken(token.into()))
    }

    pub fn is_auth_enabled(&self) -> bool {
        !self.0.is_empty()
    }

    fn matches(&self, provided: &str) -> bool {
        provided.as_bytes().ct_eq(self.0.as_bytes()).into()
    }

    fn has_valid_cookie(&self, headers: &HeaderMap) -> bool {
        headers
            .get(COOKIE)
            .and_then(|header| header.to_str().ok())
            .and_then(access_cookie)
            .is_some_and(|token| self.matches(&token))
    }

    fn has_valid_bearer(&self, headers: &HeaderMap) -> bool {
        headers
            .get(AUTHORIZATION)
            .and_then(|header| header.to_str().ok())
            .and_then(|header| header.strip_prefix("Bearer "))
            .is_some_and(|token| self.matches(token))
    }

    pub fn authorizes(&self, headers: &HeaderMap) -> bool {
        !self.is_auth_enabled() || self.has_valid_cookie(headers) || self.has_valid_bearer(headers)
    }

    fn cookie(&self, now: DateTime<Utc>) -> HeaderValue {
        let value: String = form_urlencoded::byte_serialize(self.0.as_bytes()).collect::<String>().replace('+', "%20");
        let expires = (now + TimeDelta::seconds(COOKIE_MAX_AGE_SECONDS)).format("%a, %d %b %Y %H:%M:%S GMT");
        HeaderValue::try_from(format!(
            "{COOKIE_NAME}={value}; Max-Age={COOKIE_MAX_AGE_SECONDS}; Path=/; Expires={expires}; HttpOnly; Secure; SameSite=Lax"
        ))
        .expect("a percent-encoded cookie is a valid header")
    }
}

fn access_cookie(header: &str) -> Option<String> {
    header
        .split(';')
        .filter_map(|part| part.split_once('='))
        .rfind(|(name, _)| name.trim() == COOKIE_NAME)
        .and_then(|(_, value)| decode_uri_component(value.trim()))
}

fn decode_uri_component(value: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let digits = tail.get(..2).filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))?;
            let digits = std::str::from_utf8(digits).ok()?;
            decoded.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &tail[2..];
        } else {
            decoded.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(decoded).ok()
}

fn query_token(uri: &Uri) -> Option<Cow<'_, str>> {
    let mut tokens = form_urlencoded::parse(uri.query()?.as_bytes()).filter(|(name, _)| name == QUERY_PARAMETER);
    let (_, token) = tokens.next()?;
    tokens.next().is_none().then_some(token)
}

fn strip_access_token(uri: &Uri) -> String {
    let query = uri.query().unwrap_or_default().split('?').next().unwrap_or_default();
    let rest = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form_urlencoded::parse(query.as_bytes()).filter(|(name, _)| name != QUERY_PARAMETER))
        .finish();
    if rest.is_empty() { uri.path().to_string() } else { format!("{}?{rest}", uri.path()) }
}

pub async fn require_access(State(access): State<Arc<AccessToken>>, request: Request, next: Next) -> Response {
    if access.authorizes(request.headers()) {
        return next.run(request).await;
    }
    if !query_token(request.uri()).is_some_and(|token| access.matches(&token)) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthorized" }))).into_response();
    }
    let mut response = if request.method() == Method::GET {
        let location = strip_access_token(request.uri());
        let header = HeaderValue::try_from(&location).expect("a request URI is a valid header");
        (StatusCode::FOUND, [(LOCATION, header)], format!("Found. Redirecting to {location}")).into_response()
    } else {
        next.run(request).await
    };
    response.headers_mut().append(SET_COOKIE, access.cookie(Utc::now()));
    response
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::middleware::from_fn_with_state;
    use axum::routing::any;
    use tower::ServiceExt;

    use super::*;

    const TOKEN: &str = "s3cret";

    async fn respond(token: &str, request: axum::http::request::Builder) -> Response {
        let access = AccessToken::new(token);
        Router::new()
            .route("/api/connections", any(|| async { "served" }))
            .layer(from_fn_with_state(access, require_access))
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn get(uri: &str) -> axum::http::request::Builder {
        Request::get(uri)
    }

    fn header(response: &Response, name: axum::http::HeaderName) -> &str {
        response.headers()[name].to_str().unwrap()
    }

    #[tokio::test]
    async fn exchanged_for_a_host_only_cookie_opens_the_api() {
        assert_eq!(respond(TOKEN, get("/api/connections")).await.status(), StatusCode::UNAUTHORIZED);

        let response = respond(TOKEN, get("/api/connections?access_token=s3cret&page=1")).await;
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(header(&response, LOCATION), "/api/connections?page=1");
        let set_cookie = header(&response, SET_COOKIE);
        assert!(set_cookie.starts_with("crc_access=s3cret; Max-Age=2592000; Path=/; Expires="));
        assert!(set_cookie.ends_with(" GMT; HttpOnly; Secure; SameSite=Lax"));
        let cookie = set_cookie.split(';').next().unwrap();

        assert_eq!(respond(TOKEN, get("/api/connections").header(COOKIE, cookie)).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn is_accepted_as_a_bearer_token_and_refused_when_wrong_or_missing() {
        for (name, value, expected) in [
            (AUTHORIZATION, "Bearer s3cret", StatusCode::OK),
            (AUTHORIZATION, "Bearer wrong!", StatusCode::UNAUTHORIZED),
            (AUTHORIZATION, "Bearer s3cret2", StatusCode::UNAUTHORIZED),
            (AUTHORIZATION, "s3cret", StatusCode::UNAUTHORIZED),
            (COOKIE, "crc_access=wrong", StatusCode::UNAUTHORIZED),
            (COOKIE, "crc_access=%zz", StatusCode::UNAUTHORIZED),
            (COOKIE, "other=1; crc_access=s3cret", StatusCode::OK),
            (COOKIE, "crc_access=s3cret; crc_access=wrong", StatusCode::UNAUTHORIZED),
        ] {
            let response = respond(TOKEN, get("/api/connections").header(name, value)).await;
            assert_eq!(response.status(), expected, "{value}");
        }
    }

    #[tokio::test]
    async fn is_not_needed_when_none_is_configured() {
        assert_eq!(respond("", get("/api/connections")).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn in_the_query_serves_other_methods_without_a_redirect() {
        let response = respond(TOKEN, Request::post("/api/connections?access_token=s3cret")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key(SET_COOKIE));
    }

    #[tokio::test]
    async fn repeated_in_the_query_is_refused() {
        let response = respond(TOKEN, get("/api/connections?access_token=s3cret&access_token=s3cret")).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn with_special_characters_survives_the_cookie_round_trip() {
        let token = "a+b c/ü;=%";
        let query: String = form_urlencoded::byte_serialize(token.as_bytes()).collect();
        let response = respond(token, get(&format!("/api/connections?access_token={query}"))).await;
        assert_eq!(header(&response, LOCATION), "/api/connections");
        let cookie = header(&response, SET_COOKIE).split(';').next().unwrap().to_string();
        assert_eq!(respond(token, get("/api/connections").header(COOKIE, cookie)).await.status(), StatusCode::OK);
    }
}
