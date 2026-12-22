//! Cloudflare Realtime SFU HTTPS API ("Connection API") and TURN credentials.
//!
//! <https://developers.cloudflare.com/realtime/sfu/api/>

use std::time::Duration;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

pub const SFU_BASE: &str = "https://rtc.live.cloudflare.com/v1";

/// Base URL of the Realtime API; overridable for tests.
pub fn sfu_base() -> String {
    std::env::var("ONLY_PHIL_CF_SFU_URL").unwrap_or_else(|_| SFU_BASE.to_owned())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDescription {
    #[serde(rename = "type")]
    pub kind: String,
    pub sdp: String,
}

impl SessionDescription {
    pub fn offer(sdp: String) -> Self {
        Self {
            kind: "offer".into(),
            sdp,
        }
    }

    pub fn answer(sdp: String) -> Self {
        Self {
            kind: "answer".into(),
            sdp,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Simulcast {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_rid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_ordering: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rid_not_available: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackObject {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulcast: Option<Simulcast>,
    #[serde(default, skip_serializing)]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing)]
    pub error_description: Option<String>,
}

impl TrackObject {
    /// A track this session publishes, at transceiver `mid` of our offer.
    pub fn local(mid: String, track_name: String) -> Self {
        Self {
            location: Some("local".into()),
            mid: Some(mid),
            track_name: Some(track_name),
            ..Default::default()
        }
    }

    /// Another session's publication to receive.
    pub fn remote(session_id: String, track_name: String, preferred_rid: Option<&str>) -> Self {
        Self {
            location: Some("remote".into()),
            session_id: Some(session_id),
            track_name: Some(track_name),
            simulcast: preferred_rid.map(|rid| Simulcast {
                preferred_rid: Some(rid.into()),
                priority_ordering: Some("asciibetical".into()),
                rid_not_available: Some("asciibetical".into()),
            }),
            ..Default::default()
        }
    }

    pub fn error(&self) -> Option<String> {
        self.error_code.as_ref().map(|code| {
            format!(
                "{code}: {}",
                self.error_description.as_deref().unwrap_or_default()
            )
        })
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TracksRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_description: Option<SessionDescription>,
    pub tracks: Vec<TrackObject>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracksResponse {
    #[serde(default)]
    pub requires_immediate_renegotiation: bool,
    pub session_description: Option<SessionDescription>,
    #[serde(default)]
    pub tracks: Vec<TrackObject>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorBody {
    error_code: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSession {
    session_id: String,
}

/// An ICE server for the browser's RTCPeerConnection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// Cloudflare's public STUN server; enough for most networks.
pub fn default_ice_servers() -> Vec<IceServer> {
    vec![IceServer {
        urls: vec!["stun:stun.cloudflare.com:3478".into()],
        username: None,
        credential: None,
    }]
}

#[derive(Clone)]
pub struct SfuApi {
    http: reqwest::Client,
    base: String,
    app_id: String,
    secret: String,
}

impl SfuApi {
    pub fn new(http: reqwest::Client, app_id: &str, secret: &str) -> Self {
        Self::with_base(http, sfu_base(), app_id, secret)
    }

    pub fn with_base(http: reqwest::Client, base: String, app_id: &str, secret: &str) -> Self {
        Self {
            http,
            base,
            app_id: app_id.trim().to_owned(),
            secret: secret.to_owned(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/apps/{}{path}", self.base, self.app_id)
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        what: &str,
    ) -> anyhow::Result<T> {
        let response = request
            .bearer_auth(&self.secret)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .with_context(|| format!("Cloudflare Realtime: {what} failed"))?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .with_context(|| format!("Cloudflare Realtime: {what} failed"))?;
        if let Ok(err) = serde_json::from_slice::<ErrorBody>(&body)
            && let Some(code) = err.error_code
        {
            anyhow::bail!(
                "Cloudflare Realtime: {what} failed: {code}: {}",
                err.error_description.unwrap_or_default()
            );
        }
        if !status.is_success() {
            anyhow::bail!(
                "Cloudflare Realtime: {what} failed (HTTP {status}): {}",
                String::from_utf8_lossy(&body)
                    .chars()
                    .take(200)
                    .collect::<String>()
            );
        }
        let body = if body.is_empty() { &b"{}"[..] } else { &body };
        serde_json::from_slice(body)
            .with_context(|| format!("Cloudflare Realtime: unexpected answer to {what}"))
    }

    pub async fn new_session(&self) -> anyhow::Result<String> {
        let session: NewSession = self
            .call(
                self.http.post(self.url("/sessions/new")),
                "creating a session",
            )
            .await?;
        Ok(session.session_id)
    }

    pub async fn tracks_new(
        &self,
        session: &str,
        request: &TracksRequest,
    ) -> anyhow::Result<TracksResponse> {
        self.call(
            self.http
                .post(self.url(&format!("/sessions/{session}/tracks/new")))
                .json(request),
            "adding tracks",
        )
        .await
    }

    pub async fn renegotiate(&self, session: &str, answer: String) -> anyhow::Result<()> {
        let _: serde_json::Value = self
            .call(
                self.http
                    .put(self.url(&format!("/sessions/{session}/renegotiate")))
                    .json(&serde_json::json!({
                        "sessionDescription": SessionDescription::answer(answer)
                    })),
                "renegotiating",
            )
            .await?;
        Ok(())
    }

    /// Closes tracks. With an `offer` (our own new SDP) the close is
    /// negotiated and the SFU's answer is returned; without, it is forced.
    pub async fn tracks_close(
        &self,
        session: &str,
        mids: &[String],
        offer: Option<String>,
    ) -> anyhow::Result<TracksResponse> {
        let force = offer.is_none();
        let mut body = serde_json::json!({
            "tracks": mids.iter().map(|mid| serde_json::json!({ "mid": mid })).collect::<Vec<_>>(),
            "force": force,
        });
        if let Some(sdp) = offer {
            body["sessionDescription"] = serde_json::to_value(SessionDescription::offer(sdp))?;
        }
        self.call(
            self.http
                .put(self.url(&format!("/sessions/{session}/tracks/close")))
                .json(&body),
            "closing tracks",
        )
        .await
    }

    /// Picks the simulcast layer a receiving track gets.
    pub async fn select_layer(&self, session: &str, mid: &str, rid: &str) -> anyhow::Result<()> {
        let _: serde_json::Value = self
            .call(
                self.http
                    .put(self.url(&format!("/sessions/{session}/tracks/update")))
                    .json(&serde_json::json!({
                        "tracks": [{ "mid": mid, "simulcast": { "preferredRid": rid } }]
                    })),
                "switching quality",
            )
            .await?;
        Ok(())
    }
}

/// Short-lived TURN credentials for a browser.
pub async fn turn_ice_servers(
    http: &reqwest::Client,
    key_id: &str,
    api_token: &str,
) -> anyhow::Result<Vec<IceServer>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Response {
        ice_servers: Vec<IceServer>,
    }
    let url = format!(
        "{}/turn/keys/{}/credentials/generate-ice-servers",
        sfu_base(),
        key_id.trim()
    );
    let response: Response = http
        .post(url)
        .bearer_auth(api_token)
        .json(&serde_json::json!({ "ttl": 86_400 }))
        .send()
        .await
        .context("Cloudflare TURN: request failed")?
        .error_for_status()
        .context("Cloudflare TURN: credentials rejected")?
        .json()
        .await
        .context("Cloudflare TURN: unexpected answer")?;
    Ok(response.ice_servers)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::extract::{Path, State};
    use axum::http::HeaderMap;
    use axum::routing::{post, put};
    use axum::{Json, Router};
    use serde_json::{Value, json};

    use super::*;

    type Log = Arc<Mutex<Vec<(String, Option<String>, Value)>>>;

    /// A fake SFU API that records requests and answers like Cloudflare.
    async fn mock() -> (String, Log) {
        async fn record(log: &Log, what: String, headers: &HeaderMap, body: Value) {
            let auth = headers
                .get("authorization")
                .and_then(|h| h.to_str().ok())
                .map(str::to_owned);
            log.lock().unwrap().push((what, auth, body));
        }
        let log: Log = Arc::default();
        let app = Router::new()
            .route(
                "/apps/{app}/sessions/new",
                post(|State(log): State<Log>, Path(app): Path<String>, headers: HeaderMap| async move {
                    record(&log, format!("new {app}"), &headers, Value::Null).await;
                    Json(json!({ "sessionId": "sess1" }))
                }),
            )
            .route(
                "/apps/{app}/sessions/{session}/tracks/new",
                post(|State(log): State<Log>, Path((_, session)): Path<(String, String)>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    record(&log, format!("tracks/new {session}"), &headers, body.clone()).await;
                    if body.get("sessionDescription").is_some() {
                        Json(json!({ "requiresImmediateRenegotiation": false, "tracks": body["tracks"], "sessionDescription": { "type": "answer", "sdp": "v=0 answer" } }))
                    } else {
                        let tracks: Vec<Value> = body["tracks"].as_array().unwrap().iter().enumerate().map(|(i, t)| {
                            let mut t = t.clone();
                            t["mid"] = json!(i.to_string());
                            t
                        }).collect();
                        Json(json!({ "requiresImmediateRenegotiation": true, "tracks": tracks, "sessionDescription": { "type": "offer", "sdp": "v=0 offer" } }))
                    }
                }),
            )
            .route(
                "/apps/{app}/sessions/{session}/renegotiate",
                put(|State(log): State<Log>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    record(&log, "renegotiate".into(), &headers, body).await;
                    Json(json!({}))
                }),
            )
            .route(
                "/apps/{app}/sessions/{session}/tracks/close",
                put(|State(log): State<Log>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    record(&log, "close".into(), &headers, body).await;
                    Json(json!({ "requiresImmediateRenegotiation": false, "tracks": [] }))
                }),
            )
            .route(
                "/apps/{app}/sessions/{session}/tracks/update",
                put(|State(log): State<Log>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    record(&log, "update".into(), &headers, body).await;
                    Json(json!({ "errorCode": "track_not_found", "errorDescription": "no such mid" }))
                }),
            )
            .with_state(log.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, log)
    }

    #[tokio::test]
    async fn request_shapes() {
        let (base, log) = mock().await;
        let api = SfuApi::with_base(reqwest::Client::new(), base, " app1 ", "secret1");
        assert_eq!(api.new_session().await.unwrap(), "sess1");

        // Publishing: our offer plus local tracks.
        let answer = api
            .tracks_new(
                "sess1",
                &TracksRequest {
                    session_description: Some(SessionDescription::offer("v=0 offer".into())),
                    tracks: vec![TrackObject::local("0".into(), "s1-video".into())],
                },
            )
            .await
            .unwrap();
        assert_eq!(answer.session_description.unwrap().kind, "answer");

        // Subscribing: remote tracks with a simulcast preference, then our answer.
        let response = api
            .tracks_new(
                "sess2",
                &TracksRequest {
                    session_description: None,
                    tracks: vec![
                        TrackObject::remote("sess1".into(), "s1-video".into(), Some("l")),
                        TrackObject::remote("sess1".into(), "s1-audio".into(), None),
                    ],
                },
            )
            .await
            .unwrap();
        assert!(response.requires_immediate_renegotiation);
        assert_eq!(response.tracks[1].mid.as_deref(), Some("1"));
        api.renegotiate("sess2", "v=0 answer".into()).await.unwrap();
        api.tracks_close("sess2", &["0".into(), "1".into()], None)
            .await
            .unwrap();
        let err = api.select_layer("sess2", "0", "h").await.unwrap_err();
        assert!(format!("{err:#}").contains("track_not_found"), "{err:#}");

        let log = log.lock().unwrap();
        assert!(
            log.iter()
                .all(|(_, auth, _)| auth.as_deref() == Some("Bearer secret1"))
        );
        assert_eq!(log[0].0, "new app1");
        let publish = &log[1].2;
        assert_eq!(publish["sessionDescription"]["type"], "offer");
        assert_eq!(
            publish["tracks"][0],
            json!({ "location": "local", "mid": "0", "trackName": "s1-video" })
        );
        let subscribe = &log[2].2;
        assert!(subscribe.get("sessionDescription").is_none());
        assert_eq!(
            subscribe["tracks"][0],
            json!({ "location": "remote", "sessionId": "sess1", "trackName": "s1-video",
                    "simulcast": { "preferredRid": "l", "priorityOrdering": "asciibetical", "ridNotAvailable": "asciibetical" } })
        );
        assert!(subscribe["tracks"][1].get("simulcast").is_none());
        assert_eq!(
            log[3].2,
            json!({ "sessionDescription": { "type": "answer", "sdp": "v=0 answer" } })
        );
        assert_eq!(
            log[4].2,
            json!({ "tracks": [{ "mid": "0" }, { "mid": "1" }], "force": true })
        );
        assert_eq!(
            log[5].2,
            json!({ "tracks": [{ "mid": "0", "simulcast": { "preferredRid": "h" } }] })
        );
    }
}
