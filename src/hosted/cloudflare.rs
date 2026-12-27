//! The few Cloudflare API calls hosted mode needs: a D1 database, uploading
//! the Worker, and the routes that put it on the site's address.
//!
//! Token permissions: Account → D1: Edit, Account → Workers Scripts: Edit,
//! Zone → Workers Routes: Edit, Zone → Zone: Read.

use serde_json::{Value, json};

use crate::db::d1::API_BASE;

pub struct Api {
    http: reqwest::Client,
    account_id: String,
    token: String,
    base: String,
}

/// A Workers route: `pattern` → `script` (`None`: no Worker there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub id: String,
    pub pattern: String,
    pub script: Option<String>,
}

/// What to do with the site's routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteChange {
    Create {
        pattern: String,
        script: Option<String>,
    },
    Update {
        id: String,
        pattern: String,
        script: Option<String>,
        /// The Worker it pointed to before (for the log).
        was: Option<String>,
    },
}

/// The routes the site needs: everything through the Worker, except the
/// stream connection (`/api/ws`), which goes straight to the PC.
pub fn wanted_routes(host: &str, script: &str) -> Vec<(String, Option<String>)> {
    vec![
        (format!("{host}/*"), Some(script.to_owned())),
        (format!("{host}/api/ws*"), None),
    ]
}

/// Changes that make `existing` serve the site from `script`. A Worker on the
/// start page `host/` (the simple "PC is off" one) would win over `host/*`
/// there, so that route points to `script` too. Workers on other paths (like
/// the book on `host/docs/*`) stay.
pub fn plan_routes(existing: &[Route], host: &str, script: &str) -> Vec<RouteChange> {
    let wanted = wanted_routes(host, script);
    let mut changes = Vec::new();
    for (pattern, target) in &wanted {
        match existing.iter().find(|r| &r.pattern == pattern) {
            Some(r) if &r.script == target => {}
            Some(r) => changes.push(RouteChange::Update {
                id: r.id.clone(),
                pattern: pattern.clone(),
                script: target.clone(),
                was: r.script.clone(),
            }),
            None => changes.push(RouteChange::Create {
                pattern: pattern.clone(),
                script: target.clone(),
            }),
        }
    }
    let start_page = format!("{host}/");
    for r in existing {
        let other_worker = r.script.as_deref().is_some_and(|s| s != script);
        if r.pattern == start_page && other_worker {
            changes.push(RouteChange::Update {
                id: r.id.clone(),
                pattern: r.pattern.clone(),
                script: Some(script.to_owned()),
                was: r.script.clone(),
            });
        }
    }
    changes
}

fn with_query(url: &str, key: &str, value: &str) -> Result<reqwest::Url, String> {
    reqwest::Url::parse_with_params(url, &[(key, value)]).map_err(|e| e.to_string())
}

impl Api {
    pub fn new(account_id: &str, token: &str) -> Self {
        Self {
            http: crate::net::http_client(),
            account_id: account_id.trim().to_owned(),
            token: token.trim().to_owned(),
            base: API_BASE.to_owned(),
        }
    }

    #[cfg(test)]
    pub fn with_base(mut self, base: &str) -> Self {
        self.base = base.to_owned();
        self
    }

    async fn call(&self, request: reqwest::RequestBuilder) -> Result<Value, String> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if status.is_success() && body["success"].as_bool() != Some(false) {
            return Ok(body["result"].clone());
        }
        let message = body["errors"]
            .as_array()
            .map(|errors| {
                errors
                    .iter()
                    .filter_map(|e| e["message"].as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| format!("HTTP {status}"));
        Err(match status.as_u16() {
            401 | 403 => format!("{message} (check the API token's permissions)"),
            _ => message,
        })
    }

    fn account_url(&self, path: &str) -> String {
        format!("{}/accounts/{}{path}", self.base, self.account_id)
    }

    /// The D1 database's ID, created if there is none with that name.
    pub async fn find_or_create_database(&self, name: &str) -> Result<String, String> {
        let found = self
            .call(
                self.http
                    .get(with_query(&self.account_url("/d1/database"), "name", name)?),
            )
            .await?;
        if let Some(db) = found
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["name"].as_str() == Some(name))
        {
            return db["uuid"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "D1 answered without an ID".into());
        }
        let created = self
            .call(
                self.http
                    .post(self.account_url("/d1/database"))
                    .json(&json!({ "name": name })),
            )
            .await?;
        created["uuid"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "D1 answered without an ID".into())
    }

