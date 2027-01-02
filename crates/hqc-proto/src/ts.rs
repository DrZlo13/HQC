//! TypeScript declarations of every wire type in this crate, for the client
//! (`client/src/wire.gen.ts`). The client's runtime parsers (`client/src/proto.ts`) are checked
//! against them by `tsc` (`client/src/wire-check.ts`), so a field renamed, removed or added
//! here, or a new enum value, fails the client's typecheck until the client takes it in.
//!
//! The declarations are derived with `ts-rs` in test builds only. `generated_ts_is_current`
//! fails when the committed file differs from what the types say; regenerate it with
//! `HQC_WRITE_TS=1 cargo test -p hqc-proto generated_ts` (or `npm run gen:wire` in `client`).

use std::any::TypeId;
use std::collections::{BTreeMap, HashSet};

use ts_rs::{Config, TypeVisitor, TS};

const OUT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../client/src/wire.gen.ts");

/// Every type of this crate that derives `TS`: `every_serde_type_is_listed` keeps it complete.
macro_rules! types {
    ($v:expr) => {{
        let v = $v;
        v.visit::<crate::event::Author>();
        v.visit::<crate::event::Chain>();
        v.visit::<crate::event::Patch>();
        v.visit::<crate::event::PatchHunk>();
        v.visit::<crate::event::Delivery>();
        v.visit::<crate::event::SessionState>();
        v.visit::<crate::event::ApprovalCanonical>();
        v.visit::<crate::event::ApprovalOption>();
        v.visit::<crate::event::OptionGrant>();
        v.visit::<crate::event::GrantPlace>();
        v.visit::<crate::event::PolicyHint>();
        v.visit::<crate::event::RuleSuggestion>();
        v.visit::<crate::event::CancelReason>();
        v.visit::<crate::event::ClarifyAction>();
        v.visit::<crate::event::PeerMode>();
        v.visit::<crate::event::ArtifactKind>();
        v.visit::<crate::event::ClarifyQuestion>();
        v.visit::<crate::event::AnswerInput>();
        v.visit::<crate::event::SecretAsk>();
        v.visit::<crate::event::LiveSubagent>();
        v.visit::<crate::event::LiveSchedule>();
        v.visit::<crate::event::LiveKind>();
        v.visit::<crate::event::ApiRetry>();
        v.visit::<crate::event::WorkflowProgress>();
        v.visit::<crate::event::WorkflowAgent>();
        v.visit::<crate::event::WorkflowAgentState>();
        v.visit::<crate::event::CardState>();
        v.visit::<crate::event::RequestSubagent>();
        v.visit::<crate::event::TaskUsage>();
        v.visit::<crate::event::CostTokens>();
        v.visit::<crate::event::TaskStatus>();
        v.visit::<crate::event::AgentTask>();
        v.visit::<crate::event::ClarifyAnswer>();
        v.visit::<crate::event::EventKind>();
        v.visit::<crate::event::Event>();
        v.visit::<crate::event::GoalStatus>();
        v.visit::<crate::event::SharedSecret>();
        v.visit::<crate::event::McpServerStatus>();
        v.visit::<crate::event::ApproverRef>();
        v.visit::<crate::event::HandoverWhy>();
        v.visit::<crate::event::PeerApproval>();
        v.visit::<crate::event::RequestHandover>();
        v.visit::<crate::event::SessionForked>();
        v.visit::<crate::event::ContextCompacted>();
        v.visit::<crate::api::Session>();
        v.visit::<crate::api::RoomMode>();
        v.visit::<crate::api::SpawnedBy>();
        v.visit::<crate::api::ApproverInfo>();
        v.visit::<crate::api::SessionMove>();
        v.visit::<crate::api::MoveStep>();
        v.visit::<crate::api::SessionTrigger>();
        v.visit::<crate::api::TriggerKind>();
        v.visit::<crate::api::Agent>();
        v.visit::<crate::api::ProviderRef>();
        v.visit::<crate::api::ModelProvider>();
        v.visit::<crate::api::ProviderList>();
        v.visit::<crate::api::ProviderRequest>();
        v.visit::<crate::api::McpServer>();
        v.visit::<crate::api::McpSignIn>();
        v.visit::<crate::api::McpServerList>();
        v.visit::<crate::api::LocalMcpServer>();
        v.visit::<crate::api::Skill>();
        v.visit::<crate::api::SkillList>();
        v.visit::<crate::api::SkillFile>();
        v.visit::<crate::api::SkillFiles>();
        v.visit::<crate::api::SkillRequest>();
        v.visit::<crate::api::SkillFromArtifact>();
        v.visit::<crate::api::McpHeader>();
        v.visit::<crate::api::McpServerRequest>();
        v.visit::<crate::api::SessionList>();
        v.visit::<crate::api::SessionOrderMode>();
        v.visit::<crate::api::SessionOrder>();
        v.visit::<crate::api::SessionSection>();
        v.visit::<crate::api::PutSessionSection>();
        v.visit::<crate::api::PutSessionOrder>();
        v.visit::<crate::api::PutProjectOrder>();
        v.visit::<crate::api::CreateSessionRequest>();
        v.visit::<crate::api::CreateRoomRequest>();
        v.visit::<crate::api::RoomAgent>();
        v.visit::<crate::api::Project>();
        v.visit::<crate::api::ProjectColor>();
        v.visit::<crate::api::ProjectIcon>();
        v.visit::<crate::api::Theme>();
        v.visit::<crate::api::Look>();
        v.visit::<crate::api::FeedThinking>();
        v.visit::<crate::api::ProjectSort>();
        v.visit::<crate::api::ProjectList>();
        v.visit::<crate::api::CreateProject>();
        v.visit::<crate::api::PatchProject>();
        v.visit::<crate::api::Workspace>();
        v.visit::<crate::api::WorkspaceState>();
        v.visit::<crate::api::WorkspaceRule>();
        v.visit::<crate::api::WorkspaceRuleList>();
        v.visit::<crate::api::AddWorkspaceRules>();
        v.visit::<crate::api::SecretRequest>();
        v.visit::<crate::api::WorkspaceList>();
        v.visit::<crate::api::CreateWorkspace>();
        v.visit::<crate::api::PatchWorkspace>();
        v.visit::<crate::api::WorkspaceConflict>();
        v.visit::<crate::api::CreateWorkspaceImport>();
        v.visit::<crate::api::EventPage>();
        v.visit::<crate::api::OwnMessages>();
        v.visit::<crate::api::OwnMessage>();
        v.visit::<crate::api::SearchPage>();
        v.visit::<crate::api::SearchCounts>();
        v.visit::<crate::api::UsageReport>();
        v.visit::<crate::api::UsageStep>();
        v.visit::<crate::api::UsageProject>();
        v.visit::<crate::api::UsageSession>();
        v.visit::<crate::api::UsageCell>();
        v.visit::<crate::api::UsageModel>();
        v.visit::<crate::api::UsageModelCell>();
        v.visit::<crate::api::UsageHour>();
        v.visit::<crate::api::CostParts>();
        v.visit::<crate::api::SearchCount>();
        v.visit::<crate::api::SearchHit>();
        v.visit::<crate::api::FilePage>();
        v.visit::<crate::api::FileHit>();
        v.visit::<crate::api::InputRequest>();
        v.visit::<crate::api::SideQuestionRequest>();
        v.visit::<crate::api::AgentMcpReconnectRequest>();
        v.visit::<crate::api::CardPressRequest>();
        v.visit::<crate::api::InputResponse>();
        v.visit::<crate::api::Artifact>();
        v.visit::<crate::api::ArtifactUrl>();
        v.visit::<crate::api::ApiError>();
        v.visit::<crate::api::VapidKey>();
        v.visit::<crate::api::PushSubscription>();
        v.visit::<crate::api::PushKeys>();
        v.visit::<crate::api::OpenRequest>();
        v.visit::<crate::api::WaitingSession>();
        v.visit::<crate::api::RequestList>();
        v.visit::<crate::api::PushMessage>();
        v.visit::<crate::api::Schedule>();
        v.visit::<crate::api::ScheduleList>();
        v.visit::<crate::api::CreateSchedule>();
        v.visit::<crate::api::PatchSchedule>();
        v.visit::<crate::api::Me>();
        v.visit::<crate::api::PatchMe>();
        v.visit::<crate::api::EnrollConfirmRequest>();
        v.visit::<crate::api::EnrollInfo>();
        v.visit::<crate::api::ReplaceableWorker>();
        v.visit::<crate::api::EnrollConfirmed>();
        v.visit::<crate::api::EnrollRequest>();
        v.visit::<crate::api::EnrollStarted>();
        v.visit::<crate::api::EnrollPollRequest>();
        v.visit::<crate::api::EnrollPoll>();
        v.visit::<crate::client_frame::ClientFrame>();
        v.visit::<crate::client_frame::ServerFrame>();
        v.visit::<crate::client_frame::SessionSummary>();
        v.visit::<crate::client_frame::LiveCard>();
        v.visit::<crate::frame::Envelope<()>>();
        v.visit::<crate::frame::Ack>();
        v.visit::<crate::frame::Activity>();
        v.visit::<crate::frame::AgentOption>();
        v.visit::<crate::frame::AgentOptionValue>();
        v.visit::<crate::frame::WireError>();
        v.visit::<crate::frame::WorkerFrame>();
        v.visit::<crate::frame::SubagentLeftovers>();
        v.visit::<crate::frame::LeftoverCommand>();
        v.visit::<crate::frame::LongRuns>();
        v.visit::<crate::frame::LongRun>();
        v.visit::<crate::frame::McpCall>();
        v.visit::<crate::frame::McpUpstream>();
        v.visit::<crate::frame::UpstreamAnswer>();
        v.visit::<crate::frame::UpstreamArtifact>();
        v.visit::<crate::frame::McpCancel>();
        v.visit::<crate::frame::McpResult>();
        v.visit::<crate::frame::McpError>();
        v.visit::<crate::frame::WorkerApprovalRequest>();
        v.visit::<crate::frame::MirrorEvent>();
        v.visit::<crate::frame::SlashCommand>();
        v.visit::<crate::frame::HeldBy>();
        v.visit::<crate::frame::ListCandidates>();
        v.visit::<crate::frame::MirrorSet>();
        v.visit::<crate::frame::MirrorSince>();
        v.visit::<crate::frame::SessionCleanup>();
        v.visit::<crate::frame::CandidatesResult>();
        v.visit::<crate::frame::Candidate>();
        v.visit::<crate::frame::HubFrame>();
        v.visit::<crate::frame::WorkspaceCreate>();
        v.visit::<crate::frame::WorkspaceSource>();
        v.visit::<crate::frame::WorkspaceCreated>();
        v.visit::<crate::frame::WorkspacePath>();
        v.visit::<crate::frame::WorkspaceDelete>();
        v.visit::<crate::frame::WorkspaceInspectResult>();
        v.visit::<crate::frame::Unpushed>();
        v.visit::<crate::frame::WorkspaceDeleteResult>();
        v.visit::<crate::frame::TitleRequest>();
        v.visit::<crate::frame::TitleResult>();
        v.visit::<crate::frame::FsStat>();
        v.visit::<crate::frame::FsListDirs>();
        v.visit::<crate::frame::RequestResult>();
        v.visit::<crate::frame::ResultBody>();
        v.visit::<crate::frame::ProviderProbeRequest>();
        v.visit::<crate::frame::ProviderProbe>();
        v.visit::<crate::frame::ProbedModel>();
        v.visit::<crate::frame::ProviderProbeResult>();
        v.visit::<crate::frame::TranscriptSizeRequest>();
        v.visit::<crate::frame::TranscriptSize>();
        v.visit::<crate::frame::TranscriptSizeResult>();
        v.visit::<crate::frame::TranscriptExport>();
        v.visit::<crate::frame::Exported>();
        v.visit::<crate::frame::ExportedResult>();
        v.visit::<crate::frame::TranscriptImport>();
        v.visit::<crate::frame::Imported>();
        v.visit::<crate::frame::ImportedResult>();
        v.visit::<crate::frame::TranscriptDrop>();
        v.visit::<crate::frame::Dropped>();
        v.visit::<crate::frame::DroppedResult>();
        v.visit::<crate::frame::InputApproval>();
        v.visit::<crate::frame::InputRef>();
        v.visit::<crate::frame::InputNowResult>();
        v.visit::<crate::frame::InputWithdrawnResult>();
        v.visit::<crate::frame::ClaudeAuthRequest>();
        v.visit::<crate::frame::ClaudeAuthStatus>();
        v.visit::<crate::frame::ClaudeAuthResult>();
        v.visit::<crate::frame::ClaudeLogin>();
        v.visit::<crate::frame::ClaudeLoginResult>();
        v.visit::<crate::frame::ClaudeLoginCode>();
        v.visit::<crate::frame::ClaudeLoginCancel>();
        v.visit::<crate::frame::ClaudeLoginDone>();
        v.visit::<crate::frame::ClaudeLoginDoneResult>();
        v.visit::<crate::frame::SecretValue>();
        v.visit::<crate::frame::SecretKind>();
        v.visit::<crate::frame::SecretPut>();
        v.visit::<crate::frame::SecretPutResult>();
        v.visit::<crate::frame::SecretOutcome>();
        v.visit::<crate::api::SharedSecretValue>();
        v.visit::<crate::frame::WorkspaceKeysRequest>();
        v.visit::<crate::frame::WorkspaceKeysResult>();
        v.visit::<crate::frame::WorkspaceKey>();
        v.visit::<crate::frame::WorkspaceKeyDelete>();
        v.visit::<crate::frame::WorkspaceKeyDeleteResult>();
        v.visit::<crate::frame::VaultListRequest>();
        v.visit::<crate::frame::VaultListResult>();
        v.visit::<crate::frame::VaultEntry>();
        v.visit::<crate::frame::VaultEntryKind>();
        v.visit::<crate::frame::FsStatResult>();
        v.visit::<crate::frame::FsListDirsResult>();
        v.visit::<crate::frame::DirEntry>();
        v.visit::<crate::frame::Hello>();
        v.visit::<crate::frame::EnvironmentInfo>();
        v.visit::<crate::frame::EnvPermissions>();
        v.visit::<crate::frame::EnvBinding>();
        v.visit::<crate::frame::Runtime>();
        v.visit::<crate::frame::PermissionMode>();
        v.visit::<crate::frame::ProcessState>();
        v.visit::<crate::frame::TitleSource>();
        v.visit::<crate::frame::LockedBy>();
        v.visit::<crate::frame::StartMode>();
        v.visit::<crate::frame::SessionStart>();
        v.visit::<crate::frame::Provider>();
        v.visit::<crate::frame::Limits>();
        v.visit::<crate::frame::LimitWindow>();
        v.visit::<crate::frame::ForkFrom>();
        v.visit::<crate::frame::WorkspaceRules>();
        v.visit::<crate::frame::PermissionsInspect>();
        v.visit::<crate::frame::SubagentHistory>();
        v.visit::<crate::frame::SubagentHistoryResult>();
        v.visit::<crate::frame::InspectResult>();
        v.visit::<crate::frame::RuleSource>();
        v.visit::<crate::frame::Verdict>();
        v.visit::<crate::frame::CheckResult>();
        v.visit::<crate::frame::SessionInput>();
        v.visit::<crate::frame::PeerHeader>();
        v.visit::<crate::frame::SideExchange>();
        v.visit::<crate::frame::PeerPrefix>();
        v.visit::<crate::mcp::ReplyArtifact>();
        v.visit::<crate::mcp::ReplyFile>();
        v.visit::<crate::mcp::AttachCall>();
        v.visit::<crate::mcp::PublishCall>();
        v.visit::<crate::mcp::CardCall>();
        v.visit::<crate::mcp::ApiCall>();
        v.visit::<crate::skills::SkillRef>();
    }};
}

