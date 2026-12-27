//! Encrypting and sending to the push services: from the PC, and from the
//! Worker, where Cloudflare's own encryption takes much less CPU time.

#[cfg(target_arch = "wasm32")]
pub use crate::host::{encrypt, pause, post, sign};
#[cfg(not(target_arch = "wasm32"))]
pub use pc::{encrypt, pause, post, sign};

#[cfg(not(target_arch = "wasm32"))]
mod pc {
    use std::sync::LazyLock;
    use std::time::Duration;

    pub use tokio::time::sleep as pause;

    use super::super::crypto::{self, Keys};

    pub async fn encrypt(text: &[u8], p256dh: &str, auth: &str) -> Option<Vec<u8>> {
        crypto::encrypt(text, p256dh, auth)
    }

    pub async fn sign(keys: &Keys, service: &str) -> Option<String> {
        keys.authorization(service, crate::net::date::unix_now())
    }

    /// Never follows redirects: the addresses come from browsers.
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .user_agent("only-phil")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .expect("HTTP client")
    });

    /// The answer's status.
    pub async fn post(
        endpoint: &str,
        authorization: &str,
        ttl: u64,
        body: &[u8],
    ) -> Result<u16, String> {
        let answer = HTTP
            .post(endpoint)
            .header("authorization", authorization)
            .header("content-encoding", "aes128gcm")
            .header("content-type", "application/octet-stream")
            .header("ttl", ttl)
            // Phones wake up for it.
            .header("urgency", "high")
            .body(body.to_vec())
            .send()
            .await;
        answer
            .map(|a| a.status().as_u16())
            .map_err(|e| e.without_url().to_string())
    }
}
