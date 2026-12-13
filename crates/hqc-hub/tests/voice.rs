//! Voice input (SPEC 0.318): `/api/voice` relays audio to a recognizer over the OpenAI Realtime
//! transcription protocol and its words back. The recognizer here is a fake WebSocket server.

mod common;

use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use common::*;
use futures_util::{SinkExt, StreamExt};
use hqc_hub::config::VoiceConfig;
use serde_json::{json, Value};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{
    tungstenite::{
        client::IntoClientRequest,
        handshake::server::{Request, Response},
        Message,
    },
    MaybeTlsStream, WebSocketStream,
};

const RATE: u32 = 16_000;

enum Seen {
    Msg(Value),
    Closed,
}

/// What a fake recognizer says first.
#[derive(Clone, Copy)]
enum Hello {
    /// OpenAI and servers that copy its naming: `session.created` with a `session` object.
    OpenAi,
    /// vLLM: `session.created` without one.
    Vllm,
}

/// A recognizer that accepts one connection: what it receives comes out of `next`, what is
/// given to `say` goes to the hub; the `Authorization` header of the handshake is in `auth`.
struct FakeAsr {
    url: String,
    seen: mpsc::UnboundedReceiver<Seen>,
    say: mpsc::UnboundedSender<Value>,
    auth: oneshot::Receiver<Option<String>>,
}

impl FakeAsr {
    async fn start() -> Self {
        Self::start_as(Hello::OpenAi).await
    }

    #[allow(clippy::result_large_err)]
    async fn start_as(hello: Hello) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "ws://{}/v1/realtime?intent=transcription",
            listener.local_addr().unwrap()
        );
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let (say, mut say_rx) = mpsc::unbounded_channel::<Value>();
        let (auth_tx, auth) = oneshot::channel();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws =
                tokio_tungstenite::accept_hdr_async(tcp, |req: &Request, resp: Response| {
                    let header = req
                        .headers()
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_string());
                    let _ = auth_tx.send(header);
                    Ok(resp)
                })
                .await
                .unwrap();
            let created = match hello {
                Hello::OpenAi => {
                    json!({"type": "session.created", "session": {"id": "s1", "type": "transcription"}})
                }
                Hello::Vllm => json!({"type": "session.created", "id": "sess-1", "created": 1}),
            };
            ws.send(Message::Text(created.to_string().into()))
                .await
                .unwrap();
            loop {
                tokio::select! {
                    m = ws.next() => match m {
                        Some(Ok(Message::Text(t))) => {
                            seen_tx.send(Seen::Msg(serde_json::from_str(&t).unwrap())).unwrap();
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            let _ = seen_tx.send(Seen::Closed);
                            return;
                        }
                        Some(Ok(_)) => {}
                    },
                    v = say_rx.recv() => match v {
                        // `null`: the recognizer goes away.
                        Some(Value::Null) | None => return,
                        Some(v) => ws.send(Message::Text(v.to_string().into())).await.unwrap(),
                    },
                }
            }
        });
        Self {
            url,
            seen,
            say,
            auth,
        }
    }

    async fn next(&mut self) -> Value {
        match tokio::time::timeout(WAIT, self.seen.recv()).await {
            Ok(Some(Seen::Msg(v))) => v,
            other => panic!(
                "expected a message from the hub, got closed or nothing: {}",
                other.is_ok()
            ),
        }
    }

    async fn closed(&mut self) {
        loop {
            match tokio::time::timeout(WAIT, self.seen.recv()).await {
                Ok(Some(Seen::Closed)) => return,
                Ok(Some(Seen::Msg(_))) => {}
                _ => panic!("the hub did not close the recognizer's connection"),
            }
        }
    }

    fn say(&self, v: Value) {
        self.say.send(v).unwrap();
    }

    /// The `Authorization` header the hub sent on the handshake, if any.
    async fn auth(&mut self) -> Option<String> {
        (&mut self.auth).await.unwrap()
    }
}

