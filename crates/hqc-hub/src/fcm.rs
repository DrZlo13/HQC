//! Firebase Cloud Messaging to the Android app (SPEC §16), next to Web Push and APNs: the same
//! notices, sent with the FCM HTTP v1 API under a Google service account
//! (`HQC_FCM_CREDENTIALS*`). The app registers its registration token with `POST /api/push/fcm`
//! with its key for notices; a notice goes to every Android device of the user that is not
//! watching the session in the app, always sealed with that device's key, as a data message the
//! app opens and shows itself. Google sees only the sealed box.

use std::time::Duration;

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use tokio::{sync::Mutex, time::Instant};

use crate::{
    config::FcmConfig,
    push::{BoxFuture, PushError},
};

/// FCM refuses a data message over 4096 bytes; the sealed box leaves room for the rest.
pub const MAX_SEALED: usize = 3600;
/// Google's access token lives an hour; renew it well before.
const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
/// Google's OAuth token endpoint, also the assertion's `aud`. Fixed rather than read from the
/// credentials, so the key's assertion goes nowhere else.
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

pub trait FcmSender: Send + Sync {
    /// `data`: the message's data (string values only, as FCM takes them).
    fn send<'a>(
        &'a self,
        token: &'a str,
        collapse_key: &'a str,
        data: &'a Value,
    ) -> BoxFuture<'a, Result<(), PushError>>;
}

pub struct FcmClient {
    key: EncodingKey,
    client_email: String,
    send_url: String,
    http: reqwest::Client,
    token: Mutex<Option<(String, Instant)>>,
}

impl FcmClient {
    pub fn new(c: &FcmConfig) -> anyhow::Result<Self> {
        let key = EncodingKey::from_rsa_pem(c.private_key.as_bytes()).map_err(|e| {
            anyhow::anyhow!("the FCM service account's private_key is not an RSA key in PEM: {e}")
        })?;
        Ok(Self {
            key,
            client_email: c.client_email.clone(),
            send_url: format!(
                "https://fcm.googleapis.com/v1/projects/{}/messages:send",
                c.project_id
            ),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            token: Mutex::new(None),
        })
    }

    /// The signed assertion of the service account (RFC 7523), traded for an access token.
    fn assertion(&self) -> anyhow::Result<String> {
        let now = chrono::Utc::now().timestamp();
        let claims = json!({
            "iss": self.client_email,
            "scope": SCOPE,
            "aud": TOKEN_URI,
            "iat": now,
            "exp": now + 3600,
        });
        Ok(jsonwebtoken::encode(
            &Header::new(Algorithm::RS256),
            &claims,
            &self.key,
        )?)
    }

    async fn access_token(&self) -> anyhow::Result<String> {
        let mut t = self.token.lock().await;
        if let Some((tok, at)) = t.as_ref() {
            if at.elapsed() < TOKEN_LIFETIME {
                return Ok(tok.clone());
            }
        }
        let body = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
            self.assertion()?
        );
        let resp = self
            .http
            .post(TOKEN_URI)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_default();
        let Some(tok) = v["access_token"].as_str() else {
            anyhow::bail!(
                "Google's token endpoint answered {status} {}",
                v["error"].as_str().unwrap_or_default()
            );
        };
        *t = Some((tok.to_string(), Instant::now()));
        Ok(tok.to_string())
    }
}

impl FcmSender for FcmClient {
    fn send<'a>(
        &'a self,
        token: &'a str,
        collapse_key: &'a str,
        data: &'a Value,
    ) -> BoxFuture<'a, Result<(), PushError>> {
        Box::pin(async move {
            let other = |e: &dyn std::fmt::Display| PushError::Other(e.to_string());
            let bearer = self.access_token().await.map_err(|e| other(&e))?;
            let resp = self
                .http
                .post(&self.send_url)
                .bearer_auth(bearer)
                .json(&message(token, collapse_key, data))
                .send()
                .await
                .map_err(|e| other(&e))?;
            let status = resp.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(());
            }
            if status == 401 {
                // A revoked or expired access token: take a new one next time.
                *self.token.lock().await = None;
            }
            let v: Value = resp.json().await.unwrap_or_default();
            let code = error_code(&v);
            if gone(&code) {
                Err(PushError::Gone)
            } else {
                Err(PushError::Other(format!(
                    "FCM answered {status} {code} {}",
                    v["error"]["message"].as_str().unwrap_or_default()
                )))
            }
        })
    }
}

/// The FCM v1 message: data only, so the app opens the sealed notice and shows it itself; high
/// priority to wake the app, an hour to live, and one notice per tag kept while the phone is off.
fn message(token: &str, collapse_key: &str, data: &Value) -> Value {
    json!({
        "message": {
            "token": token,
            "data": data,
            "android": {
                "priority": "HIGH",
                "ttl": "3600s",
                "collapse_key": collapse_key,
            },
        }
    })
}