struct Decls<'a> {
    cfg: &'a Config,
    seen: HashSet<TypeId>,
    out: BTreeMap<String, String>,
}

impl TypeVisitor for Decls<'_> {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        if T::output_path().is_none() || !self.seen.insert(TypeId::of::<T>()) {
            return;
        }
        let name = T::ident(self.cfg);
        let decl = format_decl(&T::decl(self.cfg));
        let prev = self.out.insert(name.clone(), decl.clone());
        assert!(prev.is_none_or(|p| p == decl), "two types named `{name}`");
        T::visit_dependencies(self);
    }
}

/// `decl` without its doc comments (the Rust source has them; leaving them out keeps the file
/// from going stale on a doc edit), one field per line.
fn format_decl(decl: &str) -> String {
    let mut bare = String::new();
    let mut rest = decl;
    while let Some(i) = rest.find("/**") {
        bare.push_str(rest[..i].trim_end());
        bare.push(' ');
        let end = rest[i..].find("*/").expect("closed doc comment") + i + 2;
        rest = rest[end..].trim_start();
    }
    bare.push_str(rest);
    let mut out = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut chars = bare.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                out.push(c);
            }
            '{' if !quoted => {
                out.push(c);
                while chars.peek() == Some(&' ') {
                    chars.next();
                }
                if chars.peek() == Some(&'[') {
                    // A mapped type, `{ [key in string]: T }`: kept on one line.
                    out.push(' ');
                    let mut open = 1;
                    for c in chars.by_ref() {
                        open += usize::from(c == '{');
                        open -= usize::from(c == '}');
                        out.push(c);
                        if open == 0 {
                            break;
                        }
                    }
                    continue;
                }
                depth += 1;
                if chars.peek() == Some(&'}') {
                    depth -= 1;
                    out.push(chars.next().unwrap());
                } else {
                    newline(&mut out, depth);
                }
            }
            '}' if !quoted => {
                depth -= 1;
                out.truncate(out.trim_end().len());
                if !out.ends_with(',') {
                    out.push(',');
                }
                newline(&mut out, depth);
                out.push(c);
            }
            ',' if !quoted && depth > 0 && chars.peek() == Some(&' ') => {
                out.push(c);
                chars.next();
                newline(&mut out, depth);
            }
            _ => out.push(c),
        }
    }
    out
}

