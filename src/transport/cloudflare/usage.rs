//! The hard traffic limit for everything relayed through Cloudflare.
//!
//! Usage comes from Cloudflare's GraphQL Analytics API, never from local
//! measurement: the egress of the SFU (`callsUsageAdaptiveGroups`) and of
//! TURN (`callsTurnUsageAdaptiveGroups`) is added up. Both share the free
//! allowance. If usage can't be determined, relaying is refused ("fail
//! closed").

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, watch};

use crate::config::{CloudflareSettings, SettingsStore};
use crate::net::date::{Date, unix_now};

/// A check older than this isn't trusted for starting new relayed media.
pub const MAX_AGE: Duration = Duration::from_secs(10 * 60);
pub const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);

pub fn graphql_url() -> String {
    std::env::var("ONLY_PHIL_CF_API_URL")
        .unwrap_or_else(|_| "https://api.cloudflare.com/client/v4".to_owned())
        + "/graphql"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageState {
    /// Not checked yet.
    Unknown,
    /// Account ID or analytics token missing.
    NotConfigured,
    Ok,
    OverLimit,
    /// The API couldn't tell; relaying is refused.
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageStatus {
    pub state: UsageState,
    pub used_bytes: Option<u64>,
    pub limit_bytes: u64,
    /// First day of the current billing period (UTC).
    pub period_start: String,
    /// Unix seconds of the last successful or failed check.
    pub checked_at: Option<u64>,
    pub message: String,
    /// The datasets that were added up.
    pub datasets: Vec<String>,
}

impl Default for UsageStatus {
    fn default() -> Self {
        Self {
            state: UsageState::Unknown,
            used_bytes: None,
            limit_bytes: 0,
            period_start: String::new(),
            checked_at: None,
            message: "Not checked yet.".into(),
            datasets: Vec::new(),
        }
    }
}

pub fn limit_bytes(settings: &CloudflareSettings) -> u64 {
    (settings.monthly_limit_gb.max(0.0) * 1e9) as u64
}

/// The decision, separated for testing.
pub fn evaluate(used: u64, limit: u64) -> UsageState {
    if used >= limit {
        UsageState::OverLimit
    } else {
        UsageState::Ok
    }
}

/// The datasets whose egress counts toward Cloudflare's Realtime allowance.
/// The SFU one is undocumented ("Beta"); both were verified against a real
/// account (see docs/src/development/design.md). An API token sees only what its permissions
/// allow, so they are queried directly instead of discovered.
const DATASETS: [&str; 2] = ["callsUsageAdaptiveGroups", "callsTurnUsageAdaptiveGroups"];

pub struct Usage {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
    graphql: String,
    status: watch::Sender<UsageStatus>,
    /// Serializes checks; remembers when the last one finished.
    last_check: Mutex<Option<Instant>>,
}

impl Usage {
    pub fn new(settings: Arc<SettingsStore>, http: reqwest::Client) -> Arc<Self> {
        Self::with_url(settings, http, graphql_url())
    }

    pub fn with_url(
        settings: Arc<SettingsStore>,
        http: reqwest::Client,
        graphql: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            settings,
            http,
            graphql,
            status: watch::Sender::new(UsageStatus::default()),
            last_check: Mutex::new(None),
        })
    }

    /// The last check's result, with the limit and period taken from the
    /// current settings, so the control panel shows them before the first
    /// check and right after they were changed.
    pub fn status(&self) -> UsageStatus {
        let mut status = self.status.borrow().clone();
        let cf = self.settings.get().cloudflare;
        status.limit_bytes = limit_bytes(&cf);
        if status.period_start.is_empty() {
            status.period_start = Date::today()
                .billing_period_start(cf.billing_cycle_day)
                .to_string();
        }
        status
    }

    pub fn subscribe(&self) -> watch::Receiver<UsageStatus> {
        self.status.subscribe()
    }

    /// Whether relayed media may start now: checks again if the last check is
    /// too old. The error is a message for the viewer and the control panel.
    pub async fn ensure_allowed(&self) -> Result<(), String> {
        let fresh = self
            .last_check
            .lock()
            .await
            .is_some_and(|at| at.elapsed() < MAX_AGE);
        if !fresh {
            self.check().await;
        }
        let status = self.status();
        // The limit may have been lowered since the check.
        let limit = limit_bytes(&self.settings.get().cloudflare);
        match status.state {
            UsageState::Ok if status.used_bytes.unwrap_or(u64::MAX) < limit => Ok(()),
            UsageState::Ok | UsageState::OverLimit => Err(format!(
                "Phil's monthly Cloudflare traffic limit is used up ({:.2} GB of {:.0} GB since {}).",
                status.used_bytes.unwrap_or_default() as f64 / 1e9,
                limit as f64 / 1e9,
                status.period_start
            )),
            _ => Err(status.message),
        }
    }

    /// Asks Cloudflare for the usage of the current billing period.
    pub async fn check(&self) -> UsageStatus {
        let mut last_check = self.last_check.lock().await;
        let cf = self.settings.get().cloudflare;
        let limit = limit_bytes(&cf);
        let period_start = Date::today().billing_period_start(cf.billing_cycle_day);
        let mut status = UsageStatus {
            limit_bytes: limit,
            period_start: period_start.to_string(),
            checked_at: Some(unix_now()),
            ..UsageStatus::default()
        };
        if !cf.usage_configured() {
            status.state = UsageState::NotConfigured;
            status.message = "Enter your Cloudflare account ID and analytics token, so only-phil can enforce the traffic limit.".into();
        } else {
            match self.query(&cf, period_start).await {
                Ok((used, datasets)) => {
                    status.used_bytes = Some(used);
                    status.state = evaluate(used, limit);
                    status.datasets = datasets;
                    status.message = format!(
                        "{:.2} GB of {:.0} GB used since {period_start}",
                        used as f64 / 1e9,
                        limit as f64 / 1e9
                    );
                }
                Err(e) => {
                    status.state = UsageState::Error;
                    let hint = self.diagnose(&cf).await;
                    status.message = format!("Can't read your Cloudflare usage: {hint}({e:#})");
                }
            }
        }
        match status.state {
            UsageState::Ok => tracing::info!("Cloudflare usage: {}", status.message),
            _ => tracing::warn!("Cloudflare usage: {}", status.message),
        }
        *last_check = Some(Instant::now());
        self.status.send_replace(status.clone());
        status
    }

    async fn query(
        &self,
        cf: &CloudflareSettings,
        start: Date,
    ) -> anyhow::Result<(u64, Vec<String>)> {
        let api = Api {
            http: &self.http,
            url: &self.graphql,
            token: cf.analytics_token.as_deref().unwrap_or_default(),
        };
        let account = cf.account_id.trim();
        let today = Date::today();
        let mut total = 0u64;
        for field in DATASETS {
            total += query_dataset(&api, account, field, start, today).await?;
        }
        Ok((total, DATASETS.iter().map(|d| (*d).to_owned()).collect()))
    }

    /// After a failed query: is the token itself the problem, or only its
    /// permissions? Returns a sentence (ending in a space) or nothing.
    async fn diagnose(&self, cf: &CloudflareSettings) -> String {
        let token = cf.analytics_token.as_deref().unwrap_or_default();
        let base = self.graphql.trim_end_matches("/graphql");
        let account = cf.account_id.trim();
        // User tokens and account-owned tokens are verified at different URLs.
        let urls = [
            format!("{base}/user/tokens/verify"),
            format!("{base}/accounts/{account}/tokens/verify"),
        ];
        let mut rejected = false;
        for url in urls {
            let Ok(response) = self.http.get(&url).bearer_auth(token).send().await else {
                return String::new();
            };
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_default();
            if status.is_success() && body["result"]["status"] == "active" {
                return "the analytics token works, but it can't read this account's analytics. \
                        Give it the permission Account → Account Analytics → Read, select your \
                        account under Account Resources, and check the Account ID. "
                    .into();
            }
            rejected |= status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
                || body["result"]["status"].is_string();
        }
        if rejected {
            "Cloudflare doesn't accept the analytics token (wrong, expired or deleted). \
             Create a new one and paste it again. "
                .into()
        } else {
            String::new()
        }
    }
}