type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn voice_hub(url: &str) -> TestHub {
    voice_hub_with(url, None, None).await
}

async fn voice_hub_with(url: &str, model: Option<&str>, key: Option<&str>) -> TestHub {
    let (url, model, key) = (
        url.to_string(),
        model.map(str::to_string),
        key.map(str::to_string),
    );
    TestHub::start_config(move |c| {
        c.voice = Some(VoiceConfig {
            url,
            sample_rate: RATE,
            model,
            key,
        })
    })
    .await
}

async fn connect(hub: &TestHub) -> Result<Client, tokio_tungstenite::tungstenite::Error> {
    let mut req = format!("{}/api/voice", hub.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Origin", hub.base.parse().unwrap());
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
}

/// The next text frame other than `alive`; `None` when the socket closed.
async fn frame(ws: &mut Client) -> Option<Value> {
    loop {
        match tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["type"] != "alive" {
                    return Some(v);
                }
            }
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

fn append(pcm: &[u8]) -> Value {
    json!({"type": "input_audio_buffer.append", "audio": STANDARD.encode(pcm)})
}

/// `/api/me` shows voice input only when the hub has a recognizer, with its rate; the route is
/// `404` otherwise.
#[tokio::test]
async fn voice_input_is_offered_only_with_a_recognizer() {
    let hub = TestHub::start().await;
    let (_, me) = hub.get("/api/me").await;
    assert!(me.get("voice_input").is_none(), "{me}");
    let err = connect(&hub).await.expect_err("the route is off");
    assert!(err.to_string().contains("404"), "{err}");
    hub.finish().await;

    let hub = voice_hub("ws://127.0.0.1:1/").await;
    let (_, me) = hub.get("/api/me").await;
    assert_eq!(me["voice_input"], json!({"sample_rate": RATE}), "{me}");
    hub.finish().await;
}

/// OpenAI dialect: the audio arrives base64 and byte for byte, the words are relayed, and stop
/// commits and ends with `done` once the committed item is completed.
#[tokio::test]
async fn audio_goes_to_the_recognizer_and_words_come_back() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();

    // No model set: the session names none; manual commits: no turn detection.
    assert_eq!(
        asr.next().await,
        json!({"type": "session.update", "session": {"type": "transcription",
            "audio": {"input": {"format": {"type": "audio/pcm", "rate": RATE},
                "turn_detection": null}}}})
    );
    assert_eq!(asr.auth().await, None, "no key, no Authorization");

    let pcm1: Vec<u8> = (0..=255).collect();
    c.send(Message::Binary(pcm1.clone().into())).await.unwrap();
    assert_eq!(asr.next().await, append(&pcm1));
    asr.say(json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "i1", "delta": "hel"}));
    asr.say(json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "i1", "delta": "lo"}));
    asr.say(json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "i1", "transcript": "Hello."}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "i1", "text": "hel"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "i1", "text": "lo"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "i1", "text": "Hello."})
    );

    let pcm2 = vec![9u8, 8, 7, 6];
    c.send(Message::Binary(pcm2.clone().into())).await.unwrap();
    assert_eq!(asr.next().await, append(&pcm2));
    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    assert_eq!(
        asr.next().await,
        json!({"type": "input_audio_buffer.commit"})
    );
    // An item that is not the committed one does not end the exchange.
    asr.say(json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "i0", "transcript": "old"}));
    asr.say(json!({"type": "input_audio_buffer.committed", "item_id": "i2"}));
    asr.say(json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "i2", "delta": "wor"}));
    asr.say(json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "i2", "transcript": "World."}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "i0", "text": "old"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "i2", "text": "wor"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "i2", "text": "World."})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(
        frame(&mut c).await.is_none(),
        "the socket closes after done"
    );
    asr.closed().await;
    hub.finish().await;
}

