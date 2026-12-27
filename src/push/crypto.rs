//! Web Push messages: encrypted for one browser (RFC 8291, `aes128gcm`) and
//! signed for its push service (VAPID, RFC 8292). The Worker does the same
//! with Web Crypto (`cloudflare/hosted/js/host.js`).

use aes_gcm::aead::{Aead as _, KeyInit as _};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point as _;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// Who runs this server, for the push services. They want an address here;
/// this one says nothing about Phil.
const CONTACT: &str = "mailto:noreply@example.com";
/// How long a signature is valid (at most 24 h).
const SIGNED_SECS: u64 = 12 * 3600;

pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

fn new_secret() -> SecretKey {
    loop {
        let bytes: [u8; 32] = rand::random();
        // Almost every number is a key.
        if let Ok(key) = SecretKey::from_slice(&bytes) {
            return key;
        }
    }
}

fn point(key: &PublicKey) -> Vec<u8> {
    key.to_sec1_point(false).as_bytes().to_vec()
}

/// This site's key pair (base64url). Browsers only take notifications signed
/// with the key they subscribed with, so it must never change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keys {
    private: String,
    pub public: String,
}

impl Keys {
    // Once per site: kept out of the code for sending, which the Worker
    // compiles on every start.
    #[inline(never)]
    pub fn new() -> Self {
        let secret = new_secret();
        Self {
            private: encode(&secret.to_bytes()),
            public: encode(&point(&secret.public_key())),
        }
    }

    /// The `Authorization` header for a push service (`https://host`).
    pub fn authorization(&self, service: &str, now: u64) -> Option<String> {
        let key = SigningKey::from_slice(&decode(&self.private)?).ok()?;
        let claims = serde_json::json!({
            "aud": service,
            "exp": now + SIGNED_SECS,
            "sub": CONTACT,
        });
        let signed = format!(
            "{}.{}",
            encode(br#"{"typ":"JWT","alg":"ES256"}"#),
            encode(claims.to_string().as_bytes())
        );
        let signature: Signature = key.sign(signed.as_bytes());
        Some(format!(
            "vapid t={signed}.{}, k={}",
            encode(&signature.to_bytes()),
            self.public
        ))
    }
}

/// Whether these are a browser's keys.
pub fn valid_keys(p256dh: &str, auth: &str) -> bool {
    let key = decode(p256dh).filter(|k| k.len() == 65 && PublicKey::from_sec1_bytes(k).is_ok());
    key.is_some() && decode(auth).is_some_and(|a| a.len() == 16)
}

/// Encrypts `text` for the browser with these keys.
pub fn encrypt(text: &[u8], p256dh: &str, auth: &str) -> Option<Vec<u8>> {
    encrypt_with(text, p256dh, auth, &new_secret(), &rand::random())
}

fn encrypt_with(
    text: &[u8],
    p256dh: &str,
    auth: &str,
    secret: &SecretKey,
    salt: &[u8; 16],
) -> Option<Vec<u8>> {
    let theirs = PublicKey::from_sec1_bytes(&decode(p256dh)?).ok()?;
    let ours = point(&secret.public_key());
    let shared = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), theirs.as_affine());
    let info = [b"WebPush: info\0".as_slice(), &point(&theirs), &ours].concat();
    let mut input = [0; 32];
    Hkdf::<Sha256>::new(Some(&decode(auth)?), shared.raw_secret_bytes())
        .expand(&info, &mut input)
        .ok()?;
    let keys = Hkdf::<Sha256>::new(Some(salt), &input);
    let (mut key, mut nonce) = ([0; 16], [0; 12]);
    keys.expand(b"Content-Encoding: aes128gcm\0", &mut key)
        .ok()?;
    keys.expand(b"Content-Encoding: nonce\0", &mut nonce).ok()?;
    // 2: the last (and only) record.
    let sealed = Aes128Gcm::new(&key.into())
        .encrypt(&Nonce::from(nonce), [text, &[2]].concat().as_slice())
        .ok()?;
    let record_size = 4096u32.to_be_bytes();
    Some([salt, &record_size[..], &[ours.len() as u8], &ours, &sealed].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier as _;

    /// The example of RFC 8291 (the Worker's tests check it too).
    #[test]
    fn encrypts_like_the_standard() {
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../../cloudflare/hosted/test-vectors.json"))
                .unwrap();
        let v = &all["push"]["encryption"];
        let get = |k: &str| v[k].as_str().unwrap();
        let secret = SecretKey::from_slice(&decode(get("sender_private")).unwrap()).unwrap();
        assert_eq!(encode(&point(&secret.public_key())), get("sender_public"));
        let salt = decode(get("salt")).unwrap().try_into().unwrap();
        assert!(valid_keys(get("p256dh"), get("auth")));
        let out = encrypt_with(
            get("text").as_bytes(),
            get("p256dh"),
            get("auth"),
            &secret,
            &salt,
        );
        assert_eq!(encode(&out.unwrap()), get("out"));
    }

    #[test]
    fn signs_for_the_push_service() {
        let keys = Keys::new();
        let header = keys.authorization("https://push.example", 1000).unwrap();
        let (token, key) = header
            .strip_prefix("vapid t=")
            .and_then(|h| h.split_once(", k="))
            .unwrap();
        assert_eq!(key, keys.public);
        let (signed, signature) = token.rsplit_once('.').unwrap();
        let signature = Signature::from_slice(&decode(signature).unwrap()).unwrap();
        VerifyingKey::from_sec1_bytes(&decode(key).unwrap())
            .unwrap()
            .verify(signed.as_bytes(), &signature)
            .unwrap();
        let claims = decode(signed.split_once('.').unwrap().1).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(claims["aud"], "https://push.example");
        assert_eq!(claims["exp"], 1000 + SIGNED_SECS);
    }

    #[test]
    fn refuses_bad_keys() {
        assert!(!valid_keys("", ""));
        assert!(!valid_keys(&encode(&[4; 65]), &encode(&[1; 16])));
        assert!(!valid_keys(&Keys::new().public, &encode(&[1; 15])));
        assert!(valid_keys(&Keys::new().public, &encode(&[1; 16])));
    }
}
