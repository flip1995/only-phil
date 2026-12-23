//! Cloudflare D1 over its REST API (`…/d1/database/{id}/query`), one batch
//! per request (D1 runs a batch as one transaction).

use serde::Deserialize;
use serde_json::json;

use super::{DbError, Row, Stmt};

pub const API_BASE: &str = "https://api.cloudflare.com/client/v4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct D1Config {
    pub account_id: String,
    pub database_id: String,
    /// Secret.
    pub api_token: String,
    /// [`API_BASE`]; tests point it at a local fake.
    pub api_base: String,
}

pub struct D1 {
    config: D1Config,
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    errors: Vec<ApiError>,
    #[serde(default)]
    result: Vec<QueryResult>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct QueryResult {
    #[serde(default)]
    results: Option<Vec<Row>>,
}

impl D1 {
    pub fn new(config: D1Config) -> Self {
        Self {
            config,
            http: crate::net::http_client(),
        }
    }

    pub async fn batch(&self, stmts: &[Stmt]) -> Result<Vec<Vec<Row>>, DbError> {
        let url = format!(
            "{}/accounts/{}/d1/database/{}/query",
            self.config.api_base, self.config.account_id, self.config.database_id
        );
        let body = json!({ "batch": stmts });
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.api_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| DbError::Network(e.without_url().to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| DbError::Network(e.without_url().to_string()))?;
        let envelope: Option<Envelope> = serde_json::from_str(&text).ok();
        let message = envelope
            .as_ref()
            .map(|e| {
                e.errors
                    .iter()
                    .map(|e| e.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| format!("HTTP {status}"));
        match envelope {
            Some(envelope) if status.is_success() && envelope.success => Ok(envelope
                .result
                .into_iter()
                .map(|r| r.results.unwrap_or_default())
                .collect()),
            // D1 answers 400 when SQLite refuses a statement; everything
            // else (auth, limits, outages) may work later.
            _ if status == reqwest::StatusCode::BAD_REQUEST => Err(DbError::Sql(message)),
            _ => Err(DbError::Network(message)),
        }
    }
}

/// A stand-in for D1's REST API backed by SQLite, for tests.
#[cfg(all(test, feature = "sqlite"))]
pub mod fake {
    use std::sync::{Arc, Mutex};

    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::{Json, Router};
    use serde_json::{Value, json};

    use super::super::Stmt;

    #[derive(Clone)]
    pub struct Fake {
        pub conn: Arc<Mutex<rusqlite::Connection>>,
        /// Answer 503 to everything (D1 can't be reached).
        pub down: Arc<std::sync::atomic::AtomicBool>,
        pub requests: Arc<std::sync::atomic::AtomicUsize>,
    }

    /// Starts the fake on a free port; returns its API base URL.
    pub async fn start() -> (String, Fake) {
        let fake = Fake {
            conn: Arc::new(Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            down: Arc::default(),
            requests: Arc::default(),
        };
        let app = Router::new()
            .route(
                "/accounts/{account}/d1/database/{db}/query",
                axum::routing::post(query),
            )
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), fake)
    }

    async fn query(State(fake): State<Fake>, Json(body): Json<Value>) -> impl IntoResponse {
        use std::sync::atomic::Ordering;
        fake.requests.fetch_add(1, Ordering::SeqCst);
        if fake.down.load(Ordering::SeqCst) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"success": false})),
            )
                .into_response();
        }
        let stmts: Vec<Stmt> = serde_json::from_value(body["batch"].clone()).unwrap();
        // Parameters arrive as JSON strings, as D1 gets them.
        match super::super::local::run(&mut fake.conn.lock().unwrap(), &stmts) {
            Ok(results) => Json(json!({
                "success": true,
                "errors": [],
                "result": results.into_iter().map(|rows| json!({"results": rows, "success": true, "meta": {}})).collect::<Vec<_>>(),
            }))
            .into_response(),
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"success": false, "errors": [{"code": 7500, "message": e.to_string()}]})),
            )
                .into_response(),
        }
    }
}