/// Who to ask: the HTTP client, the GraphQL endpoint and the API token.
struct Api<'a> {
    http: &'a reqwest::Client,
    url: &'a str,
    token: &'a str,
}

async fn graphql(api: &Api<'_>, query: &str, variables: Value) -> anyhow::Result<Value> {
    let response: Value = api
        .http
        .post(api.url)
        .bearer_auth(api.token)
        .json(&json!({ "query": query, "variables": variables }))
        .send()
        .await
        .context("request failed")?
        .json()
        .await
        .context("unexpected answer")?;
    if let Some(errors) = response.get("errors").and_then(Value::as_array)
        && !errors.is_empty()
    {
        let messages: Vec<_> = errors
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str))
            .collect();
        anyhow::bail!("{}", messages.join("; "));
    }
    response
        .get("data")
        .cloned()
        .filter(|d| !d.is_null())
        .context("no data in the answer (is the token allowed to read Account Analytics?)")
}

async fn query_dataset(
    api: &Api<'_>,
    account: &str,
    field: &str,
    start: Date,
    end: Date,
) -> anyhow::Result<u64> {
    // Values are inlined (not GraphQL variables) so the query doesn't depend
    // on the names of Cloudflare's scalar types. They're validated first.
    anyhow::ensure!(
        !account.is_empty() && account.chars().all(|c| c.is_ascii_alphanumeric()),
        "the account ID should only contain letters and digits"
    );
    let query = format!(
        "{{ viewer {{ accounts(filter: {{ accountTag: \"{account}\" }}) {{ {field}(limit: 10000, filter: {{ date_geq: \"{start}\", date_leq: \"{end}\" }}) {{ sum {{ egressBytes }} }} }} }} }}"
    );
    let data = graphql(api, &query, json!({}))
        .await
        .with_context(|| format!("reading {field}"))?;
    let accounts = data["viewer"]["accounts"]
        .as_array()
        .context("account not found (check the account ID)")?;
    anyhow::ensure!(
        !accounts.is_empty(),
        "account not found (check the account ID)"
    );
    Ok(sum_egress(&accounts[0][field]))
}

