use super::script::*;
use super::*;
use serde_json::json;

fn lines(chunks: &[&[u8]]) -> Vec<Line> {
    let mut l = Lines::default();
    let mut out = Vec::new();
    for c in chunks {
        l.feed(c, &mut out);
    }
    l.finish(&mut out);
    out
}

fn text(s: &str) -> Line {
    Line::Text(s.as_bytes().to_vec())
}

#[test]
fn lines_are_cut_across_chunks() {
    assert_eq!(
        lines(&[b"{\"a\"", b":1}\n{\"b\":2}\n", b"{\"c\":3}"]),
        [text("{\"a\":1}"), text("{\"b\":2}"), text("{\"c\":3}")]
    );
    assert_eq!(lines(&[b"\n\n"]), [text(""), text("")]);
    assert_eq!(lines(&[b""]), []);
}

/// A line over the limit is reported once, kept nowhere, and the next line is read as usual
/// whether the long one ends in the same chunk or a later one.
#[test]
fn a_line_over_the_limit_is_skipped_to_its_end() {
    let long = vec![b'x'; MAX_LINE + 1];
    let exact = vec![b'y'; MAX_LINE];
    let mut one = long.clone();
    one.extend_from_slice(b"\nnext\n");
    assert_eq!(lines(&[&one]), [Line::TooLong, text("next")]);
    let mut l = Lines::default();
    let mut out = Vec::new();
    // No line break at all: `cat file >&3`. The worker holds nothing past the limit.
    for _ in 0..40 {
        l.feed(&vec![b'z'; 64 * 1024], &mut out);
        assert!(l.buf.len() <= MAX_LINE);
    }
    assert_eq!(out, [Line::TooLong], "reported once");
    assert!(l.buf.is_empty());
    l.feed(b"tail of it\nok\n", &mut out);
    assert_eq!(out, [Line::TooLong, text("ok")]);
    // A line of exactly the limit is a line.
    let mut e = exact.clone();
    e.push(b'\n');
    assert_eq!(lines(&[&e]), [Line::Text(exact)]);
    // A long line cut at the end of the stream is skipped, not delivered.
    assert_eq!(lines(&[&long]), [Line::TooLong]);
}

fn set(v: &mut Values, line: &str) -> Result<Vec<String>, Reject> {
    v.apply(line.as_bytes())
}

