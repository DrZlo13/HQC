// Compile-time check that the client's types in proto.ts follow the wire types of
// crates/hqc-proto (wire.gen.ts, generated from Rust). `npm run typecheck` fails here when
// a field or an enum value is added, renamed or removed on one side only.
//
// For each pair, `Fields<Client, Wire, Ignored, ClientOnly>` must be `[never, never]`:
// - first, the client's fields the wire type does not have (a rename or removal in Rust,
//   or a typo here); `ClientOnly` names fields the parser derives itself;
// - second, the wire fields the client neither reads nor lists in `Ignored` (a new field in
//   Rust: read it in proto.ts, or say here that the client does not need it).
// `Values<Client, Wire>` must be `[never, never]`: the two sides know the same enum values.
//
// The runtime validation stays in proto.ts (the hub is only semi-trusted); these are types only.

import type * as A from './api';
import type * as P from './proto';
import type * as W from './wire.gen';

type KeysOf<T> = T extends unknown ? keyof T : never;
type Fields<Client, Wire, Ignored extends KeysOf<Wire> = never, ClientOnly extends PropertyKey = never> = [
  client_only: Exclude<KeysOf<Client>, KeysOf<Wire> | ClientOnly>,
  not_read: Exclude<KeysOf<Wire>, KeysOf<Client> | Ignored>,
];
// `unknown` stands for any value this build does not know, on either side (serde's `other`, the
// client's tolerant enums): it is no wire value of its own.
type Values<Client, Wire> = [
  client_only: Exclude<Client, Wire | 'unknown'>,
  not_known: Exclude<Wire, Client | 'unknown'>,
];
type Ok<_T extends [never, never]> = true;

/** A known event type's payload on the wire (the untagged unknown variant has `type: string`). */
type Known<K> = K extends { type: infer T } ? (string extends T ? never : K) : never;
type WireEventType = Known<W.EventKind>['type'];
type WirePayload<T extends WireEventType> = Extract<W.EventKind, { type: T }>['payload'];

// `system` also carries, flattened and optional, the fields of these two (`#[ts(skip)]` in
// event.rs: ts-rs cannot flatten an `Option`).
type WireSystem = WirePayload<'system'> & Partial<W.SessionForked> & Partial<W.ContextCompacted>;
type WirePayloads = { [T in WireEventType]: T extends 'system' ? WireSystem : WirePayload<T> };

/** Payload fields the client does not read, by event type. */
type PayloadIgnored = {
  // The usage page reads the models from the hub's report, the feed's line names the main one.
  usage: 'cost_models';
  // Not shown: the agent that passed in a room, where a fork of the transcript began.
  system: 'from_session_id' | keyof W.SessionForked;
  // The worker's own marks on the request (what it knew of the turn and of the call): the hub
  // routes by them, the card does not show them.
  'approval.request': 'approver_mode' | 'ask_rule' | 'safety_check';
};
type IgnoredOf<T> = T extends keyof PayloadIgnored ? PayloadIgnored[T] : never;

/** Payload fields the client reads that hqc-proto does not type yet, by event type. */
type PayloadClientOnly = {
  // The hub's card of an agent's `hqc_card` (SPEC 0.313) writes `card` into its request, that of
  // an agent's `hqc_api` (SPEC 0.314) `api`.
  'approval.request': 'card' | 'api';
};
type ClientOnlyOf<T> = T extends keyof PayloadClientOnly ? PayloadClientOnly[T] : never;

type PayloadFields = {
  [T in P.EventType]: T extends WireEventType
    ? Fields<P.PayloadByType[T], WirePayloads[T], IgnoredOf<T> & KeysOf<WirePayloads[T]>, ClientOnlyOf<T>>
    : [T, never];
}[P.EventType];

type AgentFields = 'model' | 'agent_config' | 'runtime' | 'acp_agent' | 'provider' | 'browser';
type SessionIgnored = 'auto_approve' | 'locked_by' | 'owner_id' | 'title_source' | 'wake_on_send';
type AgentIgnored = 'disallowed_tools' | 'process_state' | 'runtime_session_id' | 'start_failures' | 'system_prompt';