    /// Uploads (or replaces) the Worker, bound to the D1 database as `DB`.
    pub async fn upload_worker(
        &self,
        name: &str,
        modules: Vec<super::worker::Module>,
        database_id: &str,
    ) -> Result<(), String> {
        let metadata = json!({
            "main_module": super::worker::MAIN,
            "compatibility_date": "2025-09-01",
            "bindings": [{ "type": "d1", "name": "DB", "id": database_id }],
        });
        let part = |data: Vec<u8>, mime: &str| {
            reqwest::multipart::Part::bytes(data)
                .mime_str(mime)
                .map_err(|e| e.to_string())
        };
        let mut form = reqwest::multipart::Form::new().part(
            "metadata",
            part(metadata.to_string().into_bytes(), "application/json")?,
        );
        for (file, code) in modules {
            let mime = match file.ends_with(".wasm") {
                true => "application/wasm",
                false => "application/javascript+module",
            };
            let code = part(code, mime)?.file_name(file);
            form = form.part(file, code);
        }
        self.call(
            self.http
                .put(self.account_url(&format!("/workers/scripts/{name}")))
                .multipart(form),
        )
        .await
        .map(|_| ())
    }

    /// Sets when Cloudflare runs the Worker by itself (UTC).
    pub async fn schedule_worker(&self, name: &str, crons: &[&str]) -> Result<(), String> {
        self.call(
            self.http
                .put(self.account_url(&format!("/workers/scripts/{name}/schedules")))
                .json(
                    &crons
                        .iter()
                        .map(|c| json!({ "cron": c }))
                        .collect::<Vec<_>>(),
                ),
        )
        .await
        .map(|_| ())
    }