#[test]
fn values_are_set_and_deleted() {
    let mut v = Values::default();
    assert_eq!(set(&mut v, r#"{"set":{"a":1,"b":"x"}}"#).unwrap().len(), 2);
    assert_eq!(set(&mut v, r#"{"set":{"a":2}}"#).unwrap(), ["a"]);
    assert_eq!(v.get(), json!({"a": 2, "b": "x"}).as_object().unwrap());
    assert_eq!(set(&mut v, r#"{"set":{"b":null}}"#).unwrap(), ["b"]);
    assert_eq!(v.get(), json!({"a": 2}).as_object().unwrap());
    // `"a":2,`
    assert_eq!(v.total, 6);
}

#[test]
fn a_bad_line_changes_nothing() {
    let mut v = Values::default();
    set(&mut v, r#"{"set":{"a":1}}"#).unwrap();
    for bad in [
        "",
        "nope",
        "[1]",
        r#"{"a":1}"#,
        r#"{"set":3}"#,
        r#"{"set":[1]}"#,
        r#"{"set":{"a":1}"#,
    ] {
        assert_eq!(set(&mut v, bad), Err(Reject::Bad), "{bad:?}");
    }
    assert_eq!(v.get(), json!({"a": 1}).as_object().unwrap());
    assert_eq!(Reject::Bad.message(), "hqc: bad channel line");
}

/// The sizes are those of the JSON the frame is built from: an ESC is six bytes there, so a log
/// with colours reaches the limit earlier than its raw bytes say.
#[test]
fn the_limits_count_bytes_of_json() {
    let mut v = Values::default();
    let fits = "x".repeat(MAX_VALUE - 2);
    let line = serde_json::to_string(&json!({"set": {"a": fits}})).unwrap();
    assert!(set(&mut v, &line).is_ok(), "exactly the limit");
    let over = "x".repeat(MAX_VALUE - 1);
    let line = serde_json::to_string(&json!({"set": {"b": over}})).unwrap();
    assert_eq!(set(&mut v, &line), Err(Reject::ValueTooLarge));
    assert!(!v.get().contains_key("b"));
    assert_eq!(Reject::ValueTooLarge.message(), "hqc: value too large");

    // Raw bytes under the limit, JSON over it: 43 691 ESC characters are 262 146 bytes.
    let esc = "\u{1b}".repeat(MAX_VALUE / 6 + 1);
    assert!(esc.len() < MAX_VALUE);
    let line = serde_json::to_string(&json!({"set": {"c": esc}})).unwrap();
    assert_eq!(set(&mut v, &line), Err(Reject::ValueTooLarge));
}

#[test]
fn all_values_together_are_limited_and_a_replacement_frees_its_old_size() {
    let mut v = Values::default();
    // An entry is `"k":"xxx",`: the key, the colon, the value and the comma.
    let one = "x".repeat(MAX_VALUE - 32);
    for k in ["a", "b"] {
        let line = serde_json::to_string(&json!({"set": {k: one}})).unwrap();
        set(&mut v, &line).unwrap();
    }
    assert_eq!(v.total, 2 * (MAX_VALUE - 25));
    // A third makes more than 512 KiB.
    let line = serde_json::to_string(&json!({"set": {"c": "x".repeat(100)}})).unwrap();
    assert_eq!(set(&mut v, &line), Err(Reject::ValuesTooLarge));
    assert!(!v.get().contains_key("c"));
    assert_eq!(Reject::ValuesTooLarge.message(), "hqc: values too large");
    // Replacing a value counts what it replaces out.
    let line = serde_json::to_string(&json!({"set": {"a": "short"}})).unwrap();
    assert!(set(&mut v, &line).is_ok());
    let line = serde_json::to_string(&json!({"set": {"c": "x".repeat(100)}})).unwrap();
    assert!(set(&mut v, &line).is_ok());
    // A line that fails in its second key leaves its first alone.
    let line =
        serde_json::to_string(&json!({"set": {"d": 1, "e": "x".repeat(MAX_VALUE)}})).unwrap();
    assert_eq!(set(&mut v, &line), Err(Reject::ValueTooLarge));
    assert!(!v.get().contains_key("d"));
}

#[test]
fn the_tail_keeps_the_last_bytes_whole_characters_only() {
    let mut t = Tail::default();
    assert!(t.is_empty());
    t.push(b"one\n");
    t.push(b"two\n");
    assert_eq!(t.text(), "one\ntwo\n");
    let mut t = Tail::default();
    // The cut falls in the middle of a character: its second byte is left out.
    t.push("я".repeat(MAX_TAIL).as_bytes());
    t.push(b"z");
    let s = t.text();
    assert_eq!(s.len(), MAX_TAIL - 1);
    assert!(!s.contains('\u{fffd}') && s.ends_with("яz"), "{s:?}");
    let mut t = Tail::default();
    t.push(&vec![b'a'; MAX_TAIL + 10]);
    t.push(b"end");
    assert_eq!(t.text().len(), MAX_TAIL);
    assert!(t.text().ends_with("aend"));
}

#[test]
fn signals_are_named() {
    assert_eq!(signal_name(libc::SIGKILL), "SIGKILL");
    assert_eq!(signal_name(libc::SIGSEGV), "SIGSEGV");
    assert_eq!(signal_name(libc::SIGTERM), "SIGTERM");
    assert_eq!(signal_name(libc::SIGSYS), format!("SIG{}", libc::SIGSYS));
}

/// A card registered by hand: its channel to its task is the returned receiver.
fn card(cards: &Cards, acked: bool) -> (Uuid, Uuid, mpsc::UnboundedReceiver<Ctl>) {
    let (id, session) = (Uuid::now_v7(), Uuid::now_v7());
    let (ctl, rx) = mpsc::unbounded_channel();
    cards.lock().insert(
        id,
        Live {
            session_id: session,
            script_pid: None,
            ctl,
            start_event: Uuid::now_v7(),
            acked,
            values: Values::default(),
            tail: Tail::default(),
            dirty: BTreeSet::new(),
            full: false,
            tail_dirty: false,
            sent_at: None,
            task: None,
        },
    );
    (id, session, rx)
}

fn put(cards: &Cards, id: Uuid, line: &str) {
    cards.line(id, &Line::Text(line.as_bytes().to_vec()));
}

fn state(f: &WorkerFrame) -> (Uuid, Value, bool, Option<String>) {
    match f {
        WorkerFrame::Event { event } => match &event.kind {
            EventKind::CardState {
                card_id,
                values,
                full,
                error_tail,
            } => (
                *card_id,
                Value::Object(values.clone()),
                *full,
                error_tail.clone(),
            ),
            k => panic!("{k:?}"),
        },
        f => panic!("{f:?}"),
    }
}

/// At most five frames a second a card: what comes within 200 ms of a frame goes in the next,
/// each key at its last value, and the last value always goes.
#[test]
fn updates_go_at_most_five_times_a_second_the_last_value_of_each_key() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, true);
    let t0 = Instant::now();
    assert_eq!(cards.next_due(), None, "nothing to send");
    put(&cards, id, r#"{"set":{"a":1,"b":1}}"#);
    put(&cards, id, r#"{"set":{"a":2}}"#);
    assert!(cards.next_due().is_some());
    let f = cards.take_frames(t0);
    assert_eq!(f.len(), 1);
    assert_eq!(
        state(&f[0]),
        (id, json!({"a": 2, "b": 1}), false, None),
        "one frame for what came, the last value of a"
    );
    // Within 200 ms: held. The values are read when the frame is sent.
    put(&cards, id, r#"{"set":{"a":3}}"#);
    put(&cards, id, r#"{"set":{"b":null,"c":"x"}}"#);
    put(&cards, id, r#"{"set":{"a":4}}"#);
    assert!(cards
        .take_frames(t0 + Duration::from_millis(199))
        .is_empty());
    let due = cards.next_due().unwrap();
    assert_eq!(due, t0 + MIN_GAP);
    let f = cards.take_frames(due);
    assert_eq!(
        state(&f[0]),
        (id, json!({"a": 4, "b": null, "c": "x"}), false, None),
        "a deleted key is null, a key set three times is its last value"
    );
    assert!(cards.take_frames(due + Duration::from_secs(9)).is_empty());
    assert_eq!(cards.next_due(), None);
}

#[test]
fn nothing_goes_before_the_hub_acked_the_card_and_then_everything_goes() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, false);
    put(&cards, id, r#"{"set":{"a":1}}"#);
    assert_eq!(cards.next_due(), None);
    assert!(cards.take_frames(Instant::now()).is_empty());
    let start = cards.lock()[&id].start_event;
    cards.event_acked(Uuid::now_v7());
    assert_eq!(cards.next_due(), None, "another event is not the card's");
    cards.event_acked(start);
    put(&cards, id, r#"{"set":{"b":2}}"#);
    let f = cards.take_frames(Instant::now());
    assert_eq!(state(&f[0]), (id, json!({"a": 1, "b": 2}), true, None));
}

/// A script that moves a window of keys while no frame goes does not make the set of changed keys
/// grow without end: past what a whole frame is, the card is marked whole and the set is let go.
#[test]
fn the_changed_keys_do_not_grow_while_no_frame_goes() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, false);
    for n in 0..1000 {
        let old = if n >= 100 {
            format!(r#","line_{}":null"#, n - 100)
        } else {
            String::new()
        };
        put(&cards, id, &format!(r#"{{"set":{{"line_{n}":1{old}}}}}"#));
        let live = &cards.lock()[&id];
        assert!(
            live.dirty.len() <= live.values.get().len() + 64 + 2,
            "{} keys at line {n}",
            live.dirty.len()
        );
    }
    assert!(cards.lock()[&id].full);
    assert!(cards.lock()[&id].dirty.is_empty());
    let start = cards.lock()[&id].start_event;
    cards.event_acked(start);
    let f = cards.take_frames(Instant::now());
    let (_, values, full, _) = state(&f[0]);
    assert!(full);
    let want: serde_json::Map<String, Value> = (900..1000)
        .map(|n| (format!("line_{n}"), json!(1)))
        .collect();
    assert_eq!(values, Value::Object(want));
}

#[test]
fn a_resync_sends_every_card_whole_with_its_tail() {
    let cards = Cards::default();
    let (a, _s, _r) = card(&cards, true);
    let (b, _s2, _r2) = card(&cards, true);
    put(&cards, a, r#"{"set":{"x":1}}"#);
    cards.push_tail(a, b"oops\n");
    let t = Instant::now();
    assert_eq!(cards.take_frames(t).len(), 1, "b has nothing");
    cards.resync();
    let mut f: Vec<_> = cards.take_frames(t + MIN_GAP).iter().map(state).collect();
    f.sort_by_key(|s| s.0 != a);
    assert_eq!(f.len(), 2);
    assert_eq!(f[0], (a, json!({"x": 1}), true, Some("oops\n".into())));
    assert_eq!(f[1], (b, json!({}), true, None));
}

#[test]
fn the_error_tail_goes_when_it_changed() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, true);
    put(&cards, id, "{not json");
    let t = Instant::now();
    let f = cards.take_frames(t);
    assert_eq!(
        state(&f[0]),
        (id, json!({}), false, Some("hqc: bad channel line\n".into()))
    );
    put(&cards, id, r#"{"set":{"a":1}}"#);
    let f = cards.take_frames(t + MIN_GAP);
    assert_eq!(state(&f[0]).3, None, "unchanged tail is not repeated");
}

/// The keys are in the frame, so they count: tens of thousands of small keys are refused, and
/// what was set before stays.
#[test]
fn many_keys_are_refused_like_large_values() {
    let mut v = Values::default();
    set(&mut v, r#"{"set":{"keep":1}}"#).unwrap();
    let mut accepted = 0usize;
    let mut refused = None;
    for chunk in 0..200 {
        let set_obj: serde_json::Map<String, Value> = (0..1000)
            .map(|i| (format!("key-number-{chunk:04}-{i:06}-padding"), json!(1)))
            .collect();
        let line = serde_json::to_string(&json!({ "set": set_obj })).unwrap();
        match set(&mut v, &line) {
            Ok(k) => accepted += k.len(),
            Err(r) => {
                refused = Some(r);
                break;
            }
        }
    }
    assert_eq!(refused, Some(Reject::ValuesTooLarge));
    // The values alone are 1 byte each; 512 KiB of entries is a few thousand keys, not 200 000.
    assert!(accepted < 20_000, "{accepted} keys went in");
    // What the map serializes to is within the limit the worker holds the card to.
    let json_len = serde_json::to_vec(v.get()).unwrap().len();
    assert!(json_len <= MAX_VALUES, "{json_len}");
    assert!(v.get().contains_key("keep"));
}

#[test]
fn a_frame_over_the_limit_is_not_sent_and_the_tail_says_so() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, true);
    {
        let mut map = cards.lock();
        let l = map.get_mut(&id).unwrap();
        // Past `apply`, which refuses this much (the test above): the frame guard on its own.
        for i in 0..60_000 {
            l.values
                .map
                .insert(format!("key-number-{i:08}-padding"), json!(1));
        }
        l.full = true;
    }
    let t = Instant::now();
    assert!(cards.take_frames(t).is_empty());
    let f = cards.take_frames(t + MIN_GAP);
    let (_, values, full, tail) = state(&f[0]);
    assert_eq!(
        values,
        json!({}),
        "the oversize frame is dropped, not retried whole"
    );
    assert!(!full);
    assert_eq!(tail.as_deref(), Some("hqc: update too large\n"));
}

#[test]
fn a_refused_start_event_stops_the_script_and_a_stop_is_the_owners() {
    let cards = Cards::default();
    let (id, _s, mut rx) = card(&cards, false);
    let start = cards.lock()[&id].start_event;
    cards.event_refused(Uuid::now_v7());
    assert!(rx.try_recv().is_err());
    cards.event_refused(start);
    assert!(matches!(rx.try_recv(), Ok(Ctl::Stop(Why::Refused))));
    cards.stop(id);
    assert!(matches!(rx.try_recv(), Ok(Ctl::Stop(Why::Requested))));
    cards.press(id, "go".into());
    assert!(matches!(rx.try_recv(), Ok(Ctl::Press(p)) if p == "go"));
    // A card this worker does not run: nothing happens.
    cards.stop(Uuid::now_v7());
    cards.press(Uuid::now_v7(), "go".into());
}

/// The end of a card goes to the outbox, which has no size check: one over the frame limit goes
/// without its values, and the tail says so.
#[test]
fn an_ending_over_the_frame_limit_goes_without_its_values() {
    let session = Uuid::now_v7();
    let kind = |values: Map<String, Value>, tail: &str| EventKind::CardEnded {
        card_id: Uuid::now_v7(),
        state: CardState::Done,
        code: None,
        signal: None,
        error_tail: tail.into(),
        values,
        artifact_id: Uuid::now_v7(),
    };
    let ended = |ev: hqc_proto::event::Event| match ev.kind {
        EventKind::CardEnded {
            values, error_tail, ..
        } => (values, error_tail),
        k => panic!("{k:?}"),
    };
    let small: Map<String, Value> = [("a".to_string(), json!(1))].into_iter().collect();
    let (values, tail) = ended(ended_event(session, kind(small.clone(), "oops")));
    assert_eq!(
        (values, tail.as_str()),
        (small, "oops"),
        "a small one is as it was"
    );

    let big: Map<String, Value> = (0..60_000)
        .map(|i| {
            (
                format!("key-number-{i:08}-padding-padding-padding"),
                json!(1),
            )
        })
        .collect();
    let (values, tail) = ended(ended_event(session, kind(big, "oops")));
    assert!(values.is_empty());
    assert_eq!(tail, "oops\nhqc: values too large\n");
}

/// A card that starts after `stop_all` took its snapshot would get a SIGTERM at exit and no
/// `card.ended`: from then on none starts.
#[tokio::test]
async fn no_card_starts_once_the_worker_stops() {
    let cards = Cards::default();
    let (id, _s, _rx) = card(&cards, true);
    let other = Uuid::now_v7();
    assert_eq!(cards.admission(&cards.lock(), id), Admission::Runs);
    assert_eq!(cards.admission(&cards.lock(), other), Admission::Free);
    cards.lock().get_mut(&id).unwrap().task = None;
    cards.stop_all().await;
    assert_eq!(cards.admission(&cards.lock(), other), Admission::Closing);
    assert_eq!(cards.admission(&cards.lock(), id), Admission::Closing);
}

fn card_env(home: &Path) -> CardEnv {
    CardEnv {
        ssh: crate::ssh::Store::in_home(home),
        bin_dir: home.join("bin"),
        boot_id: Uuid::now_v7(),
    }
}

/// A worker's start of a card, for the tests that run a script: its home, its `Cards` and a link
/// whose outbox is in the home.
struct Home {
    dir: tempfile::TempDir,
    cards: Cards,
    link: HubLink,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Arc::new(crate::outbox::Outbox::open(&dir.path().join("outbox")).unwrap());
        let cards = Cards::default();
        cards
            .configure(card_env(dir.path()), Path::new("/bin/true"))
            .unwrap();
        let (link, _direct) = HubLink::new(outbox);
        Self { dir, cards, link }
    }

    fn env(&self) -> CardEnv {
        card_env(self.dir.path())
    }

    /// A card that runs `command` in the home, with `vars` in its environment's `env`.
    fn launch(&self, command: &str, vars: &[(&str, &str)], provider: bool) -> Launch {
        Launch {
            session_id: Uuid::now_v7(),
            card_id: Uuid::now_v7(),
            request_id: "r".into(),
            title: "Taxi".into(),
            command: command.into(),
            artifact_id: Uuid::now_v7(),
            workdir: self.dir.path().to_path_buf(),
            environment: Arc::new(Environment {
                env: crate::config::EnvVars::from_pairs(vars),
                ..Environment::default_of(&Default::default())
            }),
            provider,
        }
    }
}

/// `start` after `stop_all` is refused as unavailable and the script does not run: the check is
/// the one `start` makes under the lock, not the `admission` answer alone.
#[tokio::test]
async fn a_card_started_after_the_worker_stopped_is_refused_and_does_not_run() {
    let home = Home::new();
    home.cards.stop_all().await;
    let pid_file = home.dir.path().join("pid");
    let l = home.launch(&format!("echo $$ > {}", pid_file.display()), &[], false);
    let e = home.cards.start(&home.link, l).await.unwrap_err();
    assert_eq!(e.code, error_code::UNAVAILABLE, "{e:?}");
    assert!(e.message.contains("stopping"), "{e:?}");
    // A script that started would have written its pid by now.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!pid_file.exists(), "the script ran");
    assert!(home.cards.lock().is_empty());
    // The check comes before the spawn, not after it with a kill: a script that cannot be spawned
    // (no such folder) is still refused for the stop, not for the spawn.
    let mut l = home.launch("true", &[], false);
    l.workdir = home.dir.path().join("no-such-folder");
    let e = home.cards.start(&home.link, l).await.unwrap_err();
    assert!(e.message.contains("stopping"), "{e:?}");
}

/// What the script of a card sees of the two Anthropic credentials, `provider` or not.
async fn credentials_seen(provider: bool) -> String {
    let home = Home::new();
    let out = home.dir.path().join("seen");
    let l = home.launch(
        &format!(
            "printf '%s %s' \"${{ANTHROPIC_API_KEY-none}}\" \"${{CLAUDE_CODE_OAUTH_TOKEN-none}}\" > {}",
            out.display()
        ),
        &[
            ("ANTHROPIC_API_KEY", "key-a"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "token-b"),
        ],
        provider,
    );
    let mut spawned = spawn_script(&home.env(), &l, None).unwrap();
    assert!(spawned.child.wait().await.unwrap().success());
    std::fs::read_to_string(out).unwrap()
}

/// The script of a card of a session on a provider gets no Anthropic credential of the worker's
/// own, by the same list as the agent; one of a session on the subscription gets them.
#[tokio::test]
async fn a_card_script_gets_the_anthropic_credentials_only_off_a_provider() {
    assert_eq!(credentials_seen(true).await, "none none");
    assert_eq!(credentials_seen(false).await, "key-a token-b");
}

/// The list of credentials dropped for a provider session, the agent's own: the worker's Anthropic
/// ones go — every `ANTHROPIC_*`, a gateway's headers and client certificate among them (SPEC
/// 0.370) —, the rest stays.
#[test]
fn a_provider_session_script_gets_no_anthropic_credentials() {
    let mut env: Vec<(String, String)> = [
        ("ANTHROPIC_API_KEY", "a"),
        ("ANTHROPIC_AUTH_TOKEN", "gw"),
        ("ANTHROPIC_CUSTOM_HEADERS", "X-Gateway-Key: k"),
        ("ANTHROPIC_BASE_URL", "http://gw.local"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "b"),
        ("CLAUDE_CODE_OAUTH_REFRESH_TOKEN", "r"),
        ("CLAUDE_CODE_CLIENT_CERT", "/c.pem"),
        ("CLAUDE_CODE_CLIENT_KEY", "/k.pem"),
        ("CLAUDE_CODE_CLIENT_KEY_PASSPHRASE", "p"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "8000"),
        ("PATH", "/bin"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    crate::adapter::claude_code::drop_provider_credentials(&mut env);
    let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["CLAUDE_CODE_MAX_OUTPUT_TOKENS", "PATH"]);
}

/// SPEC 0.321: the shell of a live card's script is its session's proof for `hqc-mcp` while it
/// is not reaped, and no longer after: its number may be another process's then.
#[test]
fn a_scripts_shell_proves_its_session_until_it_is_reaped() {
    let cards = Cards::default();
    let (id, session, _rx) = card(&cards, true);
    assert_eq!(cards.script_session(777), None);
    cards.lock().get_mut(&id).unwrap().script_pid = Some(777);
    assert_eq!(cards.script_session(777), Some(session));
    assert_eq!(cards.script_session(778), None);
    cards.script_reaped(id);
    assert_eq!(cards.script_session(777), None);
}