export type WireChecks = [
  Ok<Values<P.EventType, WireEventType>>,
  Ok<Values<P.MoveStep, W.MoveStep>>,
  Ok<PayloadFields extends [never, never] ? [never, never] : PayloadFields>,
  Ok<Fields<P.EventBase, Omit<W.Event, 'type' | 'payload'>>>,
  Ok<Fields<P.Author, W.Author>>,
  Ok<Fields<P.Chain, W.Chain>>,
  Ok<Fields<P.Reaction, W.Reaction>>,
  Ok<Fields<P.ReactionOption, W.ReactionOption>>,
  Ok<Fields<P.AgentReactionOption, W.AgentReactionOption>>,
  Ok<Fields<P.PeerReaction, W.PeerReaction>>,
  Ok<Fields<P.LiveSubagent, W.LiveSubagent>>,
  Ok<Fields<P.WorkflowProgress, W.WorkflowProgress>>,
  Ok<Fields<P.WorkflowAgent, W.WorkflowAgent>>,
  Ok<Fields<P.ApiRetry, W.ApiRetry>>,
  Ok<Fields<P.Activity, W.Activity>>,
  Ok<Fields<P.LiveSchedule, W.LiveSchedule>>,
  Ok<Fields<P.LiveCard, W.LiveCard>>,
  Ok<Fields<A.CardPress, W.CardPressRequest>>,
  Ok<Fields<P.ApprovalOption, W.ApprovalOption>>,
  Ok<Fields<P.OptionGrant, W.OptionGrant>>,
  Ok<Fields<P.SecretAsked, W.SecretAsk>>,
  Ok<Fields<P.RequestSubagent, W.RequestSubagent>>,
  Ok<Fields<P.ApproverRef, W.ApproverRef>>,
  Ok<Fields<P.RequestHandover, W.RequestHandover>>,
  Ok<Fields<NonNullable<P.PeerMessage['approval']>, W.PeerApproval>>,
  Ok<Fields<P.ApproverInfo, W.ApproverInfo>>,
  Ok<Fields<P.RuleSuggestion, W.RuleSuggestion>>,
  Ok<Fields<P.ClarifyQuestion, W.ClarifyQuestion>>,
  Ok<Fields<P.AgentTask, W.AgentTask>>,
  Ok<Fields<P.Patch, W.Patch>>,
  Ok<Fields<P.PatchHunk, W.PatchHunk>>,
  Ok<Fields<P.TaskUsage, W.TaskUsage>>,
  Ok<Fields<P.GoalNote, W.GoalStatus>>,
  Ok<Fields<P.SharedSecretNote, W.SharedSecret>>,
  Ok<Fields<P.McpServerStatus, W.McpServerStatus>>,
  Ok<Fields<P.HeldBy, W.HeldBy>>,
  Ok<Fields<P.SessionSummary, W.SessionSummary>>,
  Ok<Fields<P.WaitingSession, W.WaitingSession>>,
  Ok<Fields<P.OpenRequest, W.OpenRequest>>,
  Ok<Fields<P.Me, W.Me>>,
  Ok<Fields<P.VoiceInput, W.VoiceInput>>,
  // The client takes the fields of `agent` it needs up into the session.
  Ok<Fields<Omit<P.SessionInfo, AgentFields> & { agent: unknown }, W.Session, SessionIgnored>>,
  Ok<Fields<Pick<P.SessionInfo, AgentFields>, W.Agent, AgentIgnored>>,
  Ok<Fields<P.ProviderRef, W.ProviderRef>>,
  Ok<Fields<P.ModelProvider, W.ModelProvider, 'created_at' | 'updated_at'>>,
  Ok<Fields<P.McpServer, W.McpServer>>,
  Ok<Fields<P.LocalMcpServer, W.LocalMcpServer>>,
  Ok<Fields<P.McpServerList, W.McpServerList>>,
  Ok<Fields<P.Skill, W.Skill>>,
  Ok<Fields<P.SkillFile, W.SkillFile>>,
  Ok<Fields<P.SlashCommand, W.SlashCommand>>,
  Ok<Fields<P.SpawnedBy, W.SpawnedBy>>,
  Ok<Fields<P.SessionMove, W.SessionMove>>,
  Ok<Fields<P.SessionTrigger, W.SessionTrigger>>,
  Ok<Values<P.TriggerKind, W.TriggerKind>>,
  Ok<Fields<P.Schedule, W.Schedule, 'created_at' | 'owner_id' | 'updated_at'>>,
  Ok<Fields<P.AgentOption, W.AgentOption>>,
  Ok<Fields<P.SessionOrder, W.SessionOrder>>,
  Ok<Fields<P.SessionSection, W.SessionSection>>,
  Ok<Fields<P.Project, W.Project, 'owner_id' | 'updated_at'>>,
  Ok<Fields<P.ProjectIcon, W.ProjectIcon>>,
  Ok<Fields<P.Workspace, W.Workspace, 'updated_at'>>,
  Ok<Fields<P.WorkspaceInspection, W.WorkspaceInspectResult>>,
  Ok<Fields<P.WorkspaceRule, W.WorkspaceRule>>,
  Ok<Fields<P.WorkspacePermissions, W.InspectResult>>,
  Ok<Fields<P.RuleSource, W.RuleSource>>,
  Ok<Fields<P.CheckResult, W.CheckResult>>,
  Ok<Fields<P.DirEntry, W.DirEntry>>,
  Ok<Fields<P.Candidate, W.Candidate>>,
  // `error` is checked to be `workspace_conflict`; `message` is for people.
  Ok<Fields<P.WorkspaceConflict, W.WorkspaceConflict, 'error' | 'message'>>,
  Ok<Fields<P.SubagentHistory, W.SubagentHistoryResult>>,
  Ok<Fields<P.OwnMessage, W.OwnMessage>>,
  Ok<Fields<P.SearchHit, W.SearchHit>>,
  Ok<Fields<P.SearchCount, W.SearchCount>>,
  Ok<Fields<P.SearchCounts, W.SearchCounts>>,
  Ok<Fields<P.SearchPage, W.SearchPage>>,
  Ok<Fields<P.UsageReport, W.UsageReport>>,
  Ok<Values<P.UsageStep, W.UsageStep>>,
  Ok<Fields<P.UsageReport['projects'][number], W.UsageProject>>,
  Ok<Fields<P.UsageReport['sessions'][number], W.UsageSession>>,
  Ok<Fields<P.UsageCell, W.UsageCell>>,
  Ok<Fields<P.UsageModel, W.UsageModel>>,
  Ok<Fields<P.UsageReport['model_cells'][number], W.UsageModelCell>>,
  Ok<Fields<P.UsageReport['hours'][number], W.UsageHour>>,
  Ok<Fields<P.CostTokens, W.CostTokens>>,
  Ok<Fields<P.CostTokens, W.CostParts>>,
  Ok<Fields<P.FileHit, W.FileHit>>,
  Ok<Fields<P.FilePage, W.FilePage>>,
  Ok<Fields<P.EnrollInfo, W.EnrollInfo>>,
  Ok<Fields<P.ReplaceableWorker, W.ReplaceableWorker>>,
  Ok<Fields<P.EnrollConfirmed, W.EnrollConfirmed>>,
  Ok<Fields<P.PushMessage, W.PushMessage>>,
  Ok<Fields<P.Artifact, W.Artifact>>,
  Ok<Fields<P.ArtifactUrl, W.ArtifactUrl>>,
  Ok<Values<P.ClientFrame['type'], W.ClientFrame['type']>>,
  // `event.invalid` and `other` are the client's own: a bad event, a frame it does not know.
  Ok<Values<Exclude<P.ServerFrame['type'], 'event.invalid' | 'other'>, W.ServerFrame['type']>>,
  Ok<Fields<P.DeliveryChange, Omit<Extract<W.ServerFrame, { type: 'delivery' }>, 'type'>>>,
  Ok<Fields<Omit<Extract<P.ServerFrame, { type: 'card.state' }>, 'type'>, Omit<Extract<W.ServerFrame, { type: 'card.state' }>, 'type'>>>,
  Ok<Values<P.CardState, W.CardState>>,
  Ok<Values<P.SessionState, W.SessionState>>,
  Ok<Values<P.ApprovalCanonical, W.ApprovalCanonical>>,
  Ok<Values<P.GrantPlace, W.GrantPlace>>,
  Ok<Values<P.PolicyHint, W.PolicyHint>>,
  Ok<Values<P.CancelReason, W.CancelReason>>,
  Ok<Values<P.ClarifyAction, W.ClarifyAction>>,
  Ok<Values<P.PeerMode, W.PeerMode>>,
  Ok<Values<P.HandoverWhy, W.HandoverWhy>>,
  Ok<Values<P.ArtifactKind, W.ArtifactKind>>,
  Ok<Values<P.Delivery, W.Delivery>>,
  Ok<Values<P.ProcessState, W.ProcessState>>,
  Ok<Values<P.LockedBy, W.LockedBy>>,
  Ok<Values<P.PermissionMode, W.PermissionMode>>,
  Ok<Values<P.Theme, W.Theme>>,
  Ok<Values<P.LookName, W.Look>>,
  Ok<Values<P.FeedThinking, W.FeedThinking>>,
  Ok<Values<P.ProjectSort, W.ProjectSort>>,
  Ok<Values<P.ProjectColor, W.ProjectColor>>,
  Ok<Values<P.StartMode, W.StartMode>>,
  Ok<Values<P.LiveKind, W.LiveKind>>,
  Ok<Values<P.WorkflowAgentState, W.WorkflowAgentState>>,
  Ok<Values<P.AnswerInput, W.AnswerInput>>,
  Ok<Values<P.TaskStatus, W.TaskStatus>>,
  Ok<Values<P.RoomMode, W.RoomMode>>,
  Ok<Values<P.ListMode, W.SessionOrderMode>>,
  Ok<Values<P.WorkspaceState, W.WorkspaceState>>,
  Ok<Values<P.Verdict, W.Verdict>>,
  Ok<Fields<A.PutSessionOrder, W.PutSessionOrder>>,
  Ok<Fields<A.NewRoom, W.CreateRoomRequest>>,
  Ok<Fields<P.CreateSessionRequest, W.CreateSessionRequest>>,
  Ok<Fields<A.McpHeader, W.McpHeader>>,
  Ok<Fields<A.McpServerFields, W.McpServerRequest>>,
  Ok<Fields<A.ProviderFields, W.ProviderRequest>>,
  // `request_id` is the api call's own argument.
  Ok<Fields<A.SecretFields, W.SecretRequest, 'request_id'>>,
  Ok<Fields<A.VaultEntry, W.VaultEntry>>,
  Ok<Fields<A.WorkspaceKey, W.WorkspaceKey>>,
  Ok<Fields<A.LimitWindow, W.LimitWindow>>,
  Ok<Fields<A.EnvBinding, W.EnvBinding>>,
  Ok<Fields<A.ClaudeAuthStatus, W.ClaudeAuthStatus>>,
  Ok<Fields<A.ClaudeLoginDone, W.ClaudeLoginDone>>,
  // `reported_at` is the hub's, in its worker list (not in hqc-proto); the hub lists each
  // runtime's under its own key, without `runtime`.
  Ok<Fields<A.WorkerLimits, W.Limits, 'runtime', 'reported_at'>>,
  // `worker_id` is added by the hub's REST answer (the worker that probed).
  Ok<Fields<A.ProviderProbe, W.ProviderProbe, never, 'worker_id'>>,
];
