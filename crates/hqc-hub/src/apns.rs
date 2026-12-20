//! Apple push to the native client (SPEC §16), next to Web Push: the same notices, sent
//! over APNs with a token-based key (`HQC_APNS_*`). The app registers its device token with
//! `POST /api/push/apns` with its key for notices; a notice goes to every device of the user
//! that is not watching the session, as a Web Push does, always sealed with that device's key.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use hmac::{Hmac, Mac};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::{
    config::ApnsConfig,
    push::{BoxFuture, PushError},
};

/// APNs refuses a payload over this many bytes.
pub const MAX_PAYLOAD: usize = 4096;
/// A provider token lives an hour; renew it well before (Apple refuses one renewed more often
/// than every 20 minutes).
const TOKEN_LIFETIME: Duration = Duration::from_secs(45 * 60);

pub trait ApnsSender: Send + Sync {
    /// `sandbox`: the device runs a development build (APNs' sandbox host).
    fn send<'a>(
        &'a self,
        device_token: &'a str,
        sandbox: bool,
        collapse_id: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<(), PushError>>;
}

pub struct ApnsClient {
    key: EncodingKey,
    key_id: String,
    team_id: String,
    topic: String,
    http: reqwest::Client,
    token: Mutex<Option<(String, Instant)>>,
}

impl ApnsClient {
    pub fn new(c: &ApnsConfig) -> anyhow::Result<Self> {
        let key = EncodingKey::from_ec_pem(c.key_pem.trim().as_bytes())
            .map_err(|e| anyhow::anyhow!("HQC_APNS_KEY is not an EC P-256 key in PEM: {e}"))?;
        let client = Self {
            key,
            key_id: c.key_id.trim().to_string(),
            team_id: c.team_id.trim().to_string(),
            topic: c.topic.trim().to_string(),
            http: reqwest::Client::builder()
                .http2_prior_knowledge()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            token: Mutex::new(None),
        };
        // Fail at start, not on the first notice, when the key cannot sign.
        client.provider_token()?;
        Ok(client)
    }

    fn provider_token(&self) -> anyhow::Result<String> {
        let mut t = self.token.lock().unwrap();
        if let Some((tok, at)) = t.as_ref() {
            if at.elapsed() < TOKEN_LIFETIME {
                return Ok(tok.clone());
            }
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        let claims = json!({ "iss": self.team_id, "iat": chrono::Utc::now().timestamp() });
        let tok = jsonwebtoken::encode(&header, &claims, &self.key)?;
        *t = Some((tok.clone(), Instant::now()));
        Ok(tok)
    }
}

impl ApnsSender for ApnsClient {
    fn send<'a>(
        &'a self,
        device_token: &'a str,
        sandbox: bool,
        collapse_id: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<(), PushError>> {
        Box::pin(async move {
            let other = |e: &dyn std::fmt::Display| PushError::Other(e.to_string());
            let jwt = self.provider_token().map_err(|e| other(&e))?;
            let host = if sandbox {
                "api.sandbox.push.apple.com"
            } else {
                "api.push.apple.com"
            };
            let resp = self
                .http
                .post(format!("https://{host}/3/device/{device_token}"))
                .header("authorization", format!("bearer {jwt}"))
                .header("apns-topic", &self.topic)
                .header("apns-push-type", "alert")
                .header("apns-priority", "10")
                .header(
                    "apns-expiration",
                    (chrono::Utc::now().timestamp() + 3600).to_string(),
                )
                .header("apns-collapse-id", collapse_id)
                .body(payload.to_vec())
                .send()
                .await
                // The URL carries the device token: keep it out of the logs.
                .map_err(|e| other(&e.without_url()))?;
            let status = resp.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(());
            }
            let reason = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v["reason"].as_str().map(str::to_string))
                .unwrap_or_default();
            if gone(status, &reason) {
                Err(PushError::Gone)
            } else {
                Err(PushError::Other(format!("APNs answered {status} {reason}")))
            }
        })
    }
}