/// vLLM dialect (a `session.created` without a `session`): `session.update` carries the model
/// at the top level, a `commit` without `final` follows it at once, then the audio, and `commit`
/// with `final` ends it; the items have no ids, a counter that advances after each
/// `transcription.done` numbers them, and a `done` after stop ends the exchange.
#[tokio::test]
async fn vllm_is_spoken_to_in_its_own_order() {
    let mut asr = FakeAsr::start_as(Hello::Vllm).await;
    let hub = voice_hub_with(&asr.url, Some("voxtral"), None).await;
    let mut c = connect(&hub).await.unwrap();
    assert_eq!(
        asr.next().await,
        json!({"type": "session.update", "model": "voxtral"})
    );
    assert_eq!(
        asr.next().await,
        json!({"type": "input_audio_buffer.commit"})
    );

    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    assert_eq!(asr.next().await, append(&[1, 2]));
    asr.say(json!({"type": "transcription.delta", "delta": "he"}));
    asr.say(json!({"type": "transcription.delta", "delta": "llo"}));
    asr.say(json!({"type": "transcription.done", "text": "hello", "usage": {}}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "0", "text": "he"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "0", "text": "llo"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "0", "text": "hello"})
    );

    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    assert_eq!(
        asr.next().await,
        json!({"type": "input_audio_buffer.commit", "final": true})
    );
    asr.say(json!({"type": "transcription.delta", "delta": "x"}));
    asr.say(json!({"type": "transcription.done", "text": "x y"}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "delta", "item": "1", "text": "x"})
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "1", "text": "x y"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(frame(&mut c).await.is_none());
    hub.finish().await;
}

/// Without a model vLLM gets a `session.update` without one (and answers with its own error,
/// which is the client's to read): the hub does not make up a name. vLLM's `error` is a string.
#[tokio::test]
async fn a_vllm_string_error_reaches_the_client() {
    let mut asr = FakeAsr::start_as(Hello::Vllm).await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    assert_eq!(asr.next().await, json!({"type": "session.update"}));
    asr.say(json!({"type": "error", "error": "Missing required field: model", "code": "invalid_request"}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "Missing required field: model"})
    );
    hub.finish().await;
}

/// The OpenAI shape with a model and a key: `transcription.model` in the session, the key as a
/// bearer token on the handshake and nowhere else.
#[tokio::test]
async fn the_model_and_the_key_go_where_the_recognizer_expects_them() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub_with(&asr.url, Some("gpt-live-transcribe"), Some("sk-secret-123")).await;
    let mut c = connect(&hub).await.unwrap();
    let update = asr.next().await;
    assert_eq!(
        update,
        json!({"type": "session.update", "session": {"type": "transcription",
            "audio": {"input": {"format": {"type": "audio/pcm", "rate": RATE},
                "transcription": {"model": "gpt-live-transcribe"},
                "turn_detection": null}}}})
    );
    assert_eq!(asr.auth().await.as_deref(), Some("Bearer sk-secret-123"));
    // Nothing the client is sent or can read carries the key.
    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    asr.next().await;
    asr.say(json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "i", "delta": "hi"}));
    let f = frame(&mut c).await.unwrap();
    assert!(!f.to_string().contains("sk-secret"), "{f}");
    let (_, me) = hub.get("/api/me").await;
    assert!(!me.to_string().contains("sk-secret"), "{me}");
    hub.finish().await;
}

