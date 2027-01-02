//! A scriptable adapter for tests: records every call and lets the test emit events,
//! accept inputs and end turns by hand. It never spawns anything.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hqc_proto::event::{Author, ClarifyAction, ClarifyAnswer, Event, EventKind};
use hqc_proto::frame::{PermissionMode, Runtime, SessionInput};
use uuid::Uuid;

use super::{Adapter, AdapterEvent, AdapterFactory, EventSink};
use crate::config::StartSpec;
use crate::inbox::InboxFile;

#[derive(Debug, Clone, PartialEq)]
pub enum FakeCall {
    Start(Uuid),
    Resume(Uuid),
    Input {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// An input written into the running turn (SPEC §17.2).
    Inject {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// An input written into the running turn with priority now (SPEC 0.219).
    InjectNow {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// An input written as a quiet line (SPEC 0.231).
    InputQuiet {
        session_id: Uuid,
        event_id: Uuid,
    },
    /// An input taken back from the runtime (SPEC 0.219).
    Withdraw {
        session_id: Uuid,
        event_id: Uuid,
    },
    Stop(Uuid),
    /// The owner's Stop of a running turn (SPEC 0.231).
    StopQuiet(Uuid),
    Kill(Uuid),
    /// A process with nothing running ended through [`Adapter::close`].
    Close(Uuid),
    Approval {
        request_id: String,
        option_id: String,
        message: Option<String>,
    },
    Clarify {
        request_id: String,
        answers: usize,
    },
    /// A switch of the running process (T38).
    PermissionMode(Uuid, PermissionMode),
    /// A model switch of the running process.
    Model(Uuid, String),
    /// A switch of another setting of the running process (SPEC 0.281): category, value.
    AgentConfig(Uuid, String, String),
    /// A reconnect of an MCP server asked the running process.
    McpReconnect {
        session_id: Uuid,
        request_id: String,
        server: String,
    },
    /// A side question asked the running process.
    SideQuestion {
        session_id: Uuid,
        event_id: Uuid,
        question: String,
        history: Vec<hqc_proto::frame::SideExchange>,
    },
}

#[derive(Default)]
struct State {
    /// What [`AdapterFactory::mcp_program`] answers (iteration 9's launchers).
    mcp_program: Option<std::path::PathBuf>,
    /// The tools [`Adapter::allowed_for_session`] says yes to, as a runtime's session rules would.
    session_allowed: Vec<String>,
    /// Runtimes besides Claude Code the factory takes sessions of (the fake runs none of them).
    runtimes: Vec<Runtime>,
    calls: Vec<FakeCall>,
    created: usize,
    fail_start: bool,
    /// The next inputs fail with [`super::AgentGone`], as for a process that died.
    gone_inputs: usize,
    sinks: HashMap<Uuid, EventSink>,
    inputs: Vec<(SessionInput, Vec<InboxFile>)>,
    /// What [`Adapter::pid`] reports; the test process itself unless a test set another.
    pid: Option<Option<u32>>,
    /// The permission mode of every `start`/`resume`, in order (T38).
    start_modes: Vec<(Uuid, PermissionMode)>,
    /// The spec of every `start`/`resume`, in order.
    start_specs: Vec<StartSpec>,
    /// `set_permission_mode` fails, as for a runtime that cannot switch.
    refuse_modes: bool,
    /// What [`Adapter::can_inject`] answers; false by default, as for a runtime that takes
    /// no input during a turn.
    injectable: bool,
    /// [`Adapter::can_inject_now`] answers false whatever `injectable` says (Claude Code with a
    /// question open); false by default.
    not_now: bool,
    /// The next `withdraw_input` sets [`State::not_now`]: a question comes while the input is
    /// out of the runtime.
    question_at_withdraw: bool,
    /// What [`Adapter::runs_own_turn`] answers; false by default.
    own_turn: bool,
    /// [`Adapter::own_turn_takes_input`] answers false (ACP without `steer`); true by default.
    own_turn_refuses_input: bool,
    /// What [`Adapter::turn_keeps_mode`] answers; false by default.
    turn_keeps_mode: bool,
    /// What [`Adapter::withdraw_input`] answers: true by default, as for a runtime that has
    /// not taken the input yet.
    withdraw_refused: bool,
    /// The folder of [`Adapter::subagent_transcript`]; none by default.
    subagents: Option<std::path::PathBuf>,
}

#[derive(Clone, Default)]
pub struct FakeAdapters {
    state: Arc<Mutex<State>>,
}

impl FakeAdapters {
    pub fn new() -> Self {
        Self::default()
    }

    /// The runtime now has "allow for the session" for `tool` ([`Adapter::allowed_for_session`]).
    pub fn allow_for_session(&self, tool: &str) {
        self.lock().session_allowed.push(tool.into());
    }

    /// Takes sessions of `runtime` too, which the fake adapter then plays like any other.
    pub fn support(&self, runtime: Runtime) {
        self.lock().runtimes.push(runtime);
    }

    /// The program its runtimes would start as the hqc MCP server and the local servers'
    /// launchers: the daemon gives a local server's spec to a peer running it only.
    pub fn set_mcp_program(&self, program: std::path::PathBuf) {
        self.lock().mcp_program = Some(program);
    }

    /// The process the agents of this factory report as theirs ([`Adapter::pid`]); by
    /// default the test process, from which the MCP servers a test starts descend.
    pub fn set_pid(&self, pid: Option<u32>) {
        self.lock().pid = Some(pid);
    }

    /// Make every following `set_permission_mode` fail.
    pub fn set_refuse_modes(&self, refuse: bool) {
        self.lock().refuse_modes = refuse;
    }

    /// Whether the agents take input into a running turn from now on (SPEC §17.2), as
    /// Claude Code does while it asks nothing.
    pub fn set_injectable(&self, injectable: bool) {
        self.lock().injectable = injectable;
    }

    /// Whether the agents take no input at once from now on, as Claude Code with a question
    /// open.
    pub fn set_not_now(&self, not_now: bool) {
        self.lock().not_now = not_now;
    }

    /// A question of the agent comes at the next `withdraw_input`, as [`FakeAdapters::set_not_now`].
    pub fn ask_at_withdraw(&self) {
        self.lock().question_at_withdraw = true;
    }

    /// Whether the agents run a turn they started by themselves from now on, as Claude Code
    /// does after a background task's end, until the test ends it with [`Self::end_turn`].
    pub fn set_own_turn(&self, own: bool) {
        self.lock().own_turn = own;
    }

    /// Whether the agents leave input for the end of a turn they run by themselves from now on
    /// (ACP without `steer`), instead of taking it into that turn.
    pub fn set_own_turn_refuses_input(&self, refuses: bool) {
        self.lock().own_turn_refuses_input = refuses;
    }

    /// Whether the agents keep the mode of a running turn from now on ([`Adapter::turn_keeps_mode`]),
    /// as ACP agents and Codex do.
    pub fn set_turn_keeps_mode(&self, keeps: bool) {
        self.lock().turn_keeps_mode = keeps;
    }

    /// Whether the agents have taken an input already when it is withdrawn from now on: their
    /// `withdraw_input` answers `false` then.
    pub fn set_withdraw_refused(&self, refused: bool) {
        self.lock().withdraw_refused = refused;
    }

    /// The agents' subagent transcripts are `agent-<task_id>.jsonl` in `dir` from now on.
    pub fn set_subagents_dir(&self, dir: std::path::PathBuf) {
        self.lock().subagents = Some(dir);
    }

    /// Make the next `n` inputs fail with [`super::AgentGone`], as for a process whose
    /// connection ended; they are not recorded.
    pub fn set_gone_inputs(&self, n: usize) {
        self.lock().gone_inputs = n;
    }

    /// Make every following `start`/`resume` fail.
    pub fn set_fail_start(&self, fail: bool) {
        self.lock().fail_start = fail;
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.lock().calls.clone()
    }

    /// Every input as the adapter got it (text with the attachment block) and its files.
    pub fn inputs(&self) -> Vec<(SessionInput, Vec<InboxFile>)> {
        self.lock().inputs.clone()
    }

    /// The permission mode each `start`/`resume` got from its spec, in order (T38).
    pub fn start_modes(&self) -> Vec<(Uuid, PermissionMode)> {
        self.lock().start_modes.clone()
    }

    /// The spec each `start`/`resume` got, in order.
    pub fn start_specs(&self) -> Vec<StartSpec> {
        self.lock().start_specs.clone()
    }

    /// Number of adapters created, i.e. sessions the supervisor tried to run.
    pub fn created(&self) -> usize {
        self.lock().created
    }

    /// Waits until `pred(calls)` holds; panics after 5 s.
    pub async fn wait_for(&self, what: &str, pred: impl Fn(&[FakeCall]) -> bool) -> Vec<FakeCall> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let calls = self.calls();
            if pred(&calls) {
                return calls;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("timed out waiting for {what}; calls: {calls:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Emits `ev` as if the runtime of `session_id` produced it.
    pub async fn emit(&self, session_id: Uuid, ev: AdapterEvent) {
        let sink = self
            .lock()
            .sinks
            .get(&session_id)
            .cloned()
            .expect("no adapter for this session");
        sink.send(ev).await.expect("session task is gone");
    }

    pub async fn accept_input(&self, session_id: Uuid, event_id: Uuid) {
        self.emit(
            session_id,
            AdapterEvent::InputAccepted {
                event_id,
                joined: false,
            },
        )
        .await;
    }

    /// The runtime took input `event_id`, written as a turn of its own, into the turn it runs
    /// by itself (Claude Code: echoed before that turn's `result`).
    pub async fn accept_input_joined(&self, session_id: Uuid, event_id: Uuid) {
        self.emit(
            session_id,
            AdapterEvent::InputAccepted {
                event_id,
                joined: true,
            },
        )
        .await;
    }

    /// The runtime dropped the quiet line of an input it had not taken.
    pub async fn quiet_cancelled(&self, session_id: Uuid, event_id: Uuid) {
        self.emit(session_id, AdapterEvent::QuietCancelled { event_id })
            .await;
    }

    /// The runtime has written the inputs into the history without a turn.
    pub async fn quiet_taken(&self, session_id: Uuid, event_ids: Vec<Uuid>) {
        self.emit(session_id, AdapterEvent::QuietTaken { event_ids })
            .await;
    }

    pub async fn end_turn(&self, session_id: Uuid) {
        self.end_turn_carrying(session_id, vec![], vec![]).await;
    }

    /// Ends the turn; the runtime runs `carried` next by itself and will not take `dropped`.
    pub async fn end_turn_carrying(
        &self,
        session_id: Uuid,
        carried: Vec<Uuid>,
        dropped: Vec<Uuid>,
    ) {
        self.emit(session_id, AdapterEvent::TurnEnded { carried, dropped })
            .await;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An `agent.message` event of `session_id`, for tests.
pub fn agent_message(session_id: Uuid, text: &str) -> Event {
    agent_event(
        session_id,
        EventKind::AgentMessage {
            text: text.into(),
            r#final: false,
            in_reply_to: None,
            runtime: false,
            interrupted: false,
            refusal: false,
            approval_turn: false,
        },
    )
}

pub fn agent_event(session_id: Uuid, kind: EventKind) -> Event {
    super::new_event(session_id, Author::Agent { id: session_id }, kind)
}

impl AdapterFactory for FakeAdapters {
    fn supports(&self, runtime: Runtime) -> bool {
        runtime == Runtime::ClaudeCode || self.lock().runtimes.contains(&runtime)
    }

    fn mcp_program(&self) -> Option<std::path::PathBuf> {
        self.lock().mcp_program.clone()
    }

    fn create(&self, spec: &StartSpec, events: EventSink) -> Box<dyn Adapter> {
        let mut st = self.lock();
        st.created += 1;
        st.sinks.insert(spec.session_id, events);
        Box::new(FakeAdapter {
            session_id: spec.session_id,
            shared: self.clone(),
        })
    }
}

struct FakeAdapter {
    session_id: Uuid,
    shared: FakeAdapters,
}

impl FakeAdapter {
    fn record(&self, c: FakeCall) {
        self.shared.lock().calls.push(c);
    }

    fn started(&self, spec: &StartSpec) {
        let mut st = self.shared.lock();
        st.start_modes.push((self.session_id, spec.permission_mode));
        st.start_specs.push(spec.clone());
    }

    fn spawn(&self, c: FakeCall) -> anyhow::Result<()> {
        let fail = self.shared.lock().fail_start;
        self.record(c);
        if fail {
            anyhow::bail!("fake: runtime binary not found");
        }
        Ok(())
    }
}

#[async_trait]
impl Adapter for FakeAdapter {
    async fn start(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.started(spec);
        self.spawn(FakeCall::Start(self.session_id))
    }

    async fn resume(&mut self, spec: &StartSpec) -> anyhow::Result<()> {
        self.started(spec);
        self.spawn(FakeCall::Resume(self.session_id))
    }

    async fn set_model(&mut self, model: &str) -> anyhow::Result<()> {
        self.record(FakeCall::Model(self.session_id, model.into()));
        Ok(())
    }

    async fn set_agent_config(&mut self, category: &str, value: &str) -> anyhow::Result<()> {
        self.record(FakeCall::AgentConfig(
            self.session_id,
            category.into(),
            value.into(),
        ));
        Ok(())
    }

    async fn mcp_reconnect(&mut self, request_id: &str, server: &str) -> anyhow::Result<()> {
        self.record(FakeCall::McpReconnect {
            session_id: self.session_id,
            request_id: request_id.into(),
            server: server.into(),
        });
        Ok(())
    }

    async fn side_question(
        &mut self,
        event_id: Uuid,
        question: &str,
        history: &[hqc_proto::frame::SideExchange],
    ) -> anyhow::Result<()> {
        self.record(FakeCall::SideQuestion {
            session_id: self.session_id,
            event_id,
            question: question.into(),
            history: history.to_vec(),
        });
        Ok(())
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> anyhow::Result<()> {
        self.record(FakeCall::PermissionMode(self.session_id, mode));
        if self.shared.lock().refuse_modes {
            anyhow::bail!("fake: this runtime cannot switch its permission mode");
        }
        Ok(())
    }

    async fn input(&mut self, input: &SessionInput) -> anyhow::Result<()> {
        self.input_with(input, &[]).await
    }

    async fn input_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        {
            let mut st = self.shared.lock();
            if st.gone_inputs > 0 {
                st.gone_inputs -= 1;
                return Err(super::AgentGone("the connection ended".into()).into());
            }
        }
        self.shared
            .lock()
            .inputs
            .push((input.clone(), files.to_vec()));
        self.record(FakeCall::Input {
            session_id: self.session_id,
            event_id: input.event_id,
        });
        Ok(())
    }

    async fn input_quiet_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<()> {
        self.shared
            .lock()
            .inputs
            .push((input.clone(), files.to_vec()));
        self.record(FakeCall::InputQuiet {
            session_id: self.session_id,
            event_id: input.event_id,
        });
        Ok(())
    }

    fn can_inject(&self) -> bool {
        self.shared.lock().injectable
    }

    fn can_inject_now(&self) -> bool {
        self.can_inject() && !self.shared.lock().not_now
    }

    fn runs_own_turn(&self) -> bool {
        self.shared.lock().own_turn
    }

    fn own_turn_takes_input(&self) -> bool {
        !self.shared.lock().own_turn_refuses_input
    }

    fn turn_keeps_mode(&self, _mode: PermissionMode) -> bool {
        self.shared.lock().turn_keeps_mode
    }

    async fn inject_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        if !self.can_inject() {
            return Ok(false);
        }
        self.shared
            .lock()
            .inputs
            .push((input.clone(), files.to_vec()));
        self.record(FakeCall::Inject {
            session_id: self.session_id,
            event_id: input.event_id,
        });
        Ok(true)
    }

    async fn inject_now_with(
        &mut self,
        input: &SessionInput,
        files: &[InboxFile],
    ) -> anyhow::Result<bool> {
        if !self.can_inject_now() {
            return Ok(false);
        }
        self.shared
            .lock()
            .inputs
            .push((input.clone(), files.to_vec()));
        self.record(FakeCall::InjectNow {
            session_id: self.session_id,
            event_id: input.event_id,
        });
        Ok(true)
    }

    async fn withdraw_input(&mut self, event_id: Uuid) -> anyhow::Result<bool> {
        self.record(FakeCall::Withdraw {
            session_id: self.session_id,
            event_id,
        });
        let mut shared = self.shared.lock();
        if std::mem::take(&mut shared.question_at_withdraw) {
            shared.not_now = true;
        }
        Ok(!shared.withdraw_refused)
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        self.record(FakeCall::Stop(self.session_id));
        Ok(())
    }

    async fn stop_quiet(&mut self) -> anyhow::Result<()> {
        self.record(FakeCall::StopQuiet(self.session_id));
        Ok(())
    }

    async fn kill(&mut self) -> anyhow::Result<()> {
        self.record(FakeCall::Kill(self.session_id));
        Ok(())
    }

    async fn close(&mut self) -> anyhow::Result<()> {
        self.record(FakeCall::Close(self.session_id));
        Ok(())
    }

    fn allowed_for_session(&self, tool: &str, _input: &serde_json::Value) -> bool {
        self.shared.lock().session_allowed.iter().any(|t| t == tool)
    }

    fn pid(&self) -> Option<u32> {
        self.shared.lock().pid.unwrap_or(Some(std::process::id()))
    }

    fn subagent_transcript(&self, task_id: &str) -> Option<std::path::PathBuf> {
        let dir = self.shared.lock().subagents.clone()?;
        Some(dir.join(format!("agent-{task_id}.jsonl")))
    }

    async fn answer_approval(
        &mut self,
        request_id: &str,
        option_id: &str,
        message: Option<&str>,
    ) -> anyhow::Result<()> {
        self.record(FakeCall::Approval {
            request_id: request_id.into(),
            option_id: option_id.into(),
            message: message.map(Into::into),
        });
        Ok(())
    }

    async fn answer_clarify(
        &mut self,
        request_id: &str,
        answers: &BTreeMap<String, ClarifyAnswer>,
        _action: Option<ClarifyAction>,
    ) -> anyhow::Result<()> {
        self.record(FakeCall::Clarify {
            request_id: request_id.into(),
            answers: answers.len(),
        });
        Ok(())
    }
}
