//! `/api/voice` (SPEC 0.318): voice input. The hub relays a client's audio to a speech
//! recognizer (`HQC_ASR_URL`) over a subset of the OpenAI Realtime transcription protocol and
//! relays its words back.
//!
//! Client -> hub: binary messages, PCM16 little-endian mono at `Me::voice_input.sample_rate`;
//! the text `{"type":"stop"}`, the speech has ended. Hub -> client, text JSON:
//! `{"type":"delta","item","text"}`, `{"type":"completed","item","text"}` (the whole text of
//! that item, replacing its deltas), `{"type":"alive"}` (every `Timing::voice_alive` while the
//! dictation runs, so a quiet recognizer is told from a lost connection), `{"type":"error",
//! "message"}` and `{"type":"done"}`, after which the socket closes.
//!
//! Bounds: a client that sends nothing for `Timing::voice_idle` before `stop` is taken as
//! lost: the hub closes both sockets without `error` or `done`, and the client, which takes a
//! close without `done` as a lost connection, opens a new one. After `stop` the hub waits
//! `Timing::voice_finish` for the recognizer, counted again from each of its events (a
//! recognizer catching up on a backlog is not cut); when it stays silent that long the client
//! gets `error` and `done`.
//!
//! Hub -> recognizer, in the recognizer's [`Dialect`] (OpenAI's or vLLM's, told by its first
//! event): `session.update`, one `input_audio_buffer.append` (base64) per client message,
//! `input_audio_buffer.commit` on stop; the two differ in the session's shape and in the
//! commits, see the enum.
//! Recognizer -> hub: `conversation.item.input_audio_transcription.delta` / `.completed` (OpenAI
//! and servers that copy its naming) or `transcription.delta` / `transcription.done` (vLLM, no
//! item id: a counter that advances after each `done` names the item),
//! `input_audio_buffer.committed`, `error` and
//! `conversation.item.input_audio_transcription.failed`.

use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    http::{header::AUTHORIZATION, HeaderValue},
    Message as Asr,
};

use crate::{
    app::AppState,
    auth::CurrentUser,
    config::{Timing, VoiceConfig},
    error::ApiError,
    security::MAX_WS_MESSAGE,
};

pub async fn handler(
    State(app): State<AppState>,
    _user: CurrentUser,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(voice) = app.config.voice.clone() else {
        return ApiError::NotFound.into_response();
    };
    // Origin was checked by `security::guard` (SPEC §20).
    ws.max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| run(voice, app.config.timing.clone(), socket))
}

/// What one recognizer event means for the client.
#[derive(Debug, PartialEq)]
enum Heard {
    Delta {
        item: String,
        text: String,
    },
    /// `named`: the event carried an item id (OpenAI naming); vLLM's `transcription.done` does not.
    Completed {
        item: String,
        text: String,
        named: bool,
    },
    /// `input_audio_buffer.committed`: the item the buffer became.
    Committed(String),
    Error(String),
    Other,
}

/// Reads the recognizer's events in both namings; the counter of the unnamed items lives here.
#[derive(Default)]
struct Hearing {
    unnamed: u64,
}