/// A recognizer that refuses the handshake (a wrong key): the client is told it was refused, with
/// the status, and no log line of the hub has the key.
#[tokio::test]
async fn a_refused_key_is_not_in_the_error_or_the_log() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/realtime", listener.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let _ = tcp.read(&mut buf).await;
        let _ = tcp
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
            .await;
    });
    let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let sink = logs.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            // The hub's own lines. The handshake library logs its request at TRACE, headers
            // included: SPEC §20 says not to enable that.
            .with_env_filter(tracing_subscriber::EnvFilter::new("hqc_hub=trace"))
            .with_writer(move || Sink(sink.clone()))
            .finish(),
    );
    let hub = voice_hub_with(&url, Some("m"), Some("sk-secret-123")).await;
    let mut c = connect(&hub).await.unwrap();
    let f = frame(&mut c).await.unwrap();
    assert_eq!(
        f,
        json!({"type": "error", "message": "the speech recognizer refused the connection (HTTP 401)"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    hub.finish().await;
    let logged = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("the recognizer refused the connection"),
        "{logged}"
    );
    assert!(!logged.contains("sk-secret"), "{logged}");
}

/// An error as the recognizer's first event (the key was refused after the handshake): the
/// client gets its message and `done`.
#[tokio::test]
async fn an_error_instead_of_session_created_reaches_the_client() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let e = json!({"type": "error", "error": {"type": "invalid_request_error", "message": "bad key"}});
        ws.send(Message::Text(e.to_string().into())).await.unwrap();
        let _ = ws.next().await;
    });
    let hub = voice_hub(&url).await;
    let mut c = connect(&hub).await.unwrap();
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "bad key"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    hub.finish().await;
}

/// OpenAI reports a failed transcription of the committed item as its own event, not `error`:
/// the client gets its message at once, not `done` after the finish wait.
#[tokio::test]
async fn a_failed_transcription_reaches_the_client_at_once() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    asr.next().await;
    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    asr.next().await;
    asr.say(json!({"type": "input_audio_buffer.committed", "item_id": "i1"}));
    asr.say(
        json!({"type": "conversation.item.input_audio_transcription.failed", "item_id": "i1",
        "error": {"type": "server_error", "code": "x", "message": "audio too short"}}),
    );
    let t = std::time::Instant::now();
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "audio too short"})
    );
    assert!(
        t.elapsed() < Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    hub.finish().await;
}

/// An error answering `session.update` is the recognizer refusing it: the client reads it.
#[tokio::test]
async fn an_error_answering_session_update_reaches_the_client() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    asr.say(json!({"type": "error", "error": {"message": "unknown model"}}));
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "unknown model"})
    );
    hub.finish().await;
}

/// A recognizer error after audio goes to the client, and the client closing the socket closes
/// the recognizer's connection.
#[tokio::test]
async fn a_recognizer_error_reaches_the_client_and_a_closed_client_closes_the_recognizer() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![0, 0].into())).await.unwrap();
    asr.next().await;
    asr.say(
        json!({"type": "error", "error": {"type": "server_error", "message": "model crashed"}}),
    );
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "model crashed"})
    );
    c.close(None).await.unwrap();
    asr.closed().await;
    hub.finish().await;
}

/// The recognizer goes away before the client stopped: an error, then `done`.
#[tokio::test]
async fn a_recognizer_that_closes_before_stop_is_an_error_then_done() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![0, 0].into())).await.unwrap();
    asr.next().await;
    asr.say(Value::Null);
    let f = frame(&mut c).await.unwrap();
    assert_eq!(
        f,
        json!({"type": "error", "message": "the speech recognizer closed the connection"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(frame(&mut c).await.is_none());
    hub.finish().await;
}

/// After stop the hub waits for the last words, but not for ever: with no `completed`, an error
/// and `done` come when `voice_finish` is over.
#[tokio::test]
async fn done_comes_after_the_finish_wait_when_nothing_completes() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    asr.next().await;
    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    assert_eq!(
        asr.next().await,
        json!({"type": "input_audio_buffer.commit"})
    );
    let t = std::time::Instant::now();
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "the speech recognizer did not finish"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(
        t.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    assert!(frame(&mut c).await.is_none());
    asr.closed().await;
    hub.finish().await;
}

/// Every recognizer event after stop starts the finish wait again: deltas spaced under
/// `voice_finish` (400 ms) but longer in total, then the completed, all reach the client, with
/// `done` and no error.
#[tokio::test]
async fn a_recognizer_catching_up_after_stop_is_not_cut() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    asr.next().await;
    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    assert_eq!(
        asr.next().await,
        json!({"type": "input_audio_buffer.commit"})
    );
    let t = std::time::Instant::now();
    asr.say(json!({"type": "input_audio_buffer.committed", "item_id": "i1"}));
    for part in ["a", "b", "c", "d"] {
        tokio::time::sleep(Duration::from_millis(250)).await;
        asr.say(json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "i1", "delta": part}));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    asr.say(json!({"type": "conversation.item.input_audio_transcription.completed", "item_id": "i1", "transcript": "abcd"}));
    for part in ["a", "b", "c", "d"] {
        assert_eq!(
            frame(&mut c).await.unwrap(),
            json!({"type": "delta", "item": "i1", "text": part})
        );
    }
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "completed", "item": "i1", "text": "abcd"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(
        t.elapsed() >= Duration::from_millis(1_000),
        "{:?}",
        t.elapsed()
    );
    assert!(frame(&mut c).await.is_none());
    hub.finish().await;
}