fn sum_egress(groups: &Value) -> u64 {
    groups
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g["sum"]["egressBytes"].as_f64())
        .map(|b| b as u64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the fake Cloudflare API answers for the analytics queries.
    #[derive(Clone, Copy)]
    enum Mode {
        /// Both datasets answer with usage.
        Ok,
        /// The SFU dataset doesn't exist (e.g. Cloudflare renamed it).
        NoSfu,
        /// The token is valid but may not read analytics.
        NoPermission,
        /// Cloudflare doesn't know the token at all.
        BadToken,
    }

    /// A fake Cloudflare API: GraphQL plus the two token-verify endpoints.
    async fn mock_api(mode: Mode) -> String {
        use axum::{Json, Router, http::StatusCode, routing::get, routing::post};
        let verify = move || async move {
            match mode {
                Mode::BadToken => (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"success": false, "errors": [{"message": "Invalid API Token"}]})),
                ),
                _ => (
                    StatusCode::OK,
                    Json(json!({"success": true, "result": {"status": "active"}})),
                ),
            }
        };
        let app = Router::new()
            .route("/user/tokens/verify", get(verify))
            .route("/accounts/{account}/tokens/verify", get(verify))
            .route(
                "/graphql",
                post(move |Json(body): Json<Value>| async move {
                    let query = body["query"].as_str().unwrap_or_default().to_owned();
                    let error = |m: &str| Json(json!({"data": null, "errors": [{"message": m}]}));
                    match mode {
                        Mode::BadToken => return error("authentication error"),
                        Mode::NoPermission => return error("not authorized for that account"),
                        _ => {}
                    }
                    if !query.contains("accountTag: \"abc123\"") {
                        return error("unknown account");
                    }
                    assert!(query.contains("date_geq: \"") && query.contains("date_leq: \""), "{query}");
                    let (field, bytes) = if query.contains("callsTurnUsageAdaptiveGroups") {
                        ("callsTurnUsageAdaptiveGroups", 1_000_000_000u64)
                    } else if matches!(mode, Mode::NoSfu) {
                        return error("unknown field \"callsUsageAdaptiveGroups\"");
                    } else {
                        ("callsUsageAdaptiveGroups", 2_000_000_000u64)
                    };
                    Json(json!({"data": {"viewer": {"accounts": [{field: [{"sum": {"egressBytes": bytes}}]}]}}}))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    fn settings(limit_gb: f64) -> Arc<SettingsStore> {
        let path = std::env::temp_dir().join(format!(
            "only-phil-usage-{}-{}/settings.toml",
            std::process::id(),
            rand::random::<u32>()
        ));
        let store = Arc::new(SettingsStore::load(&path).unwrap());
        store
            .update(|s| {
                s.cloudflare.account_id = "abc123".into();
                s.cloudflare.analytics_token = Some("token".into());
                s.cloudflare.monthly_limit_gb = limit_gb;
            })
            .unwrap();
        store
    }

    #[tokio::test]
    async fn usage_from_graphql() {
        let url = mock_api(Mode::Ok).await;
        let usage = Usage::with_url(settings(950.0), reqwest::Client::new(), url.clone());
        let status = usage.check().await;
        assert_eq!(status.state, UsageState::Ok, "{}", status.message);
        assert_eq!(status.used_bytes, Some(3_000_000_000));
        assert_eq!(status.datasets, DATASETS);
        assert!(usage.ensure_allowed().await.is_ok());

        // Over the limit: relaying is refused.
        let usage = Usage::with_url(settings(2.0), reqwest::Client::new(), url);
        assert_eq!(usage.check().await.state, UsageState::OverLimit);
        assert!(
            usage
                .ensure_allowed()
                .await
                .unwrap_err()
                .contains("used up")
        );
    }

    #[tokio::test]
    async fn usage_errors_explain_the_token_problem() {
        let check = |mode| async move {
            let usage = Usage::with_url(
                settings(950.0),
                reqwest::Client::new(),
                mock_api(mode).await,
            );
            let status = usage.check().await;
            assert_eq!(status.state, UsageState::Error, "{}", status.message);
            assert!(usage.ensure_allowed().await.is_err());
            status.message
        };
        let message = check(Mode::NoPermission).await;
        assert!(message.contains("Account Analytics → Read"), "{message}");
        assert!(message.contains("not authorized"), "{message}");
        let message = check(Mode::BadToken).await;
        assert!(
            message.contains("doesn't accept the analytics token"),
            "{message}"
        );
        // A missing dataset fails closed and says which one.
        let message = check(Mode::NoSfu).await;
        assert!(message.contains("callsUsageAdaptiveGroups"), "{message}");
    }

    #[tokio::test]
    async fn usage_fails_closed() {
        // Not configured at all.
        let store = settings(950.0);
        store
            .update(|s| s.cloudflare.analytics_token = None)
            .unwrap();
        let usage = Usage::with_url(
            store,
            reqwest::Client::new(),
            "http://127.0.0.1:9/graphql".into(),
        );
        assert_eq!(usage.check().await.state, UsageState::NotConfigured);
        assert!(usage.ensure_allowed().await.is_err());

        // API unreachable.
        let usage = Usage::with_url(
            settings(950.0),
            reqwest::Client::new(),
            "http://127.0.0.1:9/graphql".into(),
        );
        assert_eq!(usage.check().await.state, UsageState::Error);
        assert!(usage.ensure_allowed().await.is_err());
    }

    #[test]
    fn limit_decision() {
        let mut cf = CloudflareSettings::default();
        assert_eq!(limit_bytes(&cf), 950_000_000_000);
        cf.monthly_limit_gb = 0.0;
        assert_eq!(limit_bytes(&cf), 0);
        assert_eq!(evaluate(0, 0), UsageState::OverLimit);
        assert_eq!(evaluate(10, 11), UsageState::Ok);
        assert_eq!(evaluate(11, 11), UsageState::OverLimit);
    }

    #[test]
    fn sums() {
        let groups = json!([{"sum": {"egressBytes": 1000}}, {"sum": {"egressBytes": 2.5e9}}]);
        assert_eq!(sum_egress(&groups), 2_500_001_000);
        assert_eq!(sum_egress(&json!(null)), 0);
    }
}