    /// The zone (domain) the address belongs to: `a.b.example.com` is tried
    /// as `a.b.example.com`, `b.example.com`, `example.com`.
    pub async fn zone_for(&self, host: &str) -> Result<String, String> {
        let labels: Vec<&str> = host.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            let name = labels[i..].join(".");
            let zones = self
                .call(
                    self.http
                        .get(with_query(&format!("{}/zones", self.base), "name", &name)?),
                )
                .await?;
            if let Some(id) = zones
                .as_array()
                .and_then(|z| z.first())
                .and_then(|z| z["id"].as_str())
            {
                return Ok(id.to_owned());
            }
        }
        Err(format!(
            "no domain for {host} in this account (or the token can't read zones)"
        ))
    }

    /// Points the site's address at the Worker. Returns notes for the log.
    pub async fn route_site(
        &self,
        zone: &str,
        host: &str,
        script: &str,
    ) -> Result<Vec<String>, String> {
        let url = format!("{}/zones/{zone}/workers/routes", self.base);
        let existing: Vec<Route> = self
            .call(self.http.get(&url))
            .await?
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Route {
                id: r["id"].as_str().unwrap_or_default().to_owned(),
                pattern: r["pattern"].as_str().unwrap_or_default().to_owned(),
                script: r["script"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            })
            .collect();
        let mut notes = Vec::new();
        for change in plan_routes(&existing, host, script) {
            let body = |pattern: &str, script: &Option<String>| match script {
                Some(s) => json!({ "pattern": pattern, "script": s }),
                None => json!({ "pattern": pattern }),
            };
            match change {
                RouteChange::Create { pattern, script } => {
                    self.call(self.http.post(&url).json(&body(&pattern, &script)))
                        .await?;
                    notes.push(format!("Route {pattern} added."));
                }
                RouteChange::Update {
                    id,
                    pattern,
                    script,
                    was,
                } => {
                    self.call(
                        self.http
                            .put(format!("{url}/{id}"))
                            .json(&body(&pattern, &script)),
                    )
                    .await?;
                    let was = was.unwrap_or_else(|| "no Worker".into());
                    notes.push(format!("Route {pattern} changed (was: {was})."));
                }
            }
        }
        if notes.is_empty() {
            notes.push("Routes were set already.".into());
        }
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(id: &str, pattern: &str, script: Option<&str>) -> Route {
        Route {
            id: id.into(),
            pattern: pattern.into(),
            script: script.map(Into::into),
        }
    }

    #[test]
    fn routes_take_over_the_site_but_leave_other_workers() {
        let host = "stream.example.com";
        let existing = [
            // The simple "PC is off" Worker on the start page.
            route("1", "stream.example.com/", Some("offline-page")),
            route("2", "blog.example.com/*", Some("blog")),
            route("5", "stream.example.com/docs/*", Some("docs")),
        ];
        let plan = plan_routes(&existing, host, "only-phil");
        assert_eq!(
            plan,
            [
                RouteChange::Create {
                    pattern: "stream.example.com/*".into(),
                    script: Some("only-phil".into())
                },
                RouteChange::Create {
                    pattern: "stream.example.com/api/ws*".into(),
                    script: None
                },
                RouteChange::Update {
                    id: "1".into(),
                    pattern: "stream.example.com/".into(),
                    script: Some("only-phil".into()),
                    was: Some("offline-page".into())
                },
            ]
        );
        // Set up already: nothing to do.
        let done = [
            route("3", "stream.example.com/*", Some("only-phil")),
            route("4", "stream.example.com/api/ws*", None),
        ];
        assert!(plan_routes(&done, host, "only-phil").is_empty());
    }

    #[tokio::test]
    async fn setup_calls_against_a_fake_api() {
        use axum::Json;
        use axum::routing::{get, put};
        use std::sync::{Arc, Mutex};
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = |calls: &Arc<Mutex<Vec<String>>>, what: String| calls.lock().unwrap().push(what);
        let c = calls.clone();
        let c2 = calls.clone();
        let c3 = calls.clone();
        let c4 = calls.clone();
        let c5 = calls.clone();
        let app = axum::Router::new()
            .route(
                "/accounts/acc/d1/database",
                get(|| async { Json(json!({"success": true, "result": []})) }).post(
                    move |Json(body): Json<Value>| async move {
                        log(&c, format!("create db {}", body["name"]));
                        Json(json!({"success": true, "result": {"uuid": "db-1"}}))
                    },
                ),
            )
            .route(
                "/accounts/acc/workers/scripts/only-phil",
                put(move |body: axum::body::Bytes| async move {
                    let text = String::from_utf8_lossy(&body);
                    assert!(text.contains("\"id\":\"db-1\""), "D1 binding");
                    assert!(text.contains("application/javascript+module"));
                    assert!(text.contains("filename=\"build.js\""));
                    log(&c2, "upload".into());
                    Json(json!({"success": true, "result": {}}))
                }),
            )
            .route(
                "/accounts/acc/workers/scripts/only-phil/schedules",
                put(move |Json(body): Json<Value>| async move {
                    log(&c5, format!("schedule {body}"));
                    Json(json!({"success": true, "result": {}}))
                }),
            )
            .route(
                "/zones",
                get(|q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    let hit = q.get("name").map(String::as_str) == Some("example.com");
                    Json(json!({"success": true, "result": if hit { json!([{"id": "z1"}]) } else { json!([]) }}))
                }),
            )
            .route(
                "/zones/z1/workers/routes",
                get(|| async { Json(json!({"success": true, "result": []})) }).post(
                    move |Json(body): Json<Value>| async move {
                        log(&c3, format!("route {} {}", body["pattern"], body["script"]));
                        Json(json!({"success": true, "result": {}}))
                    },
                ),
            )
            .route(
                "/accounts/bad/d1/database",
                get(move || async move {
                    log(&c4, "bad".into());
                    (
                        axum::http::StatusCode::FORBIDDEN,
                        Json(json!({"success": false, "errors": [{"message": "Authentication error"}]})),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let api = Api::new("acc", "t").with_base(&base);
        assert_eq!(
            api.find_or_create_database("only-phil").await.unwrap(),
            "db-1"
        );
        api.upload_worker(
            "only-phil",
            vec![
                ("worker.js", "export default {}".into()),
                ("build.js", Vec::new()),
            ],
            "db-1",
        )
        .await
        .unwrap();
        api.schedule_worker("only-phil", &["0 3 * * *", "* * * * *"])
            .await
            .unwrap();
        let zone = api.zone_for("stream.example.com").await.unwrap();
        assert_eq!(zone, "z1");
        let notes = api
            .route_site(&zone, "stream.example.com", "only-phil")
            .await
            .unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "create db \"only-phil\"",
                "upload",
                "schedule [{\"cron\":\"0 3 * * *\"},{\"cron\":\"* * * * *\"}]",
                "route \"stream.example.com/*\" \"only-phil\"",
                "route \"stream.example.com/api/ws*\" null",
            ]
        );
        let err = Api::new("bad", "t")
            .with_base(&base)
            .find_or_create_database("x")
            .await
            .unwrap_err();
        assert!(err.contains("permissions"), "{err}");
    }
}