/// The device token is no longer valid for this app: delete it.
fn gone(status: u16, reason: &str) -> bool {
    status == 410
        || matches!(
            reason,
            "BadDeviceToken" | "Unregistered" | "DeviceTokenNotForTopic"
        )
}

/// A device token as APNs hands it to the app: hex, 32 bytes today, longer allowed.
pub fn valid_device_token(t: &str) -> bool {
    (64..=200).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `apns-collapse-id` takes at most 64 bytes; the collapse id another hub gives the relay may be
/// longer.
pub fn collapse_id(tag: &str) -> String {
    if tag.len() <= 64 {
        tag.to_string()
    } else {
        Sha256::digest(tag.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// `apns-collapse-id` of a notice (SPEC 0.301): the tag (the session's id, the event or the
/// request) under an HMAC with the device's notice key, in hex (64 bytes), so
/// Apple and a relay cannot read it, while the same tag still collapses on the device.
pub fn sealed_collapse_id(key: &[u8], tag: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(tag.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The length of a device's notice key: AES-256 (SPEC 0.301).
pub const NOTICE_KEY_LEN: usize = 32;

/// The APNs payload of a notice built from the Web Push message ([`crate::push::message`]),
/// sealed with the device's key, AES-256-GCM (SPEC 0.305): inside, the title and text, a
/// category the app hangs its actions on, and what the app needs to open the session or answer
/// a request from the notification (`session_id`, `open_session_id`, `type`, `request_id` and,
/// for an approval, its options). Apple, and a relay, see only a generic alert with
/// `mutable-content`: the app's notification extension opens it on the device. A notice is
/// never sent in the clear: `None` when `key` is not an AES-256 key.
pub fn payload(web: &Value, key: &[u8]) -> Option<Vec<u8>> {
    use aes_gcm::aead::KeyInit;
    // Takes exactly a 32-byte key (`NOTICE_KEY_LEN`), anything else is refused here.
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    Some(sealed(web, &cipher))
}

/// What a notice says, apart from how it is sent.
struct Notice<'a> {
    kind: &'a str,
    category: &'static str,
    request_id: Option<&'a str>,
    options: Vec<Value>,
}

fn notice(web: &Value) -> Notice<'_> {
    let kind = web["type"].as_str().unwrap_or_default();
    let event = &web["payload"];
    // The hub's card of an `hqc_api` call (SPEC 0.314; `api` is the hub's own, stripped from a
    // worker's request): its body is not on the notice, so the notice has no buttons and a tap
    // opens the session.
    let hub_api = kind == "approval.request"
        && event["payload"]["tool"] == hqc_proto::mcp::API
        && event["payload"]["api"].is_object();
    let category = match kind {
        _ if hub_api => "MESSAGE",
        "approval.request" => "APPROVAL",
        "clarify.request" => "QUESTION",
        _ => "MESSAGE",
    };
    let options: Vec<Value> = if kind == "approval.request" && !hub_api {
        event["payload"]["options"]
            .as_array()
            .map(|a| {
                a.iter()
                    .take(6)
                    .map(|o| {
                        json!({
                            "id": o["id"],
                            "canonical": o["canonical"],
                            "label": crate::push::clip(o["label"].as_str().unwrap_or_default(), 40),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Notice {
        kind,
        category,
        request_id: event["payload"]["request_id"].as_str(),
        options,
    }
}

/// The fields the app reads off a notice, beside its alert.
fn fields(web: &Value, n: &Notice, m: &mut Value) {
    m["session_id"] = web["session_id"].clone();
    m["type"] = json!(n.kind);
    if !web["open_session_id"].is_null() {
        m["open_session_id"] = web["open_session_id"].clone();
    }
    if let Some(r) = n.request_id {
        m["request_id"] = json!(r);
    }
    if !n.options.is_empty() {
        m["options"] = json!(n.options);
    }
}

/// Builds with shorter and shorter text until the notice fits APNs' 4 KB.
fn fitting(build: impl Fn(usize) -> Vec<u8>) -> Vec<u8> {
    let mut body_len = 400;
    loop {
        let bytes = build(body_len);
        if bytes.len() <= MAX_PAYLOAD || body_len <= 20 {
            return bytes;
        }
        body_len /= 2;
    }
}

/// The generic alert of a sealed notice, shown as is only if the device cannot open it.
pub const SEALED_TITLE: &str = "hqc";
pub const SEALED_BODY: &str = "New notice. Open hqc to read it.";

fn sealed(web: &Value, cipher: &aes_gcm::Aes256Gcm) -> Vec<u8> {
    let n = notice(web);
    fitting(|body_len| {
        let Some(enc) = sealed_box(web, &n, cipher, body_len) else {
            return Vec::new();
        };
        // Everything the notice says is in `enc`; outside only what APNs needs to deliver it
        // and wake the extension.
        let m = json!({
            "aps": {
                "alert": { "title": SEALED_TITLE, "body": SEALED_BODY },
                "sound": "default",
                "mutable-content": 1,
            },
            "enc": enc,
            "v": 1,
        });
        serde_json::to_vec(&m).unwrap_or_default()
    })
}

/// What a notice says (title, text, category and the fields the app reads), sealed with the
/// device's key: base64 of the 12-byte nonce and the AES-256-GCM ciphertext.
fn sealed_box(
    web: &Value,
    n: &Notice,
    cipher: &aes_gcm::Aes256Gcm,
    body_len: usize,
) -> Option<String> {
    use aes_gcm::aead::{Aead, AeadCore, OsRng};
    use base64::Engine as _;
    let mut inner = json!({
        "title": crate::push::clip(web["title"].as_str().unwrap_or("hqc"), 80),
        "body": crate::push::clip(web["body"].as_str().unwrap_or_default(), body_len),
        "category": n.category,
    });
    fields(web, n, &mut inner);
    let nonce = aes_gcm::Aes256Gcm::generate_nonce(&mut OsRng);
    let ct = cipher
        .encrypt(&nonce, serde_json::to_vec(&inner).ok()?.as_slice())
        .ok()?;
    let mut boxed = nonce.to_vec();
    boxed.extend_from_slice(&ct);
    Some(base64::engine::general_purpose::STANDARD.encode(boxed))
}

/// A notice sealed with the device's key as [`payload`] seals it, for a push service other than
/// APNs (FCM, SPEC §16): only the sealed box, with the text shortened until the box is at most
/// `max` bytes, down to no text at all. `None` when `key` is not an AES-256 key or the box is
/// still over `max` with no text: a payload the push service would refuse is not sent.
pub fn sealed_notice(web: &Value, key: &[u8], max: usize) -> Option<String> {
    use aes_gcm::aead::KeyInit;
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    let n = notice(web);
    let mut body_len = 400;
    loop {
        let enc = sealed_box(web, &n, &cipher, body_len)?;
        if enc.len() <= max {
            return Some(enc);
        }
        if body_len == 0 {
            return None;
        }
        body_len /= 2;
    }
}

/// The hub's own key, else the relay it was given, else no Apple push.
pub fn from_config(c: &crate::config::Config) -> anyhow::Result<Option<Arc<dyn ApnsSender>>> {
    Ok(match (&c.apns, &c.apns_relay_url) {
        (Some(k), _) => Some(Arc::new(ApnsClient::new(k)?)),
        (None, Some(url)) => Some(Arc::new(RelayClient::new(url)?)),
        (None, None) => None,
    })
}

/// Apple push through another hub's relay (`HQC_APNS_RELAY_URL`, SPEC §16): for a hub without
/// an APNs key, so the published app gets notices from any hub.
pub struct RelayClient {
    url: String,
    http: reqwest::Client,
}

impl RelayClient {
    pub fn new(base: &str) -> anyhow::Result<Self> {
        Ok(Self {
            url: format!("{base}/worker/push/relay"),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }
}

impl ApnsSender for RelayClient {
    fn send<'a>(
        &'a self,
        device_token: &'a str,
        sandbox: bool,
        collapse_id: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<(), PushError>> {
        Box::pin(async move {
            let other = |e: &dyn std::fmt::Display| PushError::Other(e.to_string());
            let payload: Value = serde_json::from_slice(payload).map_err(|e| other(&e))?;
            let resp = self
                .http
                .post(&self.url)
                .json(&json!({
                    "token": device_token,
                    "sandbox": sandbox,
                    "collapse_id": collapse_id,
                    "payload": payload,
                }))
                .send()
                .await
                .map_err(|e| other(&e))?;
            let status = resp.status().as_u16();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            match (status, body["result"].as_str()) {
                (200, Some("sent")) => Ok(()),
                (200, Some("gone")) => Err(PushError::Gone),
                _ => Err(PushError::Other(format!("relay answered {status} {body}"))),
            }
        })
    }
}

/// Relayed notices a client address may send per minute.
pub const RELAY_PER_MIN: usize = 120;

#[derive(Debug, serde::Deserialize)]
pub struct RelayRequest {
    pub token: String,
    #[serde(default)]
    pub sandbox: bool,
    #[serde(default)]
    pub collapse_id: String,
    pub payload: Value,
}

/// `POST /worker/push/relay` (SPEC §16): another hub's notice, sent with this hub's APNs key.
/// Only with `HQC_APNS_RELAY=1`; outside Access as every `/worker/*`, limited per address. It
/// sends an alert only (an object with `aps.alert`), at most 4 KB, to a token in the form APNs
/// gives; `{result: "gone"}` tells the other hub to forget the device.
pub async fn relay(
    axum::extract::State(app): axum::extract::State<crate::app::AppState>,
    crate::security::ClientIp(ip): crate::security::ClientIp,
    axum::Json(b): axum::Json<RelayRequest>,
) -> crate::error::ApiResult<axum::Json<Value>> {
    use crate::error::ApiError;
    let Some(apns) = app.apns.clone().filter(|_| app.config.apns_relay_serve) else {
        return Err(ApiError::Invalid(
            "no_relay",
            "this hub does not relay Apple push".into(),
        ));
    };
    if !app.limiter.allow("apns_relay", &ip, RELAY_PER_MIN) {
        return Err(ApiError::TooManyRequests);
    }
    let token = b.token.trim().to_ascii_lowercase();
    if !valid_device_token(&token) {
        return Err(ApiError::BadRequest(
            "token must be an APNs device token in hex".into(),
        ));
    }
    if !b.payload["aps"]["alert"].is_object() {
        return Err(ApiError::BadRequest(
            "payload must be an alert notice".into(),
        ));
    }
    let bytes = serde_json::to_vec(&b.payload).unwrap_or_default();
    if bytes.len() > MAX_PAYLOAD {
        return Err(ApiError::BadRequest("payload over 4 KB".into()));
    }
    let collapse = collapse_id(&b.collapse_id);
    match apns.send(&token, b.sandbox, &collapse, &bytes).await {
        Ok(()) => Ok(axum::Json(json!({ "result": "sent" }))),
        Err(PushError::Gone) => Ok(axum::Json(json!({ "result": "gone" }))),
        Err(PushError::Other(e)) => {
            tracing::warn!(error = %e, "APNs relay");
            Err(ApiError::Internal(anyhow::anyhow!("APNs: {e}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_collapse_ids() {
        assert!(valid_device_token(&"ab".repeat(32)));
        assert!(!valid_device_token("abc"));
        assert!(!valid_device_token(&"zz".repeat(32)));
        assert_eq!(collapse_id("short"), "short");
        let long = "x".repeat(100);
        assert_eq!(collapse_id(&long).len(), 64);
        assert!(gone(410, ""));
        assert!(gone(400, "BadDeviceToken"));
        assert!(!gone(500, "InternalServerError"));
    }

    #[test]
    fn a_sealed_notice_hides_its_content_and_opens_with_the_key() {
        use aes_gcm::aead::{Aead, KeyInit};
        use base64::Engine as _;
        let key = [7u8; NOTICE_KEY_LEN];
        let web = json!({
            "type": "approval.request",
            "title": "secret-project · Allow Bash?",
            "body": "rm -rf build",
            "session_id": "session-secret-1",
            "tag": "t",
            "payload": {"payload": {"request_id": "request-secret-1", "options": [
                {"id": "o1", "canonical": "once", "label": "Allow once"},
            ]}},
        });
        let bytes = payload(&web, &key).unwrap();
        assert!(bytes.len() <= MAX_PAYLOAD);
        let text = String::from_utf8(bytes.clone()).unwrap();
        // Nothing of the notice is readable on the way.
        for leak in [
            "secret-project",
            "rm -rf",
            "request-secret-1",
            "session-secret-1",
            "Allow once",
            "APPROVAL",
        ] {
            assert!(!text.contains(leak), "{leak} leaked");
        }
        let p: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(p["aps"]["mutable-content"], 1);
        assert_eq!(p["aps"]["alert"]["body"], SEALED_BODY);
        let boxed = base64::engine::general_purpose::STANDARD
            .decode(p["enc"].as_str().unwrap())
            .unwrap();
        let (nonce, ct) = boxed.split_at(12);
        let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).unwrap();
        let inner = cipher.decrypt(nonce.into(), ct).unwrap();
        let inner: Value = serde_json::from_slice(&inner).unwrap();
        assert_eq!(inner["title"], "secret-project · Allow Bash?");
        assert_eq!(inner["request_id"], "request-secret-1");
        assert_eq!(inner["category"], "APPROVAL");
        assert_eq!(inner["options"][0]["id"], "o1");
        // A wrong key opens nothing.
        let other = aes_gcm::Aes256Gcm::new_from_slice(&[8u8; NOTICE_KEY_LEN]).unwrap();
        assert!(other.decrypt(nonce.into(), ct).is_err());
    }

    #[test]
    fn the_card_of_a_hub_api_call_has_no_buttons_on_the_notice() {
        let web = |api: Option<Value>| {
            let mut p = json!({"request_id": "r1", "tool": "hqc_api", "options": [
                {"id": "once", "canonical": "once", "label": "Run"},
                {"id": "deny", "canonical": "deny", "label": "Deny"},
            ]});
            if let Some(a) = api {
                p["api"] = a;
            }
            json!({"type": "approval.request", "title": "t", "body": "b", "session_id": "s",
                   "payload": {"payload": p}})
        };
        let hub = web(Some(
            json!({"method": "PATCH", "path": "/api/mcp/servers/x"}),
        ));
        let n = notice(&hub);
        assert_eq!(n.category, "MESSAGE");
        assert!(n.options.is_empty());
        // A worker's own request of that name, without the hub's `api`, keeps its buttons.
        let worker = web(None);
        let n = notice(&worker);
        assert_eq!(n.category, "APPROVAL");
        assert_eq!(n.options.len(), 2);
    }

    #[test]
    fn a_long_sealed_notice_still_fits() {
        let web = json!({"type": "agent.message", "title": "t", "body": "x".repeat(10_000), "session_id": "s"});
        assert!(payload(&web, &[1u8; NOTICE_KEY_LEN]).unwrap().len() <= MAX_PAYLOAD);
    }

    #[test]
    fn a_key_that_is_not_aes_256_gives_no_notice() {
        let web = json!({"type": "agent.message", "title": "t", "body": "b", "session_id": "s"});
        assert!(payload(&web, &[1u8; 16]).is_none());
        assert!(payload(&web, &[]).is_none());
    }
}