impl Hearing {
    fn hear(&mut self, ev: &Value) -> Heard {
        let s = |k: &str| ev.get(k).and_then(Value::as_str).map(str::to_string);
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "conversation.item.input_audio_transcription.delta" => match (s("item_id"), s("delta"))
            {
                (Some(item), Some(text)) => Heard::Delta { item, text },
                _ => Heard::Other,
            },
            "conversation.item.input_audio_transcription.completed" => {
                match (s("item_id"), s("transcript")) {
                    (Some(item), Some(text)) => Heard::Completed {
                        item,
                        text,
                        named: true,
                    },
                    _ => Heard::Other,
                }
            }
            "transcription.delta" => match s("delta") {
                Some(text) => Heard::Delta {
                    item: self.unnamed.to_string(),
                    text,
                },
                None => Heard::Other,
            },
            "transcription.done" => match s("text") {
                Some(text) => {
                    let item = self.unnamed.to_string();
                    self.unnamed += 1;
                    Heard::Completed {
                        item,
                        text,
                        named: false,
                    }
                }
                None => Heard::Other,
            },
            "input_audio_buffer.committed" => s("item_id").map_or(Heard::Other, Heard::Committed),
            // OpenAI reports a failed transcription of an item as this event, with an `error`
            // object, not as `error`.
            "error" | "conversation.item.input_audio_transcription.failed" => Heard::Error(
                ev.pointer("/error/message")
                    .and_then(Value::as_str)
                    // vLLM: `error` is the message itself.
                    .or_else(|| ev.get("error").and_then(Value::as_str))
                    .or_else(|| ev.get("message").and_then(Value::as_str))
                    .unwrap_or("the recognizer reported an error")
                    .to_string(),
            ),
            _ => Heard::Other,
        }
    }
}

fn to_client(v: Value) -> Message {
    Message::Text(v.to_string().into())
}

fn to_asr(v: Value) -> Asr {
    Asr::Text(v.to_string().into())
}

/// The two ways a recognizer is spoken to, told by its first event (SPEC 0.318).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dialect {
    /// OpenAI's Realtime transcription, and servers that copy its naming: the model
    /// goes in `session.update`'s `session`, the end of audio is a `commit`, which names the item.
    OpenAi,
    /// vLLM: `session.created` carries no `session`; the model goes at the top level of
    /// `session.update`, the generation starts at the first `commit`, and `commit` with `final`
    /// ends the audio.
    Vllm,
}

type AsrStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The dialect a first event shows: a `session.created` without a `session` object is vLLM's.
fn dialect_of(first: &Value) -> Dialect {
    let created = first.get("type").and_then(Value::as_str) == Some("session.created");
    if created && !first.get("session").is_some_and(Value::is_object) {
        Dialect::Vllm
    } else {
        Dialect::OpenAi
    }
}

/// Connects (with the key, if there is one) and waits for the recognizer's first event, which
/// tells its dialect. `Err` is what the client is told. Nothing here puts the key in a log line
/// or a message.
async fn open(voice: &VoiceConfig) -> Result<(AsrStream, Dialect), String> {
    let unreachable = |e: &dyn std::fmt::Display| {
        tracing::warn!(error = %e, "voice input: the recognizer is unreachable");
        "the speech recognizer is unreachable".to_string()
    };
    let mut req = voice
        .url
        .as_str()
        .into_client_request()
        .map_err(|e| unreachable(&e))?;
    if let Some(key) = &voice.key {
        let mut value = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "the speech recognizer key is not usable".to_string())?;
        value.set_sensitive(true);
        req.headers_mut().insert(AUTHORIZATION, value);
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|e| match e {
            // A refused handshake (a wrong key): its status has no key in it.
            tokio_tungstenite::tungstenite::Error::Http(resp) => {
                tracing::warn!(status = %resp.status(), "voice input: the recognizer refused the connection");
                format!(
                    "the speech recognizer refused the connection (HTTP {})",
                    resp.status().as_u16()
                )
            }
            e => unreachable(&e),
        })?;
    loop {
        match ws.next().await {
            Some(Ok(Asr::Text(t))) => {
                let first = serde_json::from_str::<Value>(&t).unwrap_or(Value::Null);
                if let Heard::Error(message) = Hearing::default().hear(&first) {
                    return Err(message);
                }
                return Ok((ws, dialect_of(&first)));
            }
            Some(Ok(Asr::Close(_))) | Some(Err(_)) | None => {
                return Err("the speech recognizer closed the connection".to_string());
            }
            Some(Ok(_)) => {}
        }
    }
}