fn generate() -> (String, Vec<String>) {
    let cfg = Config::new().with_large_int("number");
    let mut d = Decls {
        cfg: &cfg,
        seen: HashSet::new(),
        out: BTreeMap::new(),
    };
    types!(&mut d);
    let mut s = String::from(
        "// Generated from crates/hqc-proto by its `generated_ts` test; do not edit.\n\
         // Regenerate: `npm run gen:wire` (or `HQC_WRITE_TS=1 cargo test -p hqc-proto generated_ts`).\n\
         // The wire form of each type; the client's own types in proto.ts are checked against\n\
         // these in wire-check.ts.\n",
    );
    for decl in d.out.values() {
        s.push_str("\nexport ");
        s.push_str(decl.trim_end());
        if !decl.trim_end().ends_with(';') {
            s.push(';');
        }
        s.push('\n');
    }
    (s, d.out.into_keys().collect())
}

#[test]
fn generated_ts_is_current() {
    let (want, _) = generate();
    if std::env::var_os("HQC_WRITE_TS").is_some() {
        std::fs::write(OUT, &want).unwrap();
        return;
    }
    let have = std::fs::read_to_string(OUT).unwrap_or_default();
    assert!(
        have == want,
        "client/src/wire.gen.ts is stale: run `npm run gen:wire` in client \
         (or `HQC_WRITE_TS=1 cargo test -p hqc-proto generated_ts`)"
    );
}