/// The FCM error code of a failed send (`UNREGISTERED`, `INVALID_ARGUMENT`, ...), from the
/// `google.firebase.fcm.v1.FcmError` detail, else the error's status.
fn error_code(v: &Value) -> String {
    v["error"]["details"]
        .as_array()
        .and_then(|d| d.iter().find_map(|x| x["errorCode"].as_str()))
        .or_else(|| v["error"]["status"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The registration token is no longer valid for this app: delete it. Only FCM's own error
/// code says so: a `404` alone also comes for a wrong or deleted project, which must not delete
/// every device it is sent to.
fn gone(code: &str) -> bool {
    matches!(code, "UNREGISTERED" | "SENDER_ID_MISMATCH")
}

/// A registration token as FCM hands it to the app.
pub fn valid_token(t: &str) -> bool {
    (32..=4096).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

/// The data of a notice to a device: the notice sealed with the device's key (`enc`), the
/// sealed tag the app replaces an older notice by (`tag`), and the format (`v`). `None` when the
/// key is not an AES-256 key or the notice does not fit even with no text.
pub fn data(web: &Value, key: &[u8], tag: &str) -> Option<Value> {
    let enc = crate::apns::sealed_notice(web, key, MAX_SEALED)?;
    Some(json!({ "enc": enc, "tag": tag, "v": "1" }))
}

pub fn from_config(
    c: &crate::config::Config,
) -> anyhow::Result<Option<std::sync::Arc<dyn FcmSender>>> {
    Ok(match &c.fcm {
        Some(f) => Some(std::sync::Arc::new(FcmClient::new(f)?)),
        None => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apns::NOTICE_KEY_LEN;

    #[test]
    fn tokens_and_errors() {
        assert!(valid_token(&format!("dK3x:APA91b{}", "Ab-_".repeat(30))));
        assert!(!valid_token("short"));
        assert!(!valid_token(&format!("{} {}", "a".repeat(40), "b")));
        assert!(gone("UNREGISTERED"));
        assert!(gone("SENDER_ID_MISMATCH"));
        // A 404 of a wrong or deleted project deletes nothing.
        assert!(!gone("NOT_FOUND"));
        assert!(!gone(""));
        assert!(!gone("INVALID_ARGUMENT"));
        assert!(!gone("UNAVAILABLE"));
        let v = json!({"error": {"code": 404, "status": "NOT_FOUND", "details": [
            {"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", "errorCode": "UNREGISTERED"}
        ]}});
        assert_eq!(error_code(&v), "UNREGISTERED");
        assert_eq!(
            error_code(&json!({"error": {"status": "INTERNAL"}})),
            "INTERNAL"
        );
    }

    #[test]
    fn a_notice_goes_sealed_and_fits() {
        use aes_gcm::aead::{Aead, KeyInit};
        use base64::Engine as _;
        let key = [3u8; NOTICE_KEY_LEN];
        let web = json!({
            "type": "clarify.request",
            "title": "secret-project · Question",
            "body": "y".repeat(10_000),
            "session_id": "session-secret-1",
            "tag": "t",
            "payload": {"payload": {"request_id": "request-secret-1"}},
        });
        let d = data(&web, &key, "sealed-tag").unwrap();
        let m = message("device-token", "sealed-tag", &d);
        let text = m.to_string();
        assert!(text.len() <= 4096);
        for leak in [
            "secret-project",
            "session-secret-1",
            "request-secret-1",
            "yyyy",
        ] {
            assert!(!text.contains(leak), "{leak} leaked");
        }
        assert_eq!(m["message"]["android"]["priority"], "HIGH");
        assert!(m["message"].get("notification").is_none());
        let boxed = base64::engine::general_purpose::STANDARD
            .decode(d["enc"].as_str().unwrap())
            .unwrap();
        let (nonce, ct) = boxed.split_at(12);
        let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).unwrap();
        let inner: Value =
            serde_json::from_slice(&cipher.decrypt(nonce.into(), ct).unwrap()).unwrap();
        assert_eq!(inner["title"], "secret-project · Question");
        assert_eq!(inner["session_id"], "session-secret-1");
        assert_eq!(inner["request_id"], "request-secret-1");
        assert_eq!(inner["category"], "QUESTION");
        assert!(data(&web, &[1u8; 16], "t").is_none());
        // A notice that does not fit even with no text is not sent at all.
        assert!(crate::apns::sealed_notice(&web, &key, 40).is_none());
        let short = crate::apns::sealed_notice(&web, &key, 400).unwrap();
        assert!(short.len() <= 400);
    }
}
