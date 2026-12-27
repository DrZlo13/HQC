//! Regression: a worker frame with nested serde_json RawValue must not take the hub down.
//!
//! The hub enables serde_json's `raw_value` feature (crates/hqc-hub/Cargo.toml) and parses
//! every worker frame into a `serde_json::Value` first (worker_ws.rs, `handle_text`). Before
//! serde_json 1.0.157 (serde-rs/json#1383, #1384), a map keyed by the private RawValue token
//! was re-parsed with a fresh 128-deep recursion budget, so a frame nesting such maps recursed
//! into itself without bound and overflowed the thread's stack, aborting the whole process —
//! and with it every live session. An agent reaches this parse through the object fields of a
//! worker frame (`mcp.call` arguments, an event's live-card values), so a crafted one could do
//! it. serde_json 1.0.157 rejects a nested RawValue with an error instead, and the hub's
//! `handle_text` already turns that into an `invalid_frame` reply.
//!
//! The parse runs on a thread sized like a tokio worker (2 MiB) so the test guards the real
//! stack: without the fix the thread overflows and aborts the test process (the test fails);
//! with it the parse returns an error and the frame is simply rejected.

const RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";

/// A JSON string whose value under the RawValue token holds the next level, `layers` deep. The
/// 120 arrays at each level stay under serde_json's own 128-deep limit, so every level parses on
/// its own; the unbounded recursion the fix removes was only in the re-parse between levels.
fn nested_raw_value(layers: usize) -> String {
    let mut s = String::from("1");
    for _ in 0..layers {
        s = format!("{}{s}{}", "[".repeat(120), "]".repeat(120));
        let escaped = s.replace('\\', "\\u005c").replace('"', "\\u0022");
        s = format!("{{\"{RAW_VALUE_TOKEN}\":\"{escaped}\"}}");
    }
    s
}

#[test]
fn nested_raw_value_frame_is_rejected_not_fatal() {
    // A worker event frame carrying the payload where a tool call's arguments sit.
    let payload = nested_raw_value(200);
    let frame = format!(r#"{{"id":"x","type":"event","payload":{{"event":{payload}}}}}"#);
    let parsed_ok = std::thread::Builder::new()
        .name("frame-parse".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || serde_json::from_str::<serde_json::Value>(&frame).is_ok())
        .unwrap()
        .join()
        .expect("parsing a worker frame must not abort the process");
    assert!(
        !parsed_ok,
        "a frame with nested RawValue must be rejected, not parsed into a Value"
    );
}