/// Every serde type of the crate derives `TS` and is in [`types!`], so none is left out of
/// the generated file.
#[test]
fn every_serde_type_is_listed() {
    let sources = [
        include_str!("api.rs"),
        include_str!("client_frame.rs"),
        include_str!("event.rs"),
        include_str!("frame.rs"),
        include_str!("mcp.rs"),
        include_str!("skills.rs"),
        include_str!("rules.rs"),
        include_str!("lookalike.rs"),
        include_str!("lib.rs"),
    ];
    let mut derived = Vec::new();
    for src in sources {
        let src = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            let serde_derive = t.starts_with("#[derive(")
                && lines[i..]
                    .iter()
                    .take_while(|l| !l.trim_end().ends_with(")]"))
                    .chain(lines[i..].iter().find(|l| l.trim_end().ends_with(")]")))
                    .any(|l| l.contains("Serialize"));
            if !serde_derive {
                continue;
            }
            let rest = &lines[i + 1..];
            let item = rest
                .iter()
                .find(|l| {
                    let l = l.trim_start();
                    l.starts_with("pub struct ")
                        || l.starts_with("pub enum ")
                        || l.starts_with("struct ")
                        || l.starts_with("enum ")
                })
                .unwrap();
            let name = item
                .trim_start()
                .trim_start_matches("pub ")
                .split_whitespace()
                .nth(1)
                .unwrap()
                .split(['<', '{', '('])
                .next()
                .unwrap()
                .to_string();
            let header_ends = rest.iter().position(|l| std::ptr::eq(*l, *item)).unwrap();
            assert!(
                rest[..header_ends]
                    .iter()
                    .any(|l| l.contains("#[cfg_attr(test, derive(ts_rs::TS))]")),
                "`{name}` is (de)serialized but does not derive TS: add \
                 `#[cfg_attr(test, derive(ts_rs::TS))]`"
            );
            derived.push(name);
        }
    }
    let (_, generated) = generate();
    let generated: HashSet<&str> = generated.iter().map(String::as_str).collect();
    let missing: Vec<&String> = derived
        .iter()
        .filter(|n| !generated.contains(n.as_str()))
        .collect();
    assert!(missing.is_empty(), "add to `types!` in ts.rs: {missing:?}");
}