async fn run(voice: VoiceConfig, timing: Timing, mut client: WebSocket) {
    let opened = match tokio::time::timeout(timing.voice_connect, open(&voice)).await {
        Ok(opened) => opened,
        Err(_) => {
            tracing::warn!("voice input: the recognizer did not answer");
            Err("the speech recognizer did not answer".to_string())
        }
    };
    let (asr, dialect) = match opened {
        Ok(opened) => opened,
        Err(message) => {
            let _ = client
                .send(to_client(json!({"type": "error", "message": message})))
                .await;
            let _ = client.send(to_client(json!({"type": "done"}))).await;
            let _ = client.close().await;
            return;
        }
    };
    let (mut asr_tx, mut asr_rx) = asr.split();
    let mut live = match dialect {
        Dialect::OpenAi => {
            let mut input = json!({
                "format": {"type": "audio/pcm", "rate": voice.sample_rate},
                // Manual commits: the hub ends the audio itself.
                "turn_detection": null,
            });
            if let Some(model) = &voice.model {
                input["transcription"] = json!({"model": model});
            }
            let update = json!({
                "type": "session.update",
                "session": {"type": "transcription", "audio": {"input": input}}
            });
            asr_tx.send(to_asr(update)).await.is_ok()
        }
        Dialect::Vllm => {
            let mut update = json!({"type": "session.update"});
            if let Some(model) = &voice.model {
                update["model"] = json!(model);
            }
            // vLLM starts generating at the first `commit` and then takes the audio live.
            asr_tx.send(to_asr(update)).await.is_ok()
                && asr_tx
                    .send(to_asr(json!({"type": "input_audio_buffer.commit"})))
                    .await
                    .is_ok()
        }
    };

    let mut hearing = Hearing::default();
    let mut stopped = false;
    let mut committed: Option<String> = None;
    // Until `stop`: the client's silence bound; after it: the wait for the recognizer's next
    // event.
    let mut deadline = tokio::time::Instant::now() + timing.voice_idle;
    // Whether the end of the exchange is the deadline, not anyone's close or error.
    let mut timed_out = false;
    let mut alive = tokio::time::interval_at(
        tokio::time::Instant::now() + timing.voice_alive,
        timing.voice_alive,
    );
    alive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while live {
        let wait = tokio::time::sleep_until(deadline);
        tokio::select! {
            msg = client.recv() => match msg {
                Some(Ok(Message::Binary(pcm))) if !stopped => {
                    deadline = tokio::time::Instant::now() + timing.voice_idle;
                    let append = json!({
                        "type": "input_audio_buffer.append",
                        "audio": STANDARD.encode(&pcm),
                    });
                    live = asr_tx.send(to_asr(append)).await.is_ok();
                }
                Some(Ok(Message::Text(t))) if !stopped => {
                    deadline = tokio::time::Instant::now() + timing.voice_idle;
                    let stop = serde_json::from_str::<Value>(&t)
                        .is_ok_and(|v| v.get("type").and_then(Value::as_str) == Some("stop"));
                    if stop {
                        stopped = true;
                        deadline = tokio::time::Instant::now() + timing.voice_finish;
                        let commit = match dialect {
                            Dialect::OpenAi => json!({"type": "input_audio_buffer.commit"}),
                            Dialect::Vllm => json!({"type": "input_audio_buffer.commit", "final": true}),
                        };
                        live = asr_tx.send(to_asr(commit)).await.is_ok();
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    // The client is gone: close the recognizer's connection too.
                    let _ = asr_tx.close().await;
                    return;
                }
                Some(Ok(_)) => {
                    if !stopped {
                        deadline = tokio::time::Instant::now() + timing.voice_idle;
                    }
                }
            },
            ev = asr_rx.next() => match ev {
                Some(Ok(Asr::Text(t))) => {
                    let Ok(ev) = serde_json::from_str::<Value>(&t) else { continue };
                    let heard = hearing.hear(&ev);
                    if stopped && matches!(heard, Heard::Delta { .. } | Heard::Completed { .. } | Heard::Committed(_)) {
                        deadline = tokio::time::Instant::now() + timing.voice_finish;
                    }
                    match heard {
                        Heard::Delta { item, text } => {
                            if client.send(to_client(json!({"type": "delta", "item": item, "text": text}))).await.is_err() {
                                break;
                            }
                        }
                        Heard::Completed { item, text, named } => {
                            let last = stopped && if named { committed.as_deref() == Some(&item) } else { true };
                            let sent = client.send(to_client(json!({"type": "completed", "item": item, "text": text}))).await;
                            if sent.is_err() || last {
                                break;
                            }
                        }
                        Heard::Committed(item) => committed = Some(item),
                        Heard::Error(message) => {
                            if client.send(to_client(json!({"type": "error", "message": message}))).await.is_err() {
                                break;
                            }
                        }
                        Heard::Other => {}
                    }
                }
                Some(Ok(Asr::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            _ = alive.tick() => {
                if client.send(to_client(json!({"type": "alive"}))).await.is_err() {
                    break;
                }
            }
            () = wait => {
                timed_out = true;
                break;
            }
        }
    }
    if timed_out && !stopped {
        // The client went quiet: a lost connection. No `done`, so that the client opens a new one.
        let _ = client.close().await;
        let _ = asr_tx.close().await;
        return;
    }
    if timed_out {
        let message = "the speech recognizer did not finish";
        let _ = client
            .send(to_client(json!({"type": "error", "message": message})))
            .await;
    } else if !stopped {
        // The recognizer failed or closed before the client stopped (nothing more will come).
        let message = "the speech recognizer closed the connection";
        let _ = client
            .send(to_client(json!({"type": "error", "message": message})))
            .await;
    }
    let _ = client.send(to_client(json!({"type": "done"}))).await;
    let _ = client.close().await;
    let _ = asr_tx.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_namings_are_heard() {
        let mut h = Hearing::default();
        assert_eq!(
            h.hear(&json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "a", "delta": "hi"})),
            Heard::Delta { item: "a".into(), text: "hi".into() }
        );
        assert_eq!(
            h.hear(&json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "a", "transcript": "hi there"})),
            Heard::Completed { item: "a".into(), text: "hi there".into(), named: true }
        );
        // vLLM: no item id, a counter that advances after each `done`.
        assert_eq!(
            h.hear(&json!({"type": "transcription.delta", "delta": "x"})),
            Heard::Delta {
                item: "0".into(),
                text: "x".into()
            }
        );
        assert_eq!(
            h.hear(&json!({"type": "transcription.done", "text": "x y"})),
            Heard::Completed {
                item: "0".into(),
                text: "x y".into(),
                named: false
            }
        );
        assert_eq!(
            h.hear(&json!({"type": "transcription.delta", "delta": "z"})),
            Heard::Delta {
                item: "1".into(),
                text: "z".into()
            }
        );
        assert_eq!(
            h.hear(&json!({"type": "error", "error": {"message": "boom"}})),
            Heard::Error("boom".into())
        );
        assert_eq!(
            h.hear(&json!({"type": "conversation.item.input_audio_transcription.failed", "item_id": "a", "error": {"message": "short"}})),
            Heard::Error("short".into())
        );
        assert_eq!(
            h.hear(&json!({"type": "conversation.item.input_audio_transcription.failed", "item_id": "a"})),
            Heard::Error("the recognizer reported an error".into())
        );
        // vLLM: `error` is the message.
        assert_eq!(
            h.hear(&json!({"type": "error", "error": "no model", "code": "x"})),
            Heard::Error("no model".into())
        );
        assert_eq!(h.hear(&json!({"type": "session.updated"})), Heard::Other);
        // The dialect is told by the first event.
        assert_eq!(
            dialect_of(&json!({"type": "session.created", "id": "s", "created": 1})),
            Dialect::Vllm
        );
        assert_eq!(
            dialect_of(&json!({"type": "session.created", "session": {"id": "s"}})),
            Dialect::OpenAi
        );
        assert_eq!(
            dialect_of(&json!({"type": "session.created", "session": null})),
            Dialect::Vllm
        );
        assert_eq!(
            dialect_of(&json!({"type": "something.else"})),
            Dialect::OpenAi
        );
    }
}
