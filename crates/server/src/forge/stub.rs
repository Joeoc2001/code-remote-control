use std::sync::Arc;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::Value;
use tokio::net::TcpListener;

#[derive(Clone, Debug)]
pub struct StubRequest {
    pub method: String,
    pub path: String,
    pub token: String,
    pub body: Value,
    pub headers: HeaderMap,
}

pub type Reply = (u16, String);

pub struct Stub {
    pub base: String,
    requests: Arc<Mutex<Vec<StubRequest>>>,
}

fn token(headers: &HeaderMap) -> String {
    let header = |name: &str| headers.get(name).map(|value| value.to_str().unwrap());
    match header("private-token") {
        Some(token) => token.to_string(),
        None => header("authorization").unwrap().strip_prefix("Bearer ").unwrap().to_string(),
    }
}

impl Stub {
    pub async fn start(reply: impl Fn(StubRequest) -> BoxFuture<'static, Reply> + Send + Sync + 'static) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (recorded, reply) = (requests.clone(), Arc::new(reply));
        let app = Router::new().fallback(move |request: Request| {
            let (recorded, reply) = (recorded.clone(), reply.clone());
            async move {
                let (parts, body) = request.into_parts();
                let body = to_bytes(body, usize::MAX).await.unwrap();
                let request = StubRequest {
                    method: parts.method.to_string(),
                    path: parts.uri.to_string(),
                    token: token(&parts.headers),
                    body: if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() },
                    headers: parts.headers,
                };
                recorded.lock().push(request.clone());
                let (status, text) = reply(request).await;
                (StatusCode::from_u16(status).unwrap(), text)
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Stub { base, requests }
    }

    pub async fn answering(reply: impl Fn(&StubRequest) -> Reply + Send + Sync + 'static) -> Stub {
        Stub::start(move |request| std::future::ready(reply(&request)).boxed()).await
    }

    pub fn requests(&self) -> Vec<StubRequest> {
        self.requests.lock().clone()
    }

    pub fn paths(&self) -> Vec<String> {
        self.requests().into_iter().map(|request| request.path).collect()
    }
}
