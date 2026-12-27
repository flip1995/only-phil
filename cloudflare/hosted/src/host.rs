//! What Cloudflare does for us, through `js/host.js`.

use std::time::Duration;

use wasm_bindgen::prelude::*;

#[wasm_bindgen(raw_module = "./host.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = batch)]
    async fn js_batch(d1: &JsValue, stmts: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = get)]
    async fn js_get(url: &str, limit: u32) -> Result<js_sys::Array, JsValue>;
    #[wasm_bindgen(catch, js_name = post)]
    async fn js_post(
        url: &str,
        authorization: &str,
        ttl: f64,
        body: &[u8],
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = pause)]
    async fn js_pause(ms: f64);

    #[wasm_bindgen(catch, js_name = encrypt)]
    async fn js_encrypt(text: &[u8], p256dh: &str, auth: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = sign)]
    async fn js_sign(keys: &str, service: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = pbkdf2)]
    async fn js_pbkdf2(password: &str, salt: &[u8], rounds: u32) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = verifyRsa)]
    async fn js_verify_rsa(
        n: &str,
        e: &str,
        signature: &[u8],
        signed: &str,
    ) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_name = keptAnswer)]
    async fn js_kept_answer(url: &str) -> JsValue;
    #[wasm_bindgen(js_name = keepAnswer)]
    async fn js_keep_answer(url: &str, body: &[u8], seconds: u32);
    #[wasm_bindgen(js_name = forgetAnswers)]
    async fn js_forget_answers(urls: Vec<String>);

    #[wasm_bindgen(js_name = crash)]
    fn js_crash(message: &str);

    /// A built-in file's MIME type.
    #[wasm_bindgen(js_name = fileType)]
    pub fn file_type(path: &str) -> Option<String>;
    /// A built-in file that is text.
    #[wasm_bindgen(js_name = fileText)]
    pub fn file_text(path: &str) -> Option<String>;
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = warn)]
    fn console_warn(text: &str);
}

fn message(e: JsValue) -> String {
    let error: Result<js_sys::Error, _> = e.dyn_into();
    error.map_or_else(|_| "unknown error".into(), |e| String::from(e.message()))
}

fn bytes(value: &JsValue) -> Vec<u8> {
    js_sys::Uint8Array::new(value).to_vec()
}

/// Runs statements (JSON) on D1; their rows, as JSON.
pub async fn batch(d1: &JsValue, stmts: &str) -> Result<String, String> {
    let rows = js_batch(d1, stmts).await.map_err(message)?;
    Ok(rows.as_string().unwrap_or_default())
}

pub struct Page {
    pub status: u16,
    /// Seconds (0: it doesn't say).
    pub retry_after: f64,
    /// Only for status 200; None: longer than the limit.
    pub body: Option<Vec<u8>>,
}

/// Asks another server; it has 10 seconds, and redirects aren't followed.
pub async fn get(url: &str, limit: u32) -> Result<Page, String> {
    let answer = js_get(url, limit).await.map_err(message)?;
    Ok(Page {
        status: answer.get(0).as_f64().unwrap_or(0.0) as u16,
        retry_after: answer.get(1).as_f64().unwrap_or(0.0),
        body: Some(answer.get(2))
            .filter(|b| !b.is_null())
            .map(|b| bytes(&b)),
    })
}

/// Sends an encrypted notification; the answer's status.
pub async fn post(url: &str, authorization: &str, ttl: u64, body: &[u8]) -> Result<u16, String> {
    let status = js_post(url, authorization, ttl as f64, body)
        .await
        .map_err(message)?;
    Ok(status.as_f64().unwrap_or(0.0) as u16)
}

pub async fn pause(time: Duration) {
    js_pause(time.as_millis() as f64).await;
}

pub async fn encrypt(text: &[u8], p256dh: &str, auth: &str) -> Option<Vec<u8>> {
    let body = js_encrypt(text, p256dh, auth).await.ok()?;
    Some(bytes(&body))
}

pub async fn sign(keys: &crate::push::crypto::Keys, service: &str) -> Option<String> {
    let keys = serde_json::to_string(keys).ok()?;
    js_sign(&keys, service).await.ok()?.as_string()
}

pub async fn pbkdf2(password: &str, salt: &[u8], rounds: u32) -> Result<Vec<u8>, String> {
    let hash = js_pbkdf2(password, salt, rounds).await.map_err(message)?;
    Ok(bytes(&hash))
}

/// Checks an RS256 signature with the public key `n`, `e` (base64url).
pub async fn verify_rsa(n: &str, e: &str, signature: &[u8], signed: &str) -> bool {
    let result = js_verify_rsa(n, e, signature, signed).await;
    result.is_ok_and(|valid| valid.is_truthy())
}

/// Answers kept in Cloudflare's cache for a while.
pub async fn kept_answer(url: &str) -> Option<Vec<u8>> {
    let kept = js_kept_answer(url).await;
    (!kept.is_undefined()).then(|| bytes(&kept))
}

pub async fn keep_answer(url: &str, body: &[u8], seconds: u32) {
    js_keep_answer(url, body, seconds).await;
}

pub async fn forget_answers(urls: Vec<String>) {
    js_forget_answers(urls).await;
}

/// Shows warnings, errors and crashes in the Worker's log.
pub fn log_problems() {
    std::panic::set_hook(Box::new(|info| js_crash(&info.to_string())));
    let _ = tracing::subscriber::set_global_default(Log);
}

struct Log;

impl tracing::Subscriber for Log {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn event(&self, event: &tracing::Event<'_>) {
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut text = Text(String::new());
        event.record(&mut text);
        console_warn(&text.0);
    }

    // No spans.
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}