/// While the dictation runs the hub sends `alive` every `voice_alive` (100 ms), before `stop`
/// and after it.
#[tokio::test]
async fn alive_frames_come_while_the_dictation_runs() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    // Each frame is read as it comes: the first `alive` is not at once, but a period after the
    // start.
    let t = std::time::Instant::now();
    for n in 0..2 {
        let msg = tokio::time::timeout(WAIT, c.next()).await.unwrap();
        let Some(Ok(Message::Text(text))) = msg else {
            panic!("expected an alive frame, got {msg:?}")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"type": "alive"})
        );
        if n == 0 {
            assert!(
                t.elapsed() >= Duration::from_millis(80),
                "{:?}",
                t.elapsed()
            );
        }
        // Audio keeps the dictation under `voice_idle` (400 ms).
        c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
        asr.next().await;
    }
    c.send(Message::Text(r#"{"type":"stop"}"#.into()))
        .await
        .unwrap();
    asr.next().await;
    let msg = tokio::time::timeout(WAIT, c.next()).await.unwrap();
    let Some(Ok(Message::Text(text))) = msg else {
        panic!("expected an alive frame after stop, got {msg:?}")
    };
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"type": "alive"})
    );
    hub.finish().await;
}

/// A client that stops sending without closing or stopping is taken as lost after `voice_idle`:
/// the socket closes with no `error` and no `done`, and the recognizer's connection is closed.
#[tokio::test]
async fn a_silent_client_is_cut() {
    let mut asr = FakeAsr::start().await;
    let hub = voice_hub(&asr.url).await;
    let mut c = connect(&hub).await.unwrap();
    asr.next().await;
    c.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    asr.next().await;
    let t = std::time::Instant::now();
    assert!(
        frame(&mut c).await.is_none(),
        "the socket closes with no error and no done"
    );
    assert!(
        t.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    asr.closed().await;
    hub.finish().await;
}

/// A recognizer that takes the connection and never answers the handshake: the client gets an
/// error and `done` when `voice_connect` is over.
#[tokio::test]
async fn a_recognizer_that_never_answers_is_an_error_then_done() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        // Hold the connections open, say nothing.
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    let hub = voice_hub(&url).await;
    let mut c = connect(&hub).await.unwrap();
    assert_eq!(
        frame(&mut c).await.unwrap(),
        json!({"type": "error", "message": "the speech recognizer did not answer"})
    );
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(frame(&mut c).await.is_none());
    hub.finish().await;
}

/// A recognizer that cannot be reached: the client gets an error, `done`, and the socket closes.
#[tokio::test]
async fn an_unreachable_recognizer_is_an_error_and_a_closed_socket() {
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}/", l.local_addr().unwrap())
    };
    let hub = voice_hub(&dead).await;
    let mut c = connect(&hub).await.unwrap();
    let f = frame(&mut c).await.unwrap();
    assert_eq!(f["type"], "error", "{f}");
    assert!(f["message"].as_str().is_some_and(|m| !m.is_empty()), "{f}");
    assert_eq!(frame(&mut c).await.unwrap(), json!({"type": "done"}));
    assert!(frame(&mut c).await.is_none());
    hub.finish().await;
}
