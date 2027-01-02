// The feed of a chat (T26): agent messages as text without a bubble, the user's in a bubble
// on the right (or, in the Compact look, a plate from the left edge and a mark in a
// gutter before every other item), runs of tool calls folded into groups, request cards,
// service lines. A message's time sits at the right end of its first line; its Copy
// and fork buttons, always shown, at the bottom right: at the right end of the usage line
// of an agent message that has one, else at the end of the text's last line (a reasoning folded
// holds them at the right end of its summary). One component per event type of SPEC §4; unknown
// and invalid events render as a collapsed row and never throw.

import type { SecretFields } from '../api';
import type { AppState } from '../app';
import { Fragment, type ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Activity, AgentTask, ClarifyAction, ClarifyAnswer, ClarifyQuestion, EventOf, FeedThinking, GoalNote, HqcEvent, ModelProvider, Reaction, SessionState, Usage, WorkflowAgent } from '../proto';
import type { InvalidEvent, Item, PendingMessage, Timeline } from '../timeline';
import type { ArtifactStore } from '../artifacts';
import { ModelName, modelMenuItems, type ModelChoice } from './agentSettings';
import { AttachmentView, ImageThumbs, MAX_RAW_OUTPUT, PendingAttachments, type ViewedArtifact } from './attachments';
import { ContextMenu } from './ContextMenu';
import { CardBlock, type CardHost } from './LiveCard';
import {
  argsText,
  artifactPage,
  askTarget,
  besideImages,
  between,
  buildFeed,
  callArgs,
  callChange,
  callLine,
  callPeek,
  callRows,
  cutJson,
  diffTasks,
  fieldsLine,
  groupDuration,
  groupState,
  isRecord,
  isSlashCommand,
  mergeTaskEffects,
  relativePaths,
  resultLine,
  subagentEnd,
  subagentState,
  subagentTask,
  subagentTool,
  workflowState,
  workflowSummary,
  workflowTitle,
  workflowWords,
  taskEffect,
  taskFolds,
  taskListAfter,
  taskMark,
  taskOneLine,
  taskParts,
  taskRowParts,
  taskStatusWord,
  taskTag,
  thoughtDuration,
  toolKind,
  toolLabel,
  type Block,
  type CallRow,
  type TaskCallRow,
  type TaskEffect,
  type TaskPart,
  type WorkflowPhase,
} from './feed';
import { useAction, useIsPhone, useNow, useRunUp } from './hooks';
import {
  IconAgent,
  IconWorkflow,
  IconArrowIn,
  IconArrowOut,
  IconAttach,
  IconBackground,
  IconBolt,
  IconCheck,
  IconChevron,
  IconClock,
  IconCross,
  IconFork,
  IconKey,
  IconList,
  IconQuestion,
  IconQuote,
  IconReply,
  IconRestore,
  IconSend,
  IconShield,
  IconStop,
  IconWarn,
} from './icons';
import {
  CANCEL_LABELS,
  LOG_LEVEL_LABELS,
  STATE_LABELS,
  SYSTEM_CODE_LABELS,
  SYSTEM_WARNING_CODES,
  activityLabel,
  compactionNote,
  elapsed,
  formatClock,
  formatCost,
  formatDay,
  formatDuration,
  formatTime,
  formatTokens,
  modelName,
  oneLine,
  count,
  thinkingLabel,
} from './labels';
import { activityOf, stats, Stats, tokens } from './LiveSubagents';
import { ChipsLine, CodeBlock, CopyButton, Markdown, markChips, markdownLine, markPlainRun, markPlain, Plain, safeHref, type TextMark } from './Markdown';
import { Writing } from './Mermaid';
import { SharedSecretCard } from './secrets';
import { ApproverLink, asker, CallArgs, ChangeCounts, isSecretRequest, PermissionBlock } from './permission';
import { QUOTE_LINE, selectionIn, withoutQuoteLines } from './selection';
import { PeerMessageBlock, ReplyFromBlock, ReplyToBlock, SentBlock } from './relay';
import { agentMarks, allMarks, takesReactions, splitMarks, ownMarks, reactable } from './reactions';

/** The session's model, for the offer under the runtime's reply to a model refusal (SPEC
 *  0.168): the one it has now, the providers its worker allows, the user's own model names, and `to`, which switches it as
 *  the chat's menu does and resolves to whether the hub took it. */
export interface ModelSwitch {
  model?: string;
  provider?: string;
  providers: ModelProvider[];
  models: string[];
  to(choice: ModelChoice): Promise<boolean>;
}

/** What cards need from the chat: lookups and actions. */
export interface FolderActions {
  /** The folder, as shown (`~/work/x`). */
  path: string;
  /** The folder's rules screen. */
  rulesHref: string;
  /** Saves hqc rules of the folder; rejects when the hub did not store them. */
  save(rules: string[]): Promise<void>;
}

/** An agent of a room as its posts show it. */
export interface RoomAgent {
  /** Its place among the room's agents. */
  index: number;
  /** Its session's current title. */
  name?: string;
  model?: string;
}

export interface ChatActions {
  timeline: Timeline;
  /** Keeps what is picked and typed on an open request's card (a question card's choices and
   *  text, a permission card's reply and edited folder rules) past leaving the chat; without it
   *  they live in the card only. */
  answerDrafts?: Pick<AppState, 'answerDraft' | 'setAnswerDraft'>;
  /** How the feed draws the agent's thinking (SPEC 0.295), the user's setting. */
  thinking: FeedThinking;
  /** Long answers folded to their first lines (SPEC 0.392), the device's setting: `newest` is the
   *  `seq` of the newest answer, which stays open. Absent: every answer whole. */
  collapse?: { newest?: number };
  approve(requestId: string, optionId: string, message?: string): Promise<void>;
  /** `action`: the person's choice on an MCP server's request. */
  answer(requestId: string, answers: Record<string, ClarifyAnswer>, action?: ClarifyAction): Promise<void>;
  /** Sends `text` to the session as the user's message; absent where the card is shown away
   *  from its session and where the session takes no input. */
  send?(text: string): void;
  resend(clientOpId: string): void;
  discard(clientOpId: string): void;
  /** The web page of the repository the session's folder is a clone of: `#123` in the owner's
   *  messages links into it. */
  repository?: string;
  /** Reconnects a failed MCP server of the session's agent (SPEC 0.416); rejects with the
   *  reason. Absent where the session takes none: a room, the service session, an archived one,
   *  while VS Code holds it, and where the card is shown away from its session. */
  reconnectMcp?(server: string): Promise<void>;
  /** Opens the artifact in a new tab; `download`: as an attachment. */
  openArtifact(id: string, download?: boolean): void;
  /** Shows an image or a Markdown text in the viewer over the chat; absent (the requests
   *  screen): they open as `openArtifact`. */
  viewArtifact?(a: ViewedArtifact): void;
  /** Metadata and signed links of artifacts; without it attachments are plain cards. */
  artifacts?: ArtifactStore;
  /** What the page of a live card that ended needs (SPEC 0.313); without it the card is its head. */
  cardHost?: CardHost;
  /** Wall clock, injectable for tests. */
  now?: () => number;
  /** The session's folder on the worker (absolute): a request touching a path outside it
   *  says so. */
  workspaceRoot?: string;
  /** The worker's service session (SPEC §10.2): its requests are the worker's own. */
  system?: boolean;
  /** The session's workspace (T48): "Allow in this folder" saves hqc rules into it; absent
   *  without a workspace, and where the card is shown away from its session. */
  folder?: FolderActions;
  /** The request whose card takes Enter and Esc. */
  hotkeyRequest?: string;
  /** The request shown as the bottom sheet on a phone: not drawn in the feed. */
  sheetRequest?: string;
  /** A session of the user by id or address, for the other side of a message between
   *  sessions (T51); undefined for a deleted or unknown one. */
  findSession?(ref: string): { id: string; address: string; title?: string } | undefined;
  /** In a room: the agent (its place among the room's agents, current title and model) whose
   *  session is `id`, whose post is shown as a chat message; absent outside a room. */
  roomAgent?(id: string): RoomAgent | undefined;
  /** The event at `seq` of session `sessionId`: a message this session sent there (T51). */
  peerMessage?(sessionId: string, seq: number): Promise<HqcEvent | undefined>;
  /** A new session with the conversation before this message of the user, the message in
   *  its input (SPEC §6 fork); absent where a session cannot fork. */
  fork?(event: EventOf<'user.message'>): void;
  /** A fork before this message of the user is under way: its time says so, and its fork
   *  button waits. */
  forking?(eventId: string): boolean;
  /** The project's quick messages (SPEC §6): `has` — the text is in the list, `add` puts it at
   *  the end and says a refusal itself; absent where the session has no project and where the
   *  card is shown away from its session. */
  quickMessages?: { has(text: string): boolean; add(text: string): Promise<void> };
  /** Gives the secret an agent's `hqc_secret` asks for (SPEC 0.147); absent where it cannot
   *  be given (the session's worker does not take secrets). */
  giveSecret?(requestId: string, f: SecretFields): Promise<void>;
  /** The value of a secret the agent shared (SPEC 0.346), fetched at the click of its Copy or
   *  Show button; absent in a worker's service session, which has no agent of the user's. */
  sharedSecret?(secretId: string): Promise<string>;
  /** The offer of another model under a refusal of the model (SPEC 0.168): absent where the
   *  chat header has no model pill to switch (a room, the service session, an archived one),
   *  and while VS Code holds the session — its message cannot be sent again from here. */
  modelSwitch?: ModelSwitch;
  /** Puts a text of the feed into the message being written as a quote; absent where there
   *  is no input (the Quote button over the input is not shown). */
  quote?(text: string): void;
  /** Takes the user's message that still waits for the agent back (SPEC 0.219): the bubble goes
   *  and its text and files return to the input; says a refusal itself. Absent where the
   *  session takes no input. */
  withdraw?(event: EventOf<'user.message'>): Promise<void>;
  /** Sends that message into the running turn at once (SPEC 0.219; Claude Code moves the call
   *  the agent is in to the background); says a refusal itself. Absent unless a turn runs. */
  sendNow?(event: EventOf<'user.message'>): Promise<void>;
  /** A turn of the session runs: a message that waits for its end says so. */
  turnRuns?: boolean;
  /** Sends the owner's reaction to a piece of a text of the feed (SPEC 0.303); absent where there
   *  is no input (an agent's text then takes no selection for one). */
  react?(reaction: Reaction): void;
  /** Takes the chat to the text a reaction is on, loading older history when it must. */
  reactionJump?(reaction: Reaction): void;
  /** A file's card got its record or its text, or failed to: what waits for it (a jump into the file,
   *  the feed keeping the opened card's head on screen) goes on. */
  fileReady?(): void;
}

export function ChatItems({ items, actions }: { items: Item[]; actions: ChatActions }) {
  return <FeedBlocks blocks={buildFeed(items, actions.timeline, actions.thinking)} actions={actions} />;
}

/** `swipe`: the messages in it are quoted by a swipe to the left (swipequote.ts): the chat's own
 *  feed, not the history of a subagent. `newFrom`: the block the line "New" stands above. */
export function FeedBlocks({ blocks, actions, swipe: swipeOn, newFrom }: { blocks: Block[]; actions: ChatActions; swipe?: boolean; newFrom?: Block }) {
  // `data-seq`: the first event of the block, for the jump to a search hit and to the source of a
  // quote (Chat).
  return (
    <>
      {blocks.flatMap((b) => {
        // The request on a phone's bottom sheet is not drawn here, nor its mark.
        const g: Gutter =
          b.kind === 'approval' && b.event.payload.request_id === actions.sheetRequest ? {} : gutter(b, actions);
        const swipe = !!swipeOn && !!actions.quote && swipeable(b);
        const drawn = (
          <div key={b.key} class={`feed-block${g.full ? ' feed-full' : ''}${swipe ? ' feed-swipe' : ''}`} data-seq={blockSeq(b)}>
            <BlockView block={b} actions={actions} />
            {/* After the block, so a fold's open state turns its chevron (styles.css). */}
            {g.mark}
            {/* What comes out at the right of a message pulled to the left (swipequote.ts). */}
            {swipe && (
              <span class="feed-swipe-icon" aria-hidden="true">
                <IconQuote size={18} />
              </span>
            )}
          </div>
        );
        // Its word is the style's (styles.css), not text of the feed: a selection, a copy and the
        // offsets of a reaction never have it. Beside the block, not in it: a swipe does not move it.
        return b === newFrom ? [<div key="new" class="feed-new" role="separator" aria-label="New" />, drawn] : [drawn];
      })}
    </>
  );
}

/** Whether a swipe to the left quotes the block (swipequote.ts): the agent's answer, the user's
 *  own message with words of their own, a message of another session or a post of a room. */
function swipeable(b: Block): boolean {
  if (b.kind === 'agent' || b.kind === 'reply-to') return true;
  if (b.kind !== 'item' || b.item.kind !== 'event') return false;
  const e = b.item.event;
  switch (e.type) {
    case 'user.message':
      // A reaction is a line, not a message to quote.
      return !e.payload.reaction && withoutQuoteLines(e.payload.text).trim() !== '';
    case 'peer.message':
      // Another session's reaction is a line, as the owner's is.
      return e.payload.mode !== 'reaction' && e.payload.text.trim() !== '';
    default:
      return false;
  }
}

interface Gutter {
  mark?: ComponentChildren;
  full?: boolean;
}

const mark = (kind: string, icon: ComponentChildren) => (
  <span class={`feed-mark feed-mark-${kind}`} aria-hidden="true">
    {icon}
  </span>
);

/** A request's mark: the icon its card shows in the other looks, which the Compact feed hides
 *  from the card's head (styles.css). */
const permMark = (e: EventOf<'approval.request'>) =>
  mark('perm', isSecretRequest(e) ? <IconKey size={14} /> : <IconShield size={14} />);

/** The block's mark in the gutter of the one-column feed (the Compact look,
 *  shown by styles.css only there): a grey dot for the agent's text, the state of a run of
 *  tools or of a subagent (a grey dot for one in the background), an arrow for a message
 *  between sessions, a shield for a permission request (a key for a secret), a question for
 *  the agent's questions, a clip for a file, a chevron for what folds. The user's messages and
 *  the service lines between hairlines have none and span the feed (`full`). */
function gutter(b: Block, actions: ChatActions): Gutter {
  const timeline = actions.timeline;
  switch (b.kind) {
    case 'agent':
      return { mark: mark('dot', <span class="feed-dot" />) };
    case 'tools': {
      const state = groupState(b.rows);
      if (state === 'running') return { mark: mark('running', <span class="pulse-dot" />) };
      // A run of thinking only (folded) folds as a thinking does.
      if (!callRows(b.rows).length) return { mark: mark('fold', <IconChevron size={12} />) };
      // A call its turn left without a result is marked as a failed one, as the VS Code tab does.
      return { mark: state === 'ok' ? mark('ok', <IconCheck size={13} />) : mark('error', <IconCross size={13} />) };
    }
    case 'tasks':
      return { mark: mark('fold', <IconChevron size={12} />) };
    case 'subagent':
    case 'workflow': {
      const { state } =
        b.kind === 'subagent' ? subagentState(b.call, b.result, timeline) : workflowState(b.call, b.result, timeline).state;
      if (state === 'running') return { mark: mark('running', <span class="pulse-dot" />) };
      if (state === 'background') return { mark: mark('dot', <span class="feed-dot" />) };
      if (state === 'done') return { mark: mark('ok', <IconCheck size={13} />) };
      return { mark: mark('error', <IconCross size={13} />) };
    }
    case 'subagent-end':
      return subagentEnd(b.call, b.end).state === 'done'
        ? { mark: mark('ok', <IconCheck size={13} />) }
        : { mark: mark('error', <IconCross size={13} />) };
    case 'task':
      return taskFolds(b.event.payload.text, b.files) ? { mark: mark('fold', <IconChevron size={12} />) } : { full: true };
    case 'script-calls':
      // One call is a plain service line, from two they fold.
      return b.events.length > 1 ? { mark: mark('fold', <IconChevron size={12} />) } : { full: true };
    case 'sent':
    case 'reply-to':
      return { mark: mark('relay', <IconArrowOut />) };
    case 'reply-from':
      return { mark: mark('relay', <IconArrowIn />) };
    case 'approval':
      return { mark: permMark(b.event) };
    case 'item': {
      const it = b.item;
      if (it.kind === 'pending') return { full: true };
      if (it.kind === 'invalid') return {};
      const e = it.event;
      switch (e.type) {
        case 'user.message':
          return { full: true };
        case 'agent.message':
          return e.payload.runtime ? { full: true } : { mark: mark('dot', <span class="feed-dot" />) };
        case 'agent.delta':
          // The thinking being written is marked as the `agent.thinking` it becomes.
          if (e.payload.thinking) return { mark: mark('fold', <IconChevron size={12} />) };
          return { mark: mark('dot', <span class="feed-dot" />) };
        case 'agent.thinking':
          return { mark: mark('fold', <IconChevron size={12} />) };
        case 'approval.request':
          return { mark: permMark(e) };
        case 'clarify.request':
          return { mark: mark('ask', <IconQuestion />) };
        case 'attachment':
          return { mark: mark('file', <IconAttach size={14} />) };
        case 'peer.message':
          // An agent's post in its room is a message of the room, marked as an agent's text.
          return actions.roomAgent?.(e.payload.from_session_id) ? { mark: mark('dot', <span class="feed-dot" />) } : { mark: mark('relay', <IconArrowIn />) };
        case 'system':
          return { full: true };
        case 'unknown':
          return {};
        default:
          // The answer to a request and the other service lines.
          return { full: true };
      }
    }
  }
}

export function blockSeq(b: Block): number | undefined {
  switch (b.kind) {
    case 'agent':
    case 'approval':
    case 'reply-to':
    case 'task':
      return b.event.seq;
    case 'script-calls':
      return b.events[0].seq;
    case 'sent':
    case 'reply-from':
      return (b.kind === 'sent' ? b.call : b.result).seq;
    case 'subagent':
    case 'workflow':
      return b.call.seq;
    case 'subagent-end':
      return b.end.seq;
    case 'tools':
    case 'tasks': {
      const first = b.rows[0];
      const row = first?.kind === 'call' ? (first.call ?? first.result) : first?.event;
      return row?.seq;
    }
    case 'item':
      return b.item.kind === 'event' ? b.item.event.seq : undefined;
  }
}

/** The index in `blocks` of the block that draws the event `seq`: the block that starts at it
 *  (a reply and the subagent's report are each in two blocks, and the one that starts at the
 *  event is the one that shows its text), else the block that holds it among its own events (an
 *  answer's usage, a request's call and its result, the sends and files of a reply, the rows of a
 *  group of calls); undefined when none does (a hidden event). `question`: the `event_id` of the
 *  side question when the event is its answer, which is drawn in the question's block. */
export function drawingBlock(blocks: readonly Block[], seq: number, question?: string): number | undefined {
  const is = (e: { seq?: number } | undefined) => e?.seq === seq;
  const starts = blocks.findIndex((b) => blockSeq(b) === seq);
  if (starts >= 0) return starts;
  const i = blocks.findIndex((b) => {
    switch (b.kind) {
      case 'agent':
        return is(b.event) || is(b.usage);
      case 'approval':
        return is(b.event) || is(b.call) || is(b.result);
      case 'reply-to':
        return is(b.event) || is(b.question) || b.files.some(is) || b.sends.some((s) => is(s.call) || is(s.result));
      case 'sent':
      case 'subagent':
      case 'workflow':
        return is(b.call) || is(b.result);
      case 'reply-from':
        return is(b.call) || is(b.result);
      case 'subagent-end':
        return is(b.end);
      case 'task':
        return is(b.event) || b.files.some(is);
      case 'script-calls':
        return b.events.some(is);
      case 'tools':
      case 'tasks':
        return b.rows.some((r) => (r.kind === 'call' ? is(r.call) || is(r.result) : is(r.event)));
      case 'item':
        return b.item.kind === 'event' && (is(b.item.event) || (question !== undefined && b.item.event.event_id === question));
    }
  });
  return i < 0 ? undefined : i;
}

/** What came while the owner was away: the events after `after`, the last one they had read, up to
 *  `upTo`, the last one before they were back. */
export interface News {
  after: number;
  upTo: number;
}

/** The index in `blocks` of the block the line "New" stands above: the first that starts in `news`
 *  and shows something the owner has not written; undefined when none does. The request on a phone's
 *  bottom sheet (`sheetRequest`) is not drawn in the feed. */
export function firstNew(blocks: readonly Block[], news: News, timeline: Timeline, sheetRequest?: string): number | undefined {
  const i = blocks.findIndex((b) => {
    const seq = blockSeq(b);
    if (seq === undefined || seq <= news.after || seq > news.upTo) return false;
    if (b.kind === 'approval' && b.event.payload.request_id === sheetRequest) return false;
    return b.kind !== 'item' || b.item.kind !== 'event' || !(ownMessage(b.item.event) || onRequestCard(b.item.event, timeline));
  });
  return i < 0 ? undefined : i;
}

/** A message the owner wrote: the text answer to a permission request, or a `user.message` typed in
 *  the input (`human`) or in VS Code. That one has no mark and is told as the hub's `own_messages`
 *  tells it (SPEC §6), from what the hub writes itself: an agent's call, a run of a schedule or a
 *  trigger, a note. */
function ownMessage(e: HqcEvent): boolean {
  if (e.type !== 'user.message') return textAnswer(e);
  const p = e.payload;
  return !!p.human || !(e.chain || p.schedule_id || p.trigger_id || p.text.startsWith('[hqc'));
}

/** A text answer to a permission request is the user's message (SPEC §10.1); an approver's is not
 *  (SPEC 0.300). */
function textAnswer(e: HqcEvent): boolean {
  return e.type === 'approval.response' && !!e.payload.message && e.payload.by !== 'approver';
}

/** An answer to a request or its cancellation that the request's card shows: nothing is drawn in
 *  its own place. Without the request (not loaded) it is a line. */
function onRequestCard(e: HqcEvent, timeline: Timeline): boolean {
  switch (e.type) {
    case 'approval.response':
      return !textAnswer(e) && !!timeline.request(e.payload.request_id);
    case 'approval.cancel':
    case 'clarify.cancel':
    case 'clarify.response':
      return !!timeline.request(e.payload.request_id);
    default:
      return false;
  }
}

function BlockView({ block, actions }: { block: Block; actions: ChatActions }) {
  switch (block.kind) {
    case 'agent':
      return <AgentMessage event={block.event} usage={block.usage} actions={actions} />;
    case 'tools':
      return <ToolGroup block={block} actions={actions} />;
    case 'tasks':
      return <TasksBlock block={block} actions={actions} />;
    case 'subagent':
      return <SubagentCard block={block} actions={actions} />;
    case 'workflow':
      return <WorkflowCard block={block} actions={actions} />;
    case 'subagent-end':
      return <SubagentEndCard block={block} actions={actions} />;
    case 'task':
      return <TaskNotification note={block.event.payload} seq={block.event.seq} files={block.files} actions={actions} />;
    case 'script-calls':
      return <ScriptCalls events={block.events} actions={actions} />;
    case 'sent':
      return <SentBlock block={block} actions={actions} />;
    case 'reply-from':
      return <ReplyFromBlock block={block} actions={actions} />;
    case 'reply-to':
      return <ReplyToBlock block={block} actions={actions} />;
    case 'approval':
      if (block.event.payload.request_id === actions.sheetRequest) return null;
      return <PermissionBlock event={block.event} call={block.call} result={block.result} actions={actions} />;
    case 'item': {
      const it = block.item;
      switch (it.kind) {
        case 'event':
          return <EventView event={it.event} actions={actions} queued={it.queued} />;
        case 'invalid':
          return <InvalidCard invalid={it.invalid} />;
        case 'pending':
          return <PendingBubble pending={it.pending} actions={actions} />;
      }
    }
  }
}

/** The "requests only" filter of the service session (SPEC §10.2): the request cards,
 *  which show their own answer or cancellation. */
export function onlyRequests(items: Item[]): Item[] {
  return items.filter(
    (it) => it.kind === 'event' && (it.event.type === 'approval.request' || it.event.type === 'clarify.request'),
  );
}

/** How long a call runs (`Timeline.runSince`) before the activity line names it (SPEC §17.1):
 *  the agent's quick calls (a Read, a grep) would swap the line for a moment each. */
const CALL_SHOWN_AFTER_MS = 2000;

/** Whether `ActivityLine` has a row for the session (SPEC §17.1): a turn is on, input waits, or
 *  the session waits for an approval that is not an open request of the feed. */
export function activityShown(state: SessionState, timeline: Timeline): boolean {
  return state === 'running' || state === 'queued' || (state === 'waiting' && timeline.openRequests().length === 0);
}

/** The main agent's row of the live block above the input (SPEC §6, §17.1), its first: what
 *  the session is doing while a turn is on or input waits. "Main agent: " and the running
 *  command with its run time ("Command: " and what the agent says a shell command does, its first
 *  line without that; otherwise "Running <tool>"); a command or subagent the runtime runs in the foreground (`foreground`, the
 *  session's `foreground_calls`) gets "Run in background", which calls `onBackground` with its
 *  `call_id`. With no command running, what the agent waits on (`activity`, the session's)
 *  stands instead of "Working", and instead of "Input queued" too. In a room each working agent
 *  has a row of its own, led by its `name` in place of "Main agent: ". It is a list item of
 *  `LiveSubagents`' list. */
export function ActivityLine({
  state,
  timeline,
  runtime,
  name,
  now,
  root,
  foreground,
  activity,
  onBackground,
  approverTitle,
}: {
  state: SessionState;
  timeline: Timeline;
  /** The session's runtime; absent: Claude Code. */
  runtime?: string;
  name?: string;
  /** The title of the approver session `id`, for "Waiting for <title>"; its address without it
   *  (SPEC 0.300). */
  approverTitle?: (id: string) => string | undefined;
  now?: () => number;
  /** The session's folder: paths under it are shown relative to it, as in the feed. */
  root?: string;
  foreground?: string[];
  activity?: Activity;
  onBackground?: (callId: string) => void;
}) {
  const inOrder = !runtime || runtime === 'claude_code';
  const call = state === 'running' ? timeline.runningCall(inOrder) : undefined;
  const t = useNow(1000, !!call, now);
  const ran = call ? t - timeline.runSince(call, inOrder) : 0;
  // Input waits while the agent is busy before it takes it: Claude Code echoes an input only
  // after the auto-compaction it runs first, so no turn is open yet (SPEC §17.1). The row then
  // says what the agent does, as a running one.
  const busy = state === 'running' || (state === 'queued' && !!activity);
  // An estimate comes every couple of seconds; it runs up between them (SPEC §17.1).
  const counted = activity?.kind === 'thinking' || activity?.kind === 'writing' ? activity : undefined;
  const tokens = useRunUp(busy ? counted?.estimated_tokens : undefined, now);
  if (!activityShown(state, timeline)) return null;
  const who = name ? <span class="live-agents-kind">{name} · </span> : undefined;
  const lead = who ?? <span class="live-agents-kind">Main agent: </span>;
  let body: ComponentChildren;
  let right = '';
  let callId: string | undefined;
  const tone = busy ? '' : ` live-agents-lead-${state}`;
  // A request of the agent itself that an approver decides: the owner sees no card, only this.
  const approver = timeline.requestsAtApprover().find((r) => !r.payload.subagent)?.payload.approver;
  if (approver && (state === 'running' || state === 'waiting')) {
    body = (
      <>
        {lead}
        <span class="live-agents-lead">Waiting for {approverTitle?.(approver.session_id) || approver.address}</span>
      </>
    );
  } else if (call && ran >= CALL_SHOWN_AFTER_MS) {
    const asked = askTarget(call.payload.tool, call.payload.args_preview);
    right = elapsed(ran);
    if (asked !== undefined) {
      // `hqc_ask` waits for another session's final answer (SPEC §7.1).
      body = (
        <>
          {lead}
          <span class="live-agents-lead">{asked ? `Waiting for a reply from ${asked}` : 'Waiting for a reply'}</span>
        </>
      );
    } else {
      const line = callLine(call.payload.tool, call.payload.args_preview);
      const text = line.about ?? relativePaths(line.text, root);
      callId = call.payload.call_id;
      body =
        line.shell && text ? (
          <>
            {who}
            <span class="live-agents-kind">Command: </span>
            <span class="live-agents-task">{text}</span>
          </>
        ) : (
          <>
            {lead}
            <span class="live-agents-lead">{['Running', toolLabel(call.payload.tool), text].filter(Boolean).join(' ')}</span>
          </>
        );
    }
  } else {
    const shown = counted && tokens !== undefined ? { ...counted, estimated_tokens: tokens } : activity;
    const label = busy ? (shown ? activityLabel(shown) : 'Working') : state === 'queued' ? 'Input queued' : 'Waiting for approval';
    body = (
      <>
        {lead}
        <span class="live-agents-lead">{label}</span>
      </>
    );
  }
  return (
    <li>
      <div class="live-agents-row" role="status" aria-live="polite">
        <span class={`pulse-dot live-agents-dot ${busy ? '' : 'live-agents-dot-still'}`} aria-hidden="true" />
        <span class={`live-agents-what${tone}`}>{body}</span>
        <span class="live-agents-stats">{right}</span>
        {onBackground && callId && foreground?.includes(callId) && (
          <button
            type="button"
            class="icon-btn live-agents-stop live-agents-background"
            aria-label="Run in background"
            title="Run in background"
            onClick={() => onBackground(callId!)}
          >
            <IconBackground size={12} />
          </button>
        )}
      </div>
    </li>
  );
}

/** `queued`: an input waiting for a turn of its own (`Item.queued`). */
export function EventView({ event, actions, queued }: { event: HqcEvent; actions: ChatActions; queued?: boolean }) {
  if (onRequestCard(event, actions.timeline)) return null;
  switch (event.type) {
    case 'user.message':
      return event.payload.reaction ? (
        <ReactionLine reaction={event.payload.reaction} ts={event.ts} delivery={event.delivery} quiet={event.payload.quiet} queued={queued} actions={actions} />
      ) : (
        <UserMessage event={event} actions={actions} queued={queued} />
      );
    case 'agent.delta':
      if (event.payload.thinking) return <Thinking event={event} actions={actions} />;
      return <StreamingMessage text={event.payload.text} />;
    case 'subagents.live':
    case 'schedules.live':
      // Above the input (LiveSubagents), never in the feed.
      return null;
    case 'agent.message':
      // A reply Claude Code wrote itself (an API error, "Credit balance is too low"): a
      // service line, not the agent's text.
      if (event.payload.runtime && event.payload.refusal) return <RefusalLine event={event} actions={actions} />;
      if (event.payload.runtime)
        return (
          <Line kind="system line-runtime" rx={reactable(actions, event.seq)}>
            <RuntimeText event={event} actions={actions} />
          </Line>
        );
      return <AgentMessage event={event} actions={actions} />;
    case 'agent.thinking':
      return <Thinking event={event} actions={actions} />;
    case 'tool.call':
    case 'tool.result':
      // Drawn in tool groups (feed.ts).
      return null;
    case 'approval.request':
      return <PermissionBlock event={event} actions={actions} />;
    case 'approval.response': {
      const p = event.payload;
      if (textAnswer(event)) return <TextAnswer event={event} actions={actions} />;
      if (p.by === 'approver' && p.approver) {
        return (
          <Line kind="approval" rx={reactable(actions, event.seq)}>
            Answered by <ApproverLink approver={p.approver} />
            {p.message ? (
              <>
                {': '}
                <Plain tag="span" text={p.message} rxText={event.seq} marks={ownMarks(actions, event.seq)} />
              </>
            ) : p.stopped ? (
              ': stopped'
            ) : (
              `: ${p.option_id}`
            )}
          </Line>
        );
      }
      return <Line kind="approval">Answer to the request: {p.option_id}</Line>;
    }
    case 'approval.handover':
      // The request it hands over is a card (feed.ts).
      return null;
    case 'approval.cancel':
    case 'clarify.cancel':
      return (
        <Line kind="cancel">
          {event.type === 'approval.cancel' ? 'Permission request' : 'Question'} cancelled:{' '}
          {CANCEL_LABELS[event.payload.reason]}
        </Line>
      );
    case 'clarify.request':
      return <ClarifyCard event={event} actions={actions} />;
    case 'clarify.response':
      return <Line kind="approval">{event.payload.action === 'decline' ? 'Not answered' : 'Answers sent'}</Line>;
    case 'attachment':
      return (
        <AttachmentView
          id={event.payload.artifact_id}
          kind={event.payload.kind}
          name={event.payload.name}
          caption={event.payload.caption}
          seq={event.seq}
          actions={actions}
        />
      );
    case 'peer.message':
      return <PeerMessageBlock event={event} actions={actions} queued={queued} />;
    case 'side.question':
      return <SideQuestion event={event} actions={actions} />;
    case 'side.answer':
      // Drawn in its question's block; the timeline gives no item for it.
      return null;
    case 'card':
      return <CardBlock start={event.payload} end={actions.timeline.cardEnd(event.payload.card_id)?.payload} host={actions.cardHost} />;
    case 'card.ended':
      // Drawn in the block of the card's start; the timeline gives no item for it.
      return null;
    case 'card.state':
      // The hub sends the values as a frame of their own (`card.state`), never as an event.
    case 'agent.reaction':
      // A mark on the message it is on (SPEC 0.311); the timeline gives no item for it.
      return null;
    case 'usage':
      return (
        <div class="line line-usage">
          {/* One inline box between the line's rules: as flex items the parts would each wrap. */}
          <span class="usage">
            <UsageParts usage={event} />
          </span>
        </div>
      );
    case 'status':
      // The state is in the header and the activity line; only an error with a reason
      // is worth a line of its own.
      if (event.payload.state !== 'error' || !event.payload.detail) return null;
      return (
        <Line kind="status state-error" rx={reactable(actions, event.seq)}>
          {STATE_LABELS.error} · <Plain tag="span" text={event.payload.detail} rxText={event.seq} marks={ownMarks(actions, event.seq)} />
        </Line>
      );
    case 'system':
      return <SystemLine event={event} now={actions.now} actions={actions} />;
    case 'unknown':
      return (
        <details class="card card-unknown">
          <summary>Unknown event · {event.wire_type}</summary>
          <pre class="pre">{JSON.stringify(event.payload, null, 2)}</pre>
        </details>
      );
  }
}

/** A side question the owner asked the agent and its answer (SPEC 0.232): one muted block, no
 *  message to or from the agent. "Answering…" until the answer comes; the answer as Markdown,
 *  or the reason there is none. */
function SideQuestion({ event, actions }: { event: EventOf<'side.question'>; actions: ChatActions }) {
  const answered = actions.timeline.sideAnswerFor(event.event_id);
  const answer = answered?.payload;
  const waiting = !answer;
  return (
    <div class="card side-question">
      <div class="side-question-head">Side question</div>
      <Plain class="side-ask" text={event.payload.text} rxText={event.seq} rxHolder={takesReactions(actions, event.seq)} marks={ownMarks(actions, event.seq)} />
      {waiting && (
        <div class="side-answer side-wait" role="status">
          Answering…
        </div>
      )}
      {answer?.text !== undefined && (
        <Markdown class="side-answer" text={answer.text} marks={ownMarks(actions, answered!.seq)} rxText={answered!.seq} rxHolder={takesReactions(actions, answered!.seq)} />
      )}
      {answer && answer.text === undefined && <div class="side-answer side-error">{answer.error ?? 'No answer'}</div>}
    </div>
  );
}

/** A service line between hairlines; the creation of the session says when; a warning
 *  (a forked transcript, SPEC §9.3) gets an icon. */
function SystemLine({ event, now, actions }: { event: EventOf<'system'>; now?: () => number; actions: ChatActions }) {
  const p = event.payload;
  if (p.code === 'worker_log') return <WorkerLogLine event={event} />;
  // A compaction with the runtime's summary folds it; one without (older events carry the
  // fixed text) is text as is. Either says how it came and what it freed when the runtime did.
  if (p.code === 'context_compacted') {
    const note = compactionNote(p);
    if (p.text && p.text !== 'Context compacted') return <CompactionSummary text={p.text} note={note} seq={event.seq} actions={actions} />;
    return (
      <Line kind={`system line-system-${p.code}`}>
        {p.text || 'Context compacted'}
        {note}
      </Line>
    );
  }
  if (p.code === 'goal' && p.goal) return <GoalLine text={p.text} goal={p.goal} seq={event.seq} actions={actions} />;
  if (p.code === 'secret_shared' && p.shared_secret) return <SharedSecretCard secret={p.shared_secret} read={actions.sharedSecret} />;
  const caption = SYSTEM_CODE_LABELS[p.code];
  const warning = SYSTEM_WARNING_CODES.has(p.code);
  const rx = reactable(actions, event.seq);
  const kind = `system line-system-${p.code}${warning ? ' line-warning' : ''}`;
  if (p.code === 'session_created') {
    const when = formatDay(event.ts, now?.() ?? Date.now());
    return (
      <Line kind={kind}>
        {p.text === 'Session created' ? `Session started ${when}` : `${p.text} · ${when}`}
      </Line>
    );
  }
  // The worker's Claude Code is signed out (SPEC 0.185): its sign-in is in Settings → Workers.
  if (p.code === 'claude_signed_out') {
    return (
      <Line kind={kind} rx={rx}>
        <span class="warn-icon" role="img" aria-label="Warning">
          <IconWarn />
        </span>
        <Markdown text={p.text} marks={ownMarks(actions, event.seq)} rxText={event.seq} />
        <a class="btn btn-small line-sign-in" href="#/settings/workers">
          Sign in
        </a>
      </Line>
    );
  }
  const offered = actions.reconnectMcp ? reconnectable(event.seq, p, actions.timeline) : [];
  return (
    <Line kind={caption ? kind : 'system'} rx={rx}>
      {warning && (
        <span class="warn-icon" role="img" aria-label="Warning">
          <IconWarn />
        </span>
      )}
      {caption && <b>{caption}</b>}
      <Markdown text={p.text} marks={ownMarks(actions, event.seq)} rxText={event.seq} />
      {offered.length > 0 && <McpReconnect servers={offered} reconnect={actions.reconnectMcp!} />}
    </Line>
  );
}

/** The servers that get "Reconnect" at the line `p` at `seq`. A line of the servers not
 *  connected is the whole list of its time, so only the newest one has them: its `failed`
 *  servers but those a later line says are connected. */
function reconnectable(seq: number | undefined, p: EventOf<'system'>['payload'], timeline: Timeline): string[] {
  if (p.code !== 'mcp_not_connected') return [];
  const failed = (p.mcp_servers ?? []).filter((s) => s.status === 'failed').map((s) => s.name);
  if (!failed.length) return [];
  const connected = new Set<string>();
  const items = timeline.items();
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.kind !== 'event' || it.event.type !== 'system') continue;
    const later = it.event.payload;
    if (later.code === 'mcp_not_connected') return it.event.seq === seq ? failed.filter((name) => !connected.has(name)) : [];
    if (later.code === 'mcp_server_status') for (const s of later.mcp_servers ?? []) if (s.status === 'connected') connected.add(s.name);
  }
  return [];
}

/** "Reconnect <name>" for each of `servers`, one reconnect at a time, and why the last one failed,
 *  while its server still has a button: another window may have reconnected it. */
function McpReconnect({ servers, reconnect }: { servers: string[]; reconnect(server: string): Promise<void> }) {
  const { busy, error, run } = useAction();
  const [pressed, setPressed] = useState<string>();
  return (
    <>
      {servers.map((server) => (
        <button
          key={server}
          type="button"
          class="btn btn-small btn-outline"
          disabled={busy}
          onClick={() =>
            run(() => {
              setPressed(server);
              return reconnect(server);
            })
          }
        >
          {busy && pressed === server ? `Reconnecting ${server}…` : `Reconnect ${server}`}
        </button>
      ))}
      {error && pressed && servers.includes(pressed) && (
        <span class="line-mcp-error" role="alert">
          {error}
        </span>
      )}
    </>
  );
}

/** What a goal's end says it took, `55s · 3 checks · 918 tokens`: only what the runtime told. */
export function goalNote(g: GoalNote): string {
  const parts: string[] = [];
  if (g.duration_ms !== undefined) parts.push(elapsed(g.duration_ms));
  if (g.checks !== undefined) parts.push(count(g.checks, 'check'));
  if (g.tokens !== undefined) parts.push(`${formatTokens(g.tokens)} tokens`);
  return parts.join(' · ');
}

/** The runtime's own lines about a `/goal` (SPEC 0.218): achieved, with what it took; each check
 *  that said "not yet", dim; given up, as a warning with the reason under it. A goal set or
 *  cleared has no line (feed.ts). */
function GoalLine({ text, goal, seq, actions }: { text: string; goal: GoalNote; seq: number | undefined; actions: ChatActions }) {
  const note = goalNote(goal);
  const rx = reactable(actions, seq);
  // The words of the line, whichever the runtime gave or this one says in their place, and the
  // reason of a goal given up: two texts of the event.
  const words = text || (goal.state === 'met' ? 'Goal achieved' : goal.state === 'failed' ? 'Goal could not be achieved' : 'Goal not yet met… continuing');
  const [wordsMarks, reasonMarks] = splitMarks(ownMarks(actions, seq), [{ text: words }, { text: goal.state === 'failed' ? goal.reason ?? '' : '' }]);
  const said = <Plain tag="span" text={words} rxText={seq} marks={wordsMarks} />;
  const dim = note ? <span class="goal-note"> ({note})</span> : null;
  switch (goal.state) {
    case 'met':
      return (
        <Line kind="system line-system-goal line-goal-met" rx={rx}>
          <b>{said}</b>
          {dim}
        </Line>
      );
    case 'failed':
      return (
        <Line kind="system line-system-goal line-warning line-goal-failed" rx={rx}>
          <span class="warn-icon" role="img" aria-label="Warning">
            <IconWarn />
          </span>
          {said}
          {dim}
          {goal.reason && (
            <span class="goal-reason">
              <Plain tag="span" text={goal.reason} rxText={seq} marks={reasonMarks} />
            </span>
          )}
        </Line>
      );
    default:
      return (
        <Line kind="system line-system-goal line-goal-unmet" rx={rx}>
          {said}
        </Line>
      );
  }
}

/** How a background task ended, in its line's label (SPEC §6, since 0.181): `status` as the
 *  runtime says it; a task that completed, or says nothing, is only "Background task". */
const TASK_END_LABELS = new Map([
  ['failed', 'Background task failed ·'],
  ['stopped', 'Background task stopped ·'],
]);

/** A background task's notification: "Background task ·" ("Background task failed ·",
 *  "… stopped ·" by its `status`) and its text, without Markdown marks, dimmed in italics like
 *  the Thinking line's start of its text, then what it spent, when the runtime says, as the
 *  subagents' row above the input has it (on a phone the token count and the run time). A text of
 *  one line is shown whole, wrapping, and is a plain line unless the worker uploaded the task's
 *  output file (SPEC §8.1); then the line folds, and open it shows the file alone. A longer
 *  text is cut where its first line ends (a first line alone, often a heading like
 *  "### Summary", read as the whole message); open, it is Markdown, then the file. The file is
 *  its text as raw text when it is small, else a card as any attachment. */
function TaskNotification({
  note,
  seq,
  files,
  actions,
}: {
  note: EventOf<'system'>['payload'];
  /** The `seq` of the notification's event: its open text takes reactions (SPEC 0.330) when it runs
   *  over several lines; a text of one line is shown whole, with no open text to react on. */
  seq: number | undefined;
  /** The output file the worker uploaded after the task ended (SPEC §8.1), drawn inside the
   *  open line; empty when none came after it. */
  files: EventOf<'attachment'>[];
  actions: ChatActions;
}) {
  const { text, usage } = note;
  const folds = taskFolds(text, files);
  const lone = taskOneLine(text);
  // The feed renders again on every streamed piece; the text is parsed once. A report runs to
  // tens of KB, and its first 2000 characters are wider than any window.
  const peek = useMemo(() => markdownLine(lone ? text : text.slice(0, 2000)), [text, lone]);
  const head = (
    <>
      <span class="fold-label">{TASK_END_LABELS.get(note.status ?? '') ?? 'Background task ·'}</span>
      <span class={`fold-peek ${lone ? 'fold-peek-whole' : ''}`}>{peek}</span>
      {usage && <Stats cls="fold-stats" a={usage} ms={usage.duration_ms} lead="· " />}
    </>
  );
  if (!folds) {
    return (
      <div class="line-fold line-fold-plain line-system-task_notification">
        {head}
      </div>
    );
  }
  return (
    <details class="line-fold line-system-task_notification" data-rx-seq={reactable(actions, lone ? undefined : seq)}>
      <summary>
        <IconChevron size={12} />
        {head}
      </summary>
      {!lone && <Markdown class="fold-text" text={text} marks={ownMarks(actions, seq)} rxText={seq} />}
      {files.map((f) => (
        <AttachmentView
          key={f.seq}
          id={f.payload.artifact_id}
          kind={f.payload.kind}
          name={f.payload.name}
          caption={f.payload.caption}
          rawUpTo={MAX_RAW_OUTPUT}
          seq={f.seq}
          actions={actions}
        />
      ))}
    </details>
  );
}

/** A script's MCP calls (SPEC 0.321): one is a service line; from two, a fold of "N script
 *  calls" that opens to the lines, as a card's script may call every few seconds. */
function ScriptCalls({ events, actions }: { events: EventOf<'system'>[]; actions: ChatActions }) {
  if (events.length === 1) return <EventView event={events[0]} actions={actions} />;
  return (
    <details class="line-fold line-system-script_call">
      <summary>
        <IconChevron size={12} />
        <span class="fold-label">{events.length} script calls</span>
      </summary>
      {events.map((e) => (
        <EventView key={e.seq} event={e} actions={actions} />
      ))}
    </details>
  );
}

/** A compaction of the context, folded like a background task: "Context compacted" and `note`
 *  (` · auto · 153k tokens freed`); open, the summary the runtime wrote, as Markdown. */
function CompactionSummary({ text, note, seq, actions }: { text: string; note: string; seq: number | undefined; actions: ChatActions }) {
  return (
    <details class="line-fold line-system-context_compacted" data-rx-seq={reactable(actions, seq)}>
      <summary>
        <IconChevron size={12} />
        <span class="fold-label">Context compacted{note}</span>
      </summary>
      <Markdown class="fold-text" text={text} marks={ownMarks(actions, seq)} rxText={seq} />
    </details>
  );
}

/** A warn/error line of the worker's own log in its service session (SPEC §10.2): time,
 *  level and the text as is (log text, not Markdown). */
function WorkerLogLine({ event }: { event: EventOf<'system'> }) {
  const level = event.payload.level ?? 'warn';
  return (
    <div class={`line-worker-log level-${level}`}>
      <time class="log-time" dateTime={event.ts}>
        {formatClock(event.ts)}
      </time>{' '}
      <span class="log-level">{LOG_LEVEL_LABELS[level] ?? level}</span>{' '}
      <span class="log-text">{event.payload.text}</span>
    </div>
  );
}

/** The text of a reply Claude Code wrote itself, in its service line. */
function RuntimeText({ event, actions }: { event: EventOf<'agent.message'>; actions: ChatActions }) {
  return <Plain tag="span" text={event.payload.text} rxText={event.seq} marks={ownMarks(actions, event.seq)} />;
}

/** The runtime's reply to a model refusal (SPEC 0.168): the service line of any runtime reply,
 *  and, while no message of the user stands after it in the feed, "Switch model" under its
 *  text. It opens the model menu (`ChatActions.modelSwitch`), the session's model checked and
 *  without Claude Code's default: a running agent is not switched to it, it takes it at its
 *  next start. The checked entry itself (an alias, or the version in its family's submenu) only
 *  closes the menu; a family checked for one of its versions switches to its alias. Once another
 *  model went through, the line says so in the button's place. */
function RefusalLine({ event, actions }: { event: EventOf<'agent.message'>; actions: ChatActions }) {
  const ms = actions.modelSwitch;
  const phone = useIsPhone();
  const [open, setOpen] = useState<{ x: number; y: number; anchor: HTMLElement; custom?: boolean } | null>(null);
  // The model switched to, and the last `seq` in the feed when it was picked.
  const [switched, setSwitched] = useState<{ to: string; after: number } | null>(null);
  // By the place in the feed, not by `seq`: an input that waited through this turn stands under
  // the line though it came before it.
  const items = actions.timeline.items();
  const at = items.findIndex((i) => i.kind === 'event' && i.event.seq === event.seq);
  const answered = items.slice(at + 1).some((i) => i.kind === 'event' && i.event.type === 'user.message');
  // A switch the runtime then refused (SPEC 0.179: `system model_not_switched`) offers again.
  const shown =
    switched &&
    !items.some(
      (i) =>
        i.kind === 'event' &&
        i.event.type === 'system' &&
        i.event.payload.code === 'model_not_switched' &&
        (i.event.seq ?? 0) > switched.after,
    )
      ? switched.to
      : null;
  const rx = reactable(actions, event.seq);
  if (!ms || answered)
    return (
      <Line kind="system line-runtime" rx={rx}>
        <RuntimeText event={event} actions={actions} />
      </Line>
    );
  const pick = (c: ModelChoice) => {
    if ('provider' in c ? c.provider === ms.provider : !ms.provider && c.model === ms.model) return;
    const to = 'provider' in c ? ms.providers.find((p) => p.id === c.provider)!.label : modelName(c.model!);
    const after = items.reduce((m, i) => (i.kind === 'event' && (i.event.seq ?? 0) > m ? i.event.seq! : m), 0);
    void ms.to(c).then((ok) => ok && setSwitched({ to, after }));
  };
  let menu: ComponentChildren = null;
  if (open) {
    const at = { x: open.x, y: open.y, above: true, anchor: open.anchor, backdrop: phone, onClose: () => setOpen(null) };
    menu = open.custom ? (
      <ContextMenu {...at} label="Model">
        <ModelName
          value=""
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.isComposing) return;
            e.preventDefault();
            const m = (e.currentTarget as HTMLInputElement).value.trim();
            if (!m) return;
            setOpen(null);
            pick({ model: m });
          }}
        />
      </ContextMenu>
    ) : (
      <ContextMenu
        {...at}
        label="Model"
        items={modelMenuItems({
          model: ms.model,
          provider: ms.provider,
          providers: ms.providers,
          models: ms.models,
          withDefault: false,
          onPick: pick,
          onAnother: () => setOpen({ ...open, custom: true }),
        })}
      />
    );
  }
  return (
    <>
      <Line kind="system line-runtime line-refusal" rx={rx}>
        <RuntimeText event={event} actions={actions} />
        <span class="refusal-offer" role="status">
          {shown ? (
            `Switched to ${shown}. Send the message again.`
          ) : (
            <button
              type="button"
              class="btn btn-small btn-outline btn-switch-model"
              aria-haspopup="menu"
              aria-expanded={!!open}
              onClick={(e) => {
                if (open) return setOpen(null);
                const el = e.currentTarget as HTMLElement;
                const r = el.getBoundingClientRect();
                setOpen({ x: r.left, y: r.top - 6, anchor: el });
              }}
            >
              Switch model
            </button>
          )}
        </span>
      </Line>
      {menu}
    </>
  );
}

/** A service line; `rx`: its `data-rx-seq`, when the text in it takes reactions (reactions.ts). */
function Line({ kind, children, rx }: { kind: string; children: preact.ComponentChildren; rx?: number }) {
  return (
    <div class={`line line-${kind}`} data-rx-seq={rx}>
      <span class="line-text">{children}</span>
    </div>
  );
}

/** A message's time at the right end of its first line, as Telegram has it: floated, so the
 *  text wraps around it; `before` (a bubble's note, the buttons of a message with no text) and
 *  `children` (" · scheduled") around the time. */
function MessageTime({ ts, before, children }: { ts: string; before?: ComponentChildren; children?: ComponentChildren }) {
  return (
    <span class="msg-time">
      {before}
      <time dateTime={ts}>{formatTime(ts)}</time>
      {children}
    </span>
  );
}

/** A bubble's note ("Seen: joined the running turn"): a mark (an emoji or an icon) with the words
 *  as its tooltip and its name. */
interface BubbleNote {
  label: string;
  icon: ComponentChildren;
}

/** hqc's own mark of a message that joined the running turn (SPEC 0.311): the agent has seen it.
 *  A state of the message, not an agent's reaction. */
export const SEEN_LABEL = 'Seen: joined the running turn';
const JOINED: BubbleNote = { label: SEEN_LABEL, icon: <span class="msg-seen">👀</span> };
const INSTEAD: BubbleNote = { label: 'Instead of the request', icon: <IconReply /> };

/** The user's bubble (a plate in one column) with its time and, when there is one, its note:
 *  an icon right before the time, in the time's line, so it takes an icon's room. The buttons
 *  of a message with text are at the end of its text (`UserText`); `buttons` are those of one
 *  without, by the time. */
function Bubble({
  ts,
  note,
  time,
  buttons,
  lead,
  children,
}: {
  ts: string;
  note?: BubbleNote;
  time?: ComponentChildren;
  /** The quote a message starts with (`leadQuote`): above the time, in a block of its own. */
  lead?: ComponentChildren;
  /** The buttons of a bubble with no text, left of the time. */
  buttons?: ComponentChildren;
  children: ComponentChildren;
}) {
  return (
    <div class="msg-bubble">
      {lead}
      <MessageTime
        ts={ts}
        before={[
          buttons,
          note && (
            <span class="msg-note" role="img" aria-label={note.label} title={note.label}>
              {note.icon}
            </span>
          ),
        ]}
      >
        {time}
      </MessageTime>
      {children}
    </div>
  );
}

/** A message's buttons, always shown, in the line's flow so that they cover no text (styles.css):
 *  at the right end of a usage line or of a `<summary>`, by the time of a message with no text,
 *  and with `tail` at the end of the text's last line (`Markdown`'s and `UserText`'s `tail`), as
 *  Telegram has the time: a float, which a full last line pushes onto a line of its own. A click
 *  on them does nothing else: in a `<summary>` it neither folds nor unfolds the details. */
export function MessageButtons({ children, tail }: { children: ComponentChildren; tail?: boolean }) {
  return (
    <span
      class={tail ? 'msg-buttons msg-tail' : 'msg-buttons'}
      // A press does not take the focus from the input (on a phone, the keyboard stays). On the
      // mousedown, not the pointerdown: a cancelled pointerdown takes from iOS the mousedown that
      // presses a tap whose end iOS keeps (taps.ts).
      onMouseDown={(e) => e.preventDefault()}
      onClick={(e) => e.preventDefault()}
    >
      {children}
    </span>
  );
}

function UserMessage({ event, actions, queued }: { event: EventOf<'user.message'>; actions: ChatActions; queued?: boolean }) {
  const d = event.delivery;
  const ids = event.payload.artifact_ids;
  const fork = actions.fork && event.author.kind === 'user' && d !== 'pending' && d !== 'failed';
  // The hub copies the history before it answers, seconds for a long session (SPEC §6).
  const forking = fork && !!actions.forking?.(event.event_id);
  // Where fork is: not on a message waiting for delivery or not delivered.
  const quick = event.author.kind === 'user' && event.payload.text && d !== 'pending' && d !== 'failed' ? actions.quickMessages : undefined;
  // The message the person typed that waits for the agent (`human`, SPEC 0.219: not a note of the
  // hub's, a schedule's run or a message of another session): it can be taken back, or sent into
  // the turn now, unless it is a slash command, which the runtime takes only between turns, never
  // into a running one.
  const waiting = event.author.kind === 'user' && d === 'pending' && event.payload.human === true;
  const sendable = waiting && !isSlashCommand(event.payload.text);
  const hasText = !!event.payload.text;
  const { lead, rest } = leadQuote(event.payload.text);
  // The owner's reactions to pieces of it and the agent's (SPEC 0.311).
  const marks = allMarks(ownMarks(actions, event.seq), agentMarks(actions, event.seq));
  const buttons = (hasText || fork || waiting) && (
    <MessageButtons tail={hasText}>
      {hasText && <CopyButton text={event.payload.text} icon />}
      {waiting && actions.withdraw && <WaitingButton event={event} label="Take back" title="Take back: the message returns to the input" run={actions.withdraw} icon={<IconRestore size={13} />} cls="btn-withdraw" />}
      {sendable && actions.sendNow && (
        <WaitingButton
          event={event}
          label="Send now"
          title="Send now: the agent takes the message into its turn at once, a running command moves to the background; while the agent writes its answer, the answer stops and the message runs next"
          run={actions.sendNow}
          icon={<IconSend size={13} />}
          cls="btn-send-now"
        />
      )}
      {quick && <QuickAddButton text={event.payload.text} quick={quick} />}
      {fork && (
        <button
          type="button"
          class="btn-copy btn-copy-idle btn-fork"
          disabled={forking}
          aria-label={forking ? 'Forking…' : 'Fork from here'}
          title={forking ? 'Forking…' : 'Fork from here: a new session with the conversation before this message'}
          onClick={() => actions.fork!(event)}
        >
          <IconFork />
        </button>
      )}
    </MessageButtons>
  );
  return (
    <div class="msg-user" data-rx-seq={reactable(actions, event.seq)}>
      <Bubble
        ts={event.ts}
        lead={lead}
        buttons={hasText ? undefined : buttons}
        note={event.payload.joined ? JOINED : undefined}
        time={[
          event.payload.schedule_id && <span class="scheduled"> · scheduled</span>,
          event.payload.trigger_id && <span class="scheduled"> · trigger</span>,
          d === 'pending' && (
            <span class="delivery"> · {event.payload.after_turn && actions.turnRuns ? 'after this turn' : queued ? 'queued' : 'awaiting delivery'}</span>
          ),
          d === 'failed' && <span class="delivery delivery-failed"> · not delivered</span>,
          forking && (
            <span class="forking" role="status">
              {' · forking…'}
            </span>
          ),
        ]}
      >
        {hasText && <UserText text={rest} tail={buttons} marks={marks} rxText={event.seq} repository={actions.repository} />}
        {!hasText && marks && markChips(marks)}
        {ids.length > 0 && (
          <div class="attachments">
            {ids.map((id) => (
              <AttachmentView key={id} id={id} seq={event.seq} actions={actions} />
            ))}
          </div>
        )}
      </Bubble>
    </div>
  );
}

/** A button of a message that waits for the agent (Take back, Send now): one press at a time. */
function WaitingButton({
  event,
  label,
  title,
  run,
  icon,
  cls,
}: {
  event: EventOf<'user.message'>;
  label: string;
  title: string;
  run: (event: EventOf<'user.message'>) => Promise<void>;
  icon: ComponentChildren;
  cls: string;
}) {
  const action = useAction();
  return (
    <button
      type="button"
      class={`btn-copy btn-copy-idle ${cls}`}
      disabled={action.busy}
      aria-label={label}
      title={title}
      onClick={() => action.run(() => run(event))}
    >
      {icon}
    </button>
  );
}

/** Adds the message's text to the project's quick messages; a text already there is a check. */
function QuickAddButton({ text, quick }: { text: string; quick: NonNullable<ChatActions['quickMessages']> }) {
  const { busy, run } = useAction();
  const has = quick.has(text);
  const said = has ? 'In quick messages' : 'Add to quick messages';
  return (
    <button
      type="button"
      class="btn-copy btn-copy-idle btn-to-quick"
      disabled={busy || has}
      aria-label={said}
      title={said}
      onClick={() => run(() => quick.add(text))}
    >
      {has ? <IconCheck /> : <IconBolt size={13} />}
    </button>
  );
}

/** A quote block of the owner's text: the lines of a run of `>` lines without their marks. A
 *  quote is a button of the keyboard; a click on it goes to the text it quotes (quotejump.ts). */
function Quote({ lines, lead }: { lines: string[]; lead?: boolean }) {
  return (
    <blockquote
      class={lead ? 'msg-quote msg-quote-lead' : 'msg-quote'}
      role="button"
      tabIndex={0}
      onKeyDown={(e) => {
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        e.currentTarget.click();
      }}
    >
      {lines.map((l) => l.slice(l.startsWith('> ') ? 2 : 1)).join('\n')}
    </blockquote>
  );
}

/** A message that starts with quotes shows them above the time, full width, as Telegram does: an
 *  inline quote as wide as the bubble would not fit beside the time and drop under it, leaving the
 *  first line empty. `lead` is the quotes the text starts with, the blank lines between them
 *  included (none when the text does not start with one), `rest` the text after them, without the
 *  blank lines before it. */
export function leadQuote(text: string): { lead?: ComponentChildren; rest: string } {
  const lines = text.trimEnd().split('\n');
  if (!QUOTE_LINE.test(lines[0])) return { rest: text };
  const runs: string[][] = [];
  let end = 0;
  for (; end < lines.length; end++) {
    const line = lines[end];
    if (QUOTE_LINE.test(line)) {
      if (end > 0 && QUOTE_LINE.test(lines[end - 1])) runs.at(-1)!.push(line);
      else runs.push([line]);
    } else if (line.trim()) break;
  }
  return {
    lead: runs.map((r, i) => <Quote key={i} lines={r} lead />),
    rest: lines.slice(end).join('\n'),
  };
}

/** What the user typed, as the tab shows it: the text as is with its line breaks, no
 *  Markdown; `tail` (the message's buttons) at the end of its last line; `rxText` the `seq` of the
 *  event whose text it is, when it takes reactions (reactions.ts). Trailing line breaks
 *  are not shown: they would put the buttons lines below the text. Addresses and, with
 *  `repository`, `#123` are links outside the quotes, labelled as typed: the reactions count
 *  the letters of the text on the page. */
function UserText({ text, tail, marks, rxText, repository }: { text: string; tail?: ComponentChildren; marks?: readonly TextMark[]; rxText?: number; repository?: string }) {
  // The reactions of the owner and the agent's (SPEC 0.311): tinted where their piece is in the
  // typed text; a reaction to the whole message or to a piece of a quote has its chip at the end.
  const done = new Set<TextMark>();
  // A run of lines that start with `>` (the lines `Quote` puts in the input) is a quote block,
  // as in Telegram; the rest is text as typed. A quote here is inline, next to the bubble's time
  // (one that starts the message is `leadQuote`'s), so the one line break between it and the text
  // beside it is a character of that text: the blank lines between them are dropped.
  const parts: { quote: boolean; lines: string[] }[] = [];
  for (const line of text.trimEnd().split('\n')) {
    const quote = QUOTE_LINE.test(line);
    const last = parts.at(-1);
    if (last && last.quote === quote) last.lines.push(line);
    else parts.push({ quote, lines: [line] });
  }
  // What each part shows as text: none for a quote, null for nothing.
  const shown = parts.map((p, i): string | null | undefined => {
    if (p.quote) return undefined;
    const [before, after] = [parts[i - 1], parts[i + 1]];
    const lines = [...p.lines];
    // The blank lines next to a quote go; the one line break that stays is added below.
    while (before && lines.length && !lines[0].trim()) lines.shift();
    while (after && lines.length && !lines.at(-1)!.trim()) lines.pop();
    // Only blank lines between two quotes: the line break alone; at an end, nothing.
    if (!lines.length) return before && after ? '\n' : null;
    return `${before ? '\n' : ''}${lines.join('\n')}${after ? '\n' : ''}`;
  });
  // Each text is cut at its links. All the pieces are one run of letters and digits, as the
  // DOM walk counts them past the quotes, so a mark may cover or cut a link.
  const texts = shown
    .filter((t): t is string => typeof t === 'string')
    .map((t) => {
      const pieces: { text: string; href?: string }[] = [];
      let last = 0;
      for (const { at, end, href } of findLinks(t, repository)) {
        if (at > last) pieces.push({ text: t.slice(last, at) });
        pieces.push({ text: t.slice(at, end), href });
        last = end;
      }
      if (last < t.length) pieces.push({ text: t.slice(last) });
      return pieces;
    });
  const run = texts.flat().map((p) => p.text);
  const marked = marks ? markPlainRun(run, marks, done) : run;
  let piece = 0;
  const linked = texts.map((pieces) =>
    pieces.map(({ href }) => {
      const body = marked[piece++];
      return href ? (
        <a href={href} title={href} target="_blank" rel="noopener noreferrer">
          {body}
        </a>
      ) : (
        body
      );
    }),
  );
  let next = 0;
  return (
    <div class="text msg-text" data-rx-text={rxText}>
      {parts.map((p, i) => (p.quote ? <Quote lines={p.lines} /> : typeof shown[i] === 'string' ? linked[next++] : null))}
      {marks && markChips(marks.filter((m) => !done.has(m)))}
      {tail}
    </div>
  );
}

/** "Reply with text instead": the user's text went to the agent with the denial. */
function TextAnswer({ event, actions }: { event: EventOf<'approval.response'>; actions: ChatActions }) {
  const text = event.payload.message!;
  const { lead, rest } = leadQuote(text);
  const buttons = (
    <MessageButtons tail>
      <CopyButton text={text} icon />
    </MessageButtons>
  );
  return (
    <div class="msg-user msg-answer" data-rx-seq={reactable(actions, event.seq)}>
      <Bubble ts={event.ts} note={INSTEAD} lead={lead}>
        <UserText text={rest} tail={buttons} marks={ownMarks(actions, event.seq)} rxText={event.seq} repository={actions.repository} />
      </Bubble>
    </div>
  );
}

function PendingBubble({ pending, actions }: { pending: PendingMessage; actions: ChatActions }) {
  const sending = pending.status === 'sending';
  const { lead, rest } = leadQuote(pending.text);
  // An alert of its own under the message: what happened on the left, the two ways out on the right.
  const alert = !sending && (
    <div class="send-alert" role="alert">
      <span class="send-alert-icon">
        <IconWarn size={15} />
      </span>
      <span class="send-alert-text">
        <b>Not sent</b>
        {pending.error && <span class="send-alert-reason">{pending.error}</span>}
      </span>
      <span class="send-alert-acts">
        <button type="button" class="btn btn-small btn-primary btn-resend" onClick={() => actions.resend(pending.client_op_id)}>
          Retry
        </button>
        <button type="button" class="btn btn-small btn-discard" onClick={() => actions.discard(pending.client_op_id)}>
          Discard
        </button>
      </span>
    </div>
  );
  if (pending.reaction)
    return (
      <div class={`msg-pending ${sending ? '' : 'msg-failed'}`}>
        <ReactionLine reaction={pending.reaction} sending={sending} actions={actions} />
        {alert}
      </div>
    );
  return (
    <div class={`msg-user msg-pending ${sending ? '' : 'msg-failed'}`}>
      <div class="msg-bubble">
        {lead}
        {/* Being sent: a clock where the time will stand once the hub has the message, as a
            messenger shows it; the words are its tooltip and its name. */}
        {sending && <SendingClock />}
        {rest && <UserText text={rest} repository={actions.repository} />}
        {pending.attachments && <PendingAttachments files={pending.attachments} />}
      </div>
      {alert}
    </div>
  );
}

/** A message being sent: a clock where the time will stand once the hub has the message, as a
 *  messenger shows it; the words are its tooltip and its name. */
function SendingClock() {
  return (
    <span class="msg-time msg-sending" role="img" aria-label="Sending" title="Sending">
      <IconClock size={13} />
    </span>
  );
}

/** The owner's reaction to a piece of a text of the feed (SPEC 0.303), stored or being sent: one
 *  line, not a bubble: the emoji, the start of the piece (a press takes the chat to the text, which
 *  carries a mark of the reaction), "no turn" when the agent was told it without a turn, the time
 *  and what the message waits for as a bubble says it. It has no message buttons: nothing to copy,
 *  fork or quote. */
function ReactionLine({
  reaction,
  ts,
  delivery,
  quiet,
  queued,
  sending,
  actions,
}: {
  reaction: Reaction;
  ts?: string;
  delivery?: HqcEvent['delivery'];
  quiet?: boolean;
  queued?: boolean;
  sending?: boolean;
  actions: ChatActions;
}) {
  return (
    <div class="rx-line">
      <span class="rx-line-icon" aria-hidden="true">
        <IconReply size={13} />
      </span>
      <span class="rx-chip" title={reaction.meaning || undefined}>
        {reaction.emoji}
      </span>
      <button type="button" class="rx-frag" title="Go to the text" disabled={!actions.reactionJump} onClick={() => actions.reactionJump?.(reaction)}>
        «{oneLine(reaction.quote, 300)}»
      </button>
      {quiet && (
        <span class="rx-quiet" title="The agent reads it with your next message">
          no turn
        </span>
      )}
      {sending || ts === undefined ? (
        <SendingClock />
      ) : (
        <MessageTime ts={ts}>
          {delivery === 'pending' && <span class="delivery"> · {queued ? 'queued' : 'awaiting delivery'}</span>}
          {delivery === 'failed' && <span class="delivery delivery-failed"> · not delivered</span>}
        </MessageTime>
      )}
    </div>
  );
}

/**
 * Tokens and cost of a turn: `863k (459k cached) → 941 tokens · $3.340 (94% - uncached)`.
 * The input is all the turn sent, summed over its requests: what it read from the prompt cache,
 * what it did not find there and wrote to it, and the few tokens after the cache's last mark
 * (`input_tokens`, 2–4 a request with Claude Code). A turn after the cache expired writes the
 * conversation again, and that is most of its cost.
 */
export function UsageParts({ usage }: { usage: EventOf<'usage'> }) {
  const p = usage.payload;
  const read = p.cache_read ?? 0;
  const input = p.input_tokens + read + (p.cache_write ?? 0);
  const cached = read ? ` (${formatTokens(read)} cached)` : '';
  const parts = [`${formatTokens(input)}${cached} → ${formatTokens(p.output_tokens)} tokens`];
  if (p.cost_usd !== undefined) {
    const share = costShare(p);
    parts.push(formatCost(p.cost_usd, true) + (share ? ` (${share})` : ''));
  }
  return (
    <>
      {parts.map((s, i) => (
        <span key={i} class="usage-part">
          {i > 0 && ' · '}
          {s}
        </span>
      ))}
    </>
  );
}

/**
 * The part of the tokens behind a turn's cost that made most of it, as `94% - uncached`. The
 * cost is not always the turn's own (it carries what background subagents spent meanwhile), so
 * the parts are those of the tokens behind the same cost: `cost_tokens` when the runtime sent
 * them, else the turn's own. They are weighed by the usual ratios of a model's prices to its
 * input's: output 5, a cache read 0.1, a cache write 2 when the session's cache lives an hour,
 * else 1.25. A model priced otherwise gets an approximate share: Opus 5.5 reads the cache at
 * 0.05, and the turn its prices put at 97% uncached is shown as 94%.
 */
function costShare(p: Usage): string | undefined {
  const t = p.cost_tokens ?? {
    input: p.input_tokens,
    output: p.output_tokens,
    cache_read: p.cache_read ?? 0,
    cache_write: p.cache_write ?? 0,
  };
  const write = t.cache_write * ((p.cache_ttl_s ?? 0) > 300 ? 2 : 1.25);
  const weights: [string, number][] = [
    ['uncached', t.input + write],
    ['cached input', t.cache_read * 0.1],
    ['output', t.output * 5],
  ];
  const total = weights.reduce((sum, [, w]) => sum + w, 0);
  if (total <= 0) return undefined;
  const [name, most] = weights.reduce((a, b) => (b[1] > a[1] ? b : a));
  return `${Math.round((most / total) * 100)}% - ${name}`;
}

/** The height of a folded answer's text in `em`, as `.text-fold` clamps it (styles.css). */
const FOLD_EM = 10;
/** A long answer folds when its text is this many times the height of the folded one at least:
 *  folding away a line or two saves nothing. */
const FOLD_WORTH = 1.5;

/** Folding a long answer (SPEC 0.392): `article` holds the message, whose `.text` is clamped by
 *  CSS while `folded`; `long` while its whole text is `FOLD_WORTH` times the clamp at least,
 *  measured again as its size changes. An answer shown whole as the newest stays whole when a
 *  newer one comes: it may be being read. */
function useFold(article: { current: HTMLElement | null }, seq: number | undefined, c: ChatActions['collapse']) {
  const shownWhole = useRef(false);
  if (c && seq !== undefined && seq === c.newest) shownWhole.current = true;
  const may = !!c && seq !== undefined && !shownWhole.current;
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(true);
  useLayoutEffect(() => {
    const el = article.current?.querySelector<HTMLElement>(':scope > .text');
    if (!may || open || !el) return;
    const measure = () => {
      const em = parseFloat(getComputedStyle(el).fontSize) || 16;
      setLong(el.scrollHeight >= em * FOLD_EM * FOLD_WORTH);
    };
    measure();
    if (typeof ResizeObserver !== 'function') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [may, open, seq]);
  return { may, folded: may && long && !open, opened: may && long && open, setOpen };
}

function AgentMessage({ event, usage, actions }: { event: EventOf<'agent.message'>; usage?: EventOf<'usage'>; actions: ChatActions }) {
  // An interrupt cut it off: muted, marked after its time.
  const interrupted = event.payload.interrupted;
  const article = useRef<HTMLElement>(null);
  const fold = useFold(article, event.seq, actions.collapse);
  // At the bottom right: the end of the usage line when there is one, else of the text.
  const buttons = (
    <MessageButtons tail={!usage}>
      <CopyButton text={event.payload.text} icon />
    </MessageButtons>
  );
  return (
    <article
      ref={article}
      class={`msg-agent ${event.payload.final ? 'msg-final' : 'msg-interim'}${interrupted ? ' msg-interrupted' : ''}${fold.folded ? ' is-folded' : ''}`}
      // A piece of its text takes a reaction where the chat has an input (reactions.ts).
      data-rx-seq={reactable(actions, event.seq)}
      // A tap on the folded text opens it, unless it follows a link or ends a selection.
      onClick={
        fold.folded
          ? (e) => {
              const t = e.target as HTMLElement;
              if (t.closest('a, button') || !t.closest('.text') || String(window.getSelection?.() ?? '')) return;
              fold.setOpen(true);
            }
          : undefined
      }
    >
      <MessageTime ts={event.ts}>{interrupted && <span class="interrupted"> · interrupted</span>}</MessageTime>
      <Markdown
        class={`text${fold.folded ? ' text-fold' : ''}`}
        text={event.payload.text}
        tail={usage ? undefined : buttons}
        marks={ownMarks(actions, event.seq)}
        rxText={event.seq}
      />
      {(fold.folded || fold.opened) && (
        <button type="button" class="msg-more" aria-expanded={fold.opened} onClick={() => fold.setOpen(!fold.opened)}>
          {fold.opened ? 'Show less' : 'Show more'}
        </button>
      )}
      {usage && (
        <div class="meta">
          <span class="usage">
            <UsageParts usage={usage} />
          </span>
          {buttons}
        </div>
      )}
    </article>
  );
}

export function StreamingMessage({ text }: { text: string }) {
  return (
    <article class="msg-agent msg-streaming" aria-live="polite">
      {/* The cursor is drawn by CSS after the last block. */}
      <Writing.Provider value={true}>
        <Markdown class="text" text={text} />
      </Writing.Provider>
    </article>
  );
}

/** The text of a thinking's line, after its label: cut where the line ends, 2000 characters
 *  are wider than any window. */
function thinkingLine(event: EventOf<'agent.thinking' | 'agent.delta'>): string {
  return oneLine(event.payload.text.slice(0, 2000), 2000);
}

/** The thinking, stored or being written: drawn the same, so nothing moves when it is stored. A
 *  stored one takes reactions on pieces of its open text (SPEC 0.330), as plain text. `bare`: the
 *  thinking is a row of a run of thinking only, which opens straight into it: it is open from the
 *  start and its line is hidden (styles.css), and when a call joins the run the line shows and the
 *  thinking stays open. */
function Thinking({
  event,
  actions,
  bare,
}: {
  event: EventOf<'agent.thinking' | 'agent.delta'>;
  actions: ChatActions;
  bare?: boolean;
}) {
  const copy = <CopyButton text={event.payload.text} icon />;
  const seq = event.type === 'agent.thinking' ? event.seq : undefined;
  const marks = ownMarks(actions, seq);
  const done = new Set<TextMark>();
  // Whether it starts open is fixed for its life: a flag that flipped back would close it.
  const [startOpen] = useState(!!bare);
  return (
    <details class={`thinking ${bare ? 'thinking-bare' : ''}`} open={startOpen || undefined} data-rx-seq={reactable(actions, seq)}>
      <summary>
        <IconChevron size={12} />
        <span class="thinking-peek">
          <span class="thinking-label">{thinkingLabel(event.type === 'agent.thinking' ? event.payload.duration_ms : undefined)}</span>
          {thinkingLine(event)}
        </span>
        {/* Folded, the buttons stand in the summary; open, at the end of the text (the CSS hides these). */}
        <MessageButtons>{copy}</MessageButtons>
      </summary>
      {/* The feed's own font, no box: prose, as in the VS Code tab. */}
      <div class="thinking-text" data-rx-text={seq}>
        {/* The runtime ends a thinking with blank lines: shown, they put the buttons below them. */}
        {marks ? markPlain(event.payload.text.trimEnd(), marks, done) : event.payload.text.trimEnd()}
        {marks && markChips(marks.filter((m) => !done.has(m)))}
        <MessageButtons tail>{copy}</MessageButtons>
      </div>
    </details>
  );
}

/** A call row's result: the timeline's, which may have come after the row was built. */
function rowResult(row: CallRow, timeline: Timeline): EventOf<'tool.result'> | undefined {
  return row.call ? (timeline.resultFor(row.call.payload.call_id) ?? row.result) : row.result;
}

/** A run of tool calls, collapsed: "N tool calls · time", then the call's line and its result
 *  when it is one, else the tools it called, each once, in the order first called; open, a row
 *  per call (T26); a run of one call and nothing else opens straight into it, without its line,
 *  which only repeats the head. Beside the head, open or not, the images its calls' results
 *  returned as thumbnails, which the viewer turns through. Under it, a line with the page each of
 *  its `Artifact` calls published. A run of thinking only (folded, SPEC 0.295) has the first
 *  thinking for its head, "Thought for 12s · …" with its thinkings' time together ("Thinking · …"
 *  without one), and the usual head once a call joins: the same element,
 *  so an open run stays open; opened, it shows each thinking's text, with no fold of its own to
 *  open again. */
function ToolGroup({ block, actions }: { block: Extract<Block, { kind: 'tools' }>; actions: ChatActions }) {
  const [open, setOpen] = useState(false);
  const calls = callRows(block.rows);
  // Thinking rows only (folded): the first thinking is the head, without the mark of a call's
  // state, except the pulse while the thinking is being written.
  const first = block.rows[0];
  const thought = !calls.length && first?.kind === 'thinking' ? first.event : undefined;
  const state = groupState(block.rows);
  const ms = groupDuration(block.rows);
  const n = count(calls.length, 'tool call');
  const stats = ms !== undefined ? `${n} · ${formatDuration(ms)}` : n;
  const one = calls.length === 1 ? calls[0].call : undefined;
  const peek = one && callPeek(one.payload.tool, one.payload.args_preview, actions.workspaceRoot);
  const peekResult = one && resultLine(one.payload.tool, one.payload.args_preview, rowResult(calls[0], actions.timeline)?.payload);
  const kinds = [...new Set(calls.flatMap((r) => (r.call ? [toolKind(r.call.payload.tool)] : [])))];
  // The pages its `Artifact` calls published: a line each under the run, folded or not.
  const pages = calls.flatMap((row) => {
    const page = row.call && artifactPage(row.call.payload.tool, rowResult(row, actions.timeline)?.payload);
    const href = page && safeHref(page);
    return href ? [href] : [];
  });
  // One page opened twice in the run is one line.
  const unique = [...new Set(pages)];
  const results = calls.map((row) => rowResult(row, actions.timeline));
  // The images of all its results, in order. One returned twice (the hub keeps the same bytes as
  // one artifact) is there once: the viewer finds its place among them by the id.
  const images = [...new Set(results.flatMap((r) => r?.payload.artifact_ids ?? []))];
  return (
    <>
      {/* `tool-thoughts`: a stored run of thinking only, whose chevron is the gutter's in Compact. */}
      <div class={`tool-group tool-${state} ${thought && state !== 'running' ? 'tool-thoughts' : ''} ${open ? 'is-open' : ''}`}>
        <button type="button" class="tool-group-head" aria-expanded={open} onClick={() => setOpen(!open)}>
          <span class="chevron">
            <IconChevron />
          </span>
          {(!thought || state === 'running') && <StateMark state={state} />}
          {thought ? (
            <span class="tool-peek">
              <span class="thinking-label">{thinkingLabel(thoughtDuration(block.rows))}</span>
              {thinkingLine(thought)}
            </span>
          ) : (
            <span class="tool-stats">{stats}</span>
          )}
          {peek ? (
            <>
              <span class="tool-peek mono">{peek}</span>
              <ChangeCounts results={results} />
              {peekResult && <span class="tool-result mono">{relativePaths(peekResult, actions.workspaceRoot)}</span>}
            </>
          ) : (
            <>
              {calls.length > 1 && kinds.length > 0 && <span class="tool-peek tool-kinds">({kinds.join(', ')})</span>}
              <ChangeCounts results={results} />
            </>
          )}
        </button>
        {/* Beside the head, not in it: a button cannot hold buttons. */}
        <ImageThumbs ids={images} gallery={images} actions={actions} />
        {open && (
          <div class="tool-group-body">
            {block.rows.map((r) =>
              r.kind === 'thinking' ? (
                <Thinking key={r.key} event={r.event} actions={actions} bare={!calls.length} />
              ) : (
                <ToolRowView key={r.key} row={r} actions={actions} gallery={images} bare={block.rows.length === 1} />
              ),
            )}
          </div>
        )}
      </div>
      {unique.map((href) => (
        <div key={href} class="tool-artifact">
          <span class="tool-artifact-label">Artifact</span>{' '}
          <a href={href} target="_blank" rel="noopener noreferrer">
            {href}
          </a>
        </div>
      ))}
    </>
  );
}

/** One call of a task tool with the list around it. */
interface TaskCallView {
  row: TaskCallRow;
  result?: EventOf<'tool.result'>;
  /** The list before the call and the list it leaves, when known (`Timeline.tasksAround`; a
   *  `TodoWrite` may carry its own). */
  before?: readonly AgentTask[];
  after?: readonly AgentTask[];
  effect: TaskEffect;
}

function taskCallView(row: TaskCallRow, timeline: Timeline): TaskCallView {
  const { call } = row;
  const result = timeline.resultFor(call.payload.call_id) ?? row.result;
  const around = result ? timeline.tasksAround(result.seq!) : { own: false };
  const { before } = around;
  const after = taskListAfter(call.payload.tool, call.payload.args_preview, around.own, around.after);
  return { row, result, before, after, effect: taskEffect(call.payload.tool, call.payload.args_preview, result?.payload, before, after) };
}

/** A task's mark, hidden from a screen reader, and its status in words that only a screen reader
 *  gets, next to it. */
function TaskMark({ status, cls }: { status: string; cls: string }) {
  return (
    <>
      <span class={cls} aria-hidden="true">
        {taskMark(status)}{' '}
      </span>
      <span class="visually-hidden">{taskStatusWord(status)}: </span>
    </>
  );
}

/** What a call changed, as pieces: a task's words led by the mark of its new status. */
function TaskParts({ parts }: { parts: TaskPart[] }) {
  return (
    <>
      {parts.map((p, i) => (
        <Fragment key={i}>
          {i > 0 && <span class="task-sep"> · </span>}
          {p.status && <TaskMark status={p.status} cls={`task-glyph task-glyph-${p.status}`} />}
          {p.text}
        </Fragment>
      ))}
    </>
  );
}

/** The task list, a mark and the words of each task; the tasks `before` lacks or has with another
 *  status are bold with a tag (added, started, done). */
function TaskChecklist({ items, before }: { items: readonly AgentTask[]; before: readonly AgentTask[] | undefined }) {
  const diff = diffTasks(before, items);
  const tags = new Map<number, string>();
  for (const i of diff.added) tags.set(i, 'added');
  for (const i of diff.moved) tags.set(i, taskTag(items[i].status));
  return (
    <ul class="task-list">
      {items.map((t, i) => (
        <li key={i} class={`task-${t.status}${tags.has(i) ? ' task-changed' : ''}`}>
          <span class="task-mark" aria-hidden="true" title={taskStatusWord(t.status)}>
            {taskMark(t.status)}
          </span>
          <span class="visually-hidden">{taskStatusWord(t.status)}: </span>
          <span class="task-text">{t.subject}</span>
          {tags.has(i) && <span class="task-tag">{tags.get(i)}</span>}
        </li>
      ))}
    </ul>
  );
}

/** Calls of the task list tools that follow each other, one block of their own: collapsed, the
 *  list icon, "Tasks", what the calls changed (how many tasks were planned, each task whose
 *  status was set; the tools they called when they changed nothing) and how many tasks of the list
 *  after the last call are done; open, a row per call with the line of what it did, the row of a
 *  block of one call opened at once (its line stays: the head has no state, time or `#<id>`). */
function TasksBlock({ block, actions }: { block: Extract<Block, { kind: 'tasks' }>; actions: ChatActions }) {
  const [open, setOpen] = useState(false);
  const views = block.rows.map((row) => taskCallView(row, actions.timeline));
  const parts = taskParts(mergeTaskEffects(views.map((v) => v.effect)), true);
  const list = views.at(-1)?.after;
  const done = list?.filter((t) => t.status === 'completed').length;
  const kinds = [...new Set(views.map((v) => toolKind(v.row.call.payload.tool)))];
  return (
    <div class={`tool-group tasks-block ${open ? 'is-open' : ''}`}>
      <button type="button" class="tool-group-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span class="chevron">
          <IconChevron />
        </span>
        <span class="tasks-icon">
          <IconList />
        </span>
        <span class="tasks-kind">Tasks</span>
        <span class="tasks-what">{parts.length ? <TaskParts parts={parts} /> : `(${kinds.join(', ')})`}</span>
        {list?.length ? <span class="tasks-count">{`${done} of ${list.length}`}</span> : null}
      </button>
      {open && (
        <div class="tool-group-body">
          {views.map((v) => (
            <TaskCallRowView key={v.row.key} view={v} actions={actions} lone={views.length === 1} />
          ))}
        </div>
      )}
    </div>
  );
}

/** One call of a task tool, as a row of a tool group: the tool, the line of what it did (a failed
 *  call: its arguments and the error, as any row's), its time and state; open, a task's
 *  description and the list the call leaves with what it changed, or, when the list after it is
 *  not known or the call failed, its arguments and result. `lone`: the row is the only one of its
 *  block, which opens straight into it: it is open from the start, its line shown. */
function TaskCallRowView({ view, actions, lone }: { view: TaskCallView; actions: ChatActions; lone?: boolean }) {
  const { row, result, before, after } = view;
  const { call } = row;
  const { tool, args_preview: preview } = call.payload;
  const r = result?.payload;
  const state = !r ? (row.unfinished ? 'unfinished' : 'running') : r.error ? 'error' : 'ok';
  const parts = taskRowParts(tool, preview, r, before, after);
  const line = parts ? undefined : callLine(tool, preview);
  const shown = parts ? '' : resultLine(tool, preview, r);
  const ms = r?.duration_ms ?? (result ? between(call.ts, result.ts) : undefined);
  const description = tool === 'TaskCreate' ? cutJson(preview)?.value : undefined;
  const text = isRecord(description) && typeof description.description === 'string' ? description.description : '';
  // Whether it starts open is fixed for its life: a flag that flipped back would close it.
  const [startOpen] = useState(!!lone);
  return (
    <details class={`tool-row tool-${state}`} open={startOpen || undefined}>
      <summary>
        <span class="tool-name">{toolLabel(tool)}</span>
        <span class="tool-text">
          <span class={`tool-line ${parts ? 'task-line' : 'mono'}`}>
            {parts ? <TaskParts parts={parts} /> : relativePaths(line!.text, actions.workspaceRoot)}
          </span>
          {shown && <span class="tool-result mono">{relativePaths(shown, actions.workspaceRoot)}</span>}
        </span>
        {ms !== undefined && <span class="tool-time">{formatDuration(ms)}</span>}
        <StateMark state={state} />
      </summary>
      {after?.length && !r?.error ? (
        <div class="tool-row-body">
          {text && (
            <>
              <div class="label">Description</div>
              <div class="task-desc">{text}</div>
            </>
          )}
          <div class="label">The list after this call</div>
          <TaskChecklist items={after} before={before} />
        </div>
      ) : (
        <ToolCallBody call={call} result={result} actions={actions} />
      )}
    </details>
  );
}

function StateMark({ state }: { state: 'running' | 'unfinished' | 'error' | 'ok' }) {
  if (state === 'running') return <span class="pulse-dot" role="img" aria-label="running" />;
  if (state === 'unfinished')
    return (
      <span class="mark mark-error" role="img" aria-label="not finished">
        <IconCross size={13} />
      </span>
    );
  return (
    <span class={`mark mark-${state}`} role="img" aria-label={state === 'ok' ? 'done' : 'error'}>
      {state === 'ok' ? <IconCheck size={13} /> : <IconCross size={13} />}
    </span>
  );
}

/** One call: `$ command` for Bash, else the tool and its main argument, paths under the
 *  session's folder relative to it, then its result and its images as thumbnails; open, the change
 *  of an Edit, a MultiEdit or a Write (its result only if it failed), else the arguments and the
 *  result. `bare`: the row is the only one of its group, which opens straight into it: it is open
 *  from the start and its line is hidden (styles.css), and when another row joins the group the
 *  line shows and the row stays open. `gallery`: the images of its run, which the viewer turns
 *  through. */
function ToolRowView({ row, actions, gallery, bare }: { row: CallRow; actions: ChatActions; gallery: string[]; bare?: boolean }) {
  const { call } = row;
  const result = rowResult(row, actions.timeline);
  const r = result?.payload;
  const state = !r ? (row.unfinished ? 'unfinished' : 'running') : r.error ? 'error' : 'ok';
  const line = call ? callLine(call.payload.tool, call.payload.args_preview) : undefined;
  const shown = call && resultLine(call.payload.tool, call.payload.args_preview, r);
  const images = r?.artifact_ids ?? [];
  // Claude Code reports no time of a call, so the worker sends no `duration_ms`: from the call to
  // its result, as the group's time is counted.
  const ms = r?.duration_ms ?? (call && result ? between(call.ts, result.ts) : undefined);
  // Whether it starts open is fixed for its life: a flag that flipped back would close it.
  const [startOpen] = useState(!!bare);
  return (
    <details class={`tool-row tool-${state} ${bare ? 'tool-row-bare' : ''}`} open={startOpen || undefined}>
      <summary>
        {line?.shell ? (
          <span class="tool-prompt">$</span>
        ) : (
          <span class="tool-name">{call ? toolLabel(call.payload.tool) : 'Tool result'}</span>
        )}
        <span class="tool-text">
          <span class="tool-line mono">
            {line ? relativePaths(line.text, actions.workspaceRoot) : oneLine(besideImages(r?.result_preview ?? '', images.length), 80)}
          </span>
          <ChangeCounts results={[result]} />
          {/* Empty when the result is images alone: its arrow then stands before them. */}
          {(shown || images.length > 0) && <span class="tool-result mono">{relativePaths(shown ?? '', actions.workspaceRoot)}</span>}
          <ImageThumbs ids={images} gallery={gallery} actions={actions} />
        </span>
        {line?.more && (
          // "+N lines"; a cut preview counts only the lines it carries: "+N+ lines", at least that many.
          <span class="tool-more">
            +{line.more}
            {line.cut ? '+' : ''} {line.more === 1 && !line.cut ? 'line' : 'lines'}
          </span>
        )}
        {ms !== undefined && <span class="tool-time">{formatDuration(ms)}</span>}
        <StateMark state={state} />
      </summary>
      <ToolCallBody call={call} result={result} actions={actions} gallery={gallery} />
    </details>
  );
}

/** An opened call, in its row of a group or on a subagent's card: the change of an Edit, a
 *  MultiEdit or a Write (its result only if it failed), else the arguments and the result, its
 *  addresses as links and its images as thumbnails. */
function ToolCallBody({
  call,
  result,
  actions,
  gallery,
}: {
  call?: EventOf<'tool.call'>;
  result?: EventOf<'tool.result'>;
  actions: ChatActions;
  /** The images of the call's run; absent (outside a run): those of the result. */
  gallery?: string[];
}) {
  const r = result?.payload;
  // A call with no argument to show has no section for them; a cut one keeps its mark.
  const args = call && argsText(call.payload.args_preview);
  const hasArgs = !!call && (args ? args.text !== '' || args.cut : call.payload.args_preview !== '');
  // An Edit, a MultiEdit or a Write shows its change: once done, the diff of its result's patch,
  // else the change its arguments ask for, as its permission card does (SPEC §10.1).
  const change = call && callChange(call.payload.tool, call.payload.args_preview, r?.patch);
  const beside = r ? besideImages(r.result_preview, r.artifact_ids.length) : '';
  // The arguments take the reactions to the call, the result's text those to the result (SPEC 0.360);
  // the marks of a result go to its error text and its text in the order they stand.
  const [callSeq, resultSeq] = [call?.seq, result?.seq];
  const callMarks = ownMarks(actions, callSeq);
  const errorText = r?.error_text && !r.result_preview.startsWith(r.error_text) ? r.error_text : '';
  const [errorMarks, besideMarks] = splitMarks(ownMarks(actions, resultSeq), [{ text: errorText }, { text: beside }]);
  const changeMarks = splitMarks(callMarks, (change?.parts ?? []).map((c) => ({ text: c.code })));
  return (
    <div class="tool-row-body">
      {change ? (
        <div class="tool-change" data-rx-seq={reactable(actions, callSeq)}>
          {change.parts.map((c, i) => (
            <Fragment key={i}>
              <CodeBlock code={c.code} lang={c.diff ? 'diff' : ''} title={c.title} rxText={callSeq} rows={c.rows} copy={c.copy} />
              {changeMarks[i] && <ChipsLine marks={changeMarks[i]!} />}
            </Fragment>
          ))}
          {change.cut && <div class="tool-cut muted">The preview is cut at {change.cut} KB: the rest of the change is not shown.</div>}
        </div>
      ) : (
        hasArgs && (
          <>
            <div class="label">Arguments</div>
            <CallArgs
              preview={call.payload.args_preview}
              pre="pre"
              cutClass="tool-cut"
              rxText={callSeq}
              rxHolder={takesReactions(actions, callSeq)}
              marks={callMarks}
            />
          </>
        )
      )}
      {/* A change that went through says only that it did: its result is not shown. */}
      {r && (r.error || !change) && (
        <>
          <div class="label">{r.error ? 'Error' : 'Result'}</div>
          {/* The short error text, when it is just the start of the result below (Claude Code's
              worker cuts both from one text), would show it twice. The two are the texts of
              the one holder of the reactions to the result. */}
          {(errorText || beside) && (
            <div data-rx-seq={reactable(actions, resultSeq)}>
              {errorText && <Plain class="error-text" text={errorText} rxText={resultSeq} marks={errorMarks} />}
              {beside && (
                <pre class="pre" data-rx-text={resultSeq}>
                  {withLinks(beside)}
                </pre>
              )}
              {besideMarks && <ChipsLine marks={besideMarks} />}
            </div>
          )}
          {r.artifact_ids.length > 0 && (
            <div class="attachments tool-images">
              {r.artifact_ids.map((id) => (
                <AttachmentView key={id} id={id} kind="image" gallery={gallery ?? r.artifact_ids} actions={actions} />
              ))}
            </div>
          )}
          {r.artifact_id && (
            <button type="button" class="btn btn-small" onClick={() => actions.openArtifact(r.artifact_id!)}>
              Full result
            </button>
          )}
        </>
      )}
    </div>
  );
}

/** An address found in text without what closes the sentence around it: trailing punctuation and
 *  closing quotes, and a closing bracket only when the address has no opening one for it, so
 *  `…/wiki/Rust_(programming_language)` keeps its `)` and `[x](https://a.b/c)` loses it. */
function trimUrl(found: string): string {
  const count = (c: string) => found.split(c).length - 1;
  // The closing brackets without an opening one: as many may go from the end.
  const extra: Record<string, number> = { ')': count(')') - count('('), ']': count(']') - count('['), '}': count('}') - count('{') };
  let end = found.length;
  for (; end > 0; end--) {
    const c = found[end - 1];
    if ('.,;:!?…»”’'.includes(c)) continue;
    if (!(extra[c] > 0)) break;
    extra[c]--;
  }
  return found.slice(0, end);
}

/** A link found in a text: where it stands and what it opens. */
interface TextLink {
  at: number;
  end: number;
  href: string;
}

/** The links of `text`, in its order: its http and https addresses, and with `repository` (a
 *  repository's web page) each `#123` that is a word of its own, as that issue or pull request
 *  of it. */
function findLinks(text: string, repository?: string): TextLink[] {
  const addresses = [...text.matchAll(/https?:\/\/[^\s<>"'`]+/g)];
  const links: TextLink[] = [];
  for (const m of addresses) {
    const url = trimUrl(m[0]);
    const href = safeHref(url);
    if (href) links.push({ at: m.index, end: m.index + url.length, href });
  }
  if (!repository) return links;
  let next = 0;
  for (const m of text.matchAll(/(?<![\p{L}\p{N}/#&])#([1-9]\d{0,5})(?![\p{L}\p{N}_])/gu)) {
    // Both lists are in the text's order: the first address that ends after the number.
    while (next < addresses.length && addresses[next].index + addresses[next][0].length <= m.index) next++;
    if (next < addresses.length && addresses[next].index < m.index) continue;
    // GitHub and Gitea send a pull request's number on from `issues/` too; in GitLab `#123` is
    // an issue.
    const href = safeHref(`${repository}/issues/${m[1]}`);
    if (href) links.push({ at: m.index, end: m.index + m[0].length, href });
  }
  return links.sort((a, b) => a.at - b.at);
}

/** `text` with its http and https addresses as links that open in a new tab (SPEC §6). */
function withLinks(text: string): ComponentChildren {
  const out: ComponentChildren[] = [];
  let last = 0;
  for (const { at, end, href } of findLinks(text)) {
    out.push(
      text.slice(last, at),
      // Labelled with the address it opens: a look-alike host shows in its punycode form.
      <a key={at} href={href} target="_blank" rel="noopener noreferrer">
        {href}
      </a>,
    );
    last = end;
  }
  out.push(text.slice(last));
  return out;
}

/** The arguments of an `Agent` call that the start card's head shows (or leaves out: the prompt
 *  is opened below it): the line of the other arguments in its opened body has none of them but
 *  where the head leaves them out, the type on a screen 480 px wide or less and the background
 *  on a phone. */
const HEAD_FIELDS = new Set(['description', 'prompt', 'subagent_type', 'run_in_background']);

/** A subagent the agent started (its `Agent` call) or resumed (a `SendMessage` whose result
 *  names the stopped subagent it brought back): a card of its own in the project's colour,
 *  not a row of a tool group, two lines that never wrap, a long text cut. The head: the agent
 *  icon, "Agent started:" ("Agent resumed:", "Agent:" on a phone), the task (a resuming
 *  message's summary), the subagent's type (not on a screen 480 px wide or less) and whether it
 *  was sent to the background (not on a phone); under it the subagent's state: running
 *  ("Running", or what it does now) with its tokens (on a phone the count without the word), tool
 *  calls (not on a phone) and run time (ticking), in the background, done with its run time,
 *  failed with the error, stopped. The head opens the subagent's prompt as Markdown, as the end
 *  card opens its report, under a muted line of the call's other arguments (and of what the head
 *  leaves out: its type on a screen 480 px wide or less, its background on a phone); a call
 *  without a prompt opens its arguments and result. A resumed subagent's head has no type and no
 *  background chip, and it opens the message sent to it as Markdown. */
function SubagentCard({ block, actions }: { block: Extract<Block, { kind: 'subagent' }>; actions: ChatActions }) {
  const [open, setOpen] = useState(false);
  const { call, result } = block;
  const s = subagentState(call, result, actions.timeline);
  const t = useNow(1000, s.state === 'running', actions.now);
  const args = callArgs(call.payload.args_preview);
  const resumed = !subagentTool(call.payload.tool);
  const type = typeof args.subagent_type === 'string' ? args.subagent_type : '';
  const task = subagentTask(call);
  // The prompt comes last in the preview, so a cut one still gives the other fields whole.
  const read = open ? cutJson(call.payload.args_preview) : undefined;
  const fields = read && isRecord(read.value) ? read.value : undefined;
  const sent = fields?.[resumed ? 'message' : 'prompt'];
  const prompt = typeof sent === 'string' ? sent : undefined;
  const other = fields && !resumed
    ? fieldsLine(Object.fromEntries(Object.entries(fields).filter(([k]) => !HEAD_FIELDS.has(k))))
    : '';
  const background = args.run_in_background === true;
  let status: ComponentChildren;
  switch (s.state) {
    case 'running': {
      const activity = s.live && activityOf(s.live);
      status = (
        <>
          <span class="pulse-dot" aria-hidden="true" />
          {/* What it does now says it runs: the CLI's often starts "Running …" itself. */}
          {activity ? (
            <span class="subagent-activity">{activity}</span>
          ) : (
            <span class="subagent-state">Running</span>
          )}
          <Stats
            cls="subagent-stats"
            a={s.live ?? {}}
            ms={s.live ? s.live.duration_ms + Math.max(0, t - actions.timeline.liveAgentsAt) : t - Date.parse(call.ts)}
          />
        </>
      );
      break;
    }
    case 'background':
      status = <span class="subagent-state">In background</span>;
      break;
    case 'done':
      status = (
        <>
          <StateMark state="ok" />
          <span class="subagent-state">{s.ms !== undefined ? `Done · ${elapsed(s.ms)}` : 'Done'}</span>
        </>
      );
      break;
    case 'failed':
      status = (
        <>
          <StateMark state="error" />
          <span class="subagent-state">Failed</span>
          {result?.payload.error_text && <span class="subagent-error">{result.payload.error_text}</span>}
        </>
      );
      break;
    case 'stopped':
      status = <span class="subagent-state">Stopped</span>;
      break;
  }
  return (
    <section class={`subagent subagent-${s.state} ${open ? 'is-open' : ''}`} aria-label="Subagent" data-rx-seq={reactable(actions, call.seq)}>
      <button type="button" class="subagent-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span class="subagent-icon">
          <IconAgent />
        </span>
        <span class="subagent-label">
          Agent<span class="subagent-verb"> {resumed ? 'resumed' : 'started'}</span>:
        </span>
        {task && <span class="subagent-task">{task}</span>}
        {type && <span class="subagent-type">{type}</span>}
        {args.run_in_background === true && <span class="subagent-chip">background</span>}
        <span class="chevron">
          <IconChevron />
        </span>
      </button>
      <div class="subagent-status">{status}</div>
      {open &&
        (prompt !== undefined ? (
          <>
            {/* What shows where (styles.css): the other fields everywhere, the background on a
                phone, the type on a screen 480 px wide or less, which is a phone too; so the type
                is followed by whatever else there is, the background by the other fields. */}
            {(type || background || other) && (
              <div class={`subagent-args${other ? '' : background ? ' subagent-args-phone' : ' subagent-args-lone'}`}>
                {type && (
                  <span class="subagent-args-type">
                    {fieldsLine({ subagent_type: type })}
                    {(background || other) && ', '}
                  </span>
                )}
                {background && (
                  <span class="subagent-args-bg">
                    {fieldsLine({ run_in_background: true })}
                    {other && ', '}
                  </span>
                )}
                {other}
              </div>
            )}
            <SubagentPrompt
              text={prompt}
              cut={read?.cut}
              word={resumed ? 'message' : 'prompt'}
              rxText={call.seq}
              marks={ownMarks(actions, call.seq)}
            />
          </>
        ) : (
          <ToolCallBody call={call} result={result} actions={actions} />
        ))}
    </section>
  );
}

/** A Workflow the agent started (its `Workflow` call): a card of the subagent's family. The head:
 *  "Workflow:" and its title; under it its state: running (the phase it is in and how many agents
 *  ended) with its tokens, tool calls and run time, waiting for permission, in the background, done
 *  with its run time and what its notification's `usage` says, failed with the error, stopped. Then,
 *  while its progress
 *  is known (its row, else its notification), a line for each phase. The head opens each phase's
 *  agents under it, those of no phase first, and a button for the call's script and result; with
 *  no progress known it opens those at once. */
function WorkflowCard({ block, actions }: { block: Extract<Block, { kind: 'workflow' }>; actions: ChatActions }) {
  const [open, setOpen] = useState(false);
  const [script, setScript] = useState(false);
  const { call, result } = block;
  const { state: s, end, asks } = workflowState(call, result, actions.timeline);
  const running = s.state === 'running';
  const t = useNow(1000, running, actions.now);
  const age = s.live ? Math.max(0, t - actions.timeline.liveAgentsAt) : 0;
  const progress = s.live ? s.live.workflow : end?.payload.workflow;
  const summary = progress && workflowSummary(progress, age, running);
  const title = workflowTitle(call, result, s.live);
  let status: ComponentChildren;
  switch (s.state) {
    case 'running': {
      const words = summary && workflowWords(summary);
      status = (
        <>
          <span class="pulse-dot" aria-hidden="true" />
          <span class="subagent-state wf-words">{words || 'Running'}</span>
          <Stats cls="subagent-stats" a={s.live ?? {}} ms={s.live ? s.live.duration_ms + age : t - Date.parse(call.ts)} />
        </>
      );
      break;
    }
    case 'background':
      status = <span class="subagent-state">{asks ? 'Waiting for permission' : 'In background'}</span>;
      break;
    case 'done': {
      const usage = end?.payload.usage;
      status = (
        <>
          <StateMark state="ok" />
          <span class="subagent-state">{s.ms !== undefined ? `Done · ${elapsed(s.ms)}` : 'Done'}</span>
          {usage && <Stats cls="subagent-stats" a={usage} />}
        </>
      );
      break;
    }
    case 'failed':
      status = (
        <>
          <StateMark state="error" />
          <span class="subagent-state">Failed</span>
          {result?.payload.error_text && <span class="subagent-error">{result.payload.error_text}</span>}
        </>
      );
      break;
    case 'stopped':
      status = <span class="subagent-state">Stopped</span>;
      break;
  }
  const agents = (list: WorkflowAgent[]) =>
    list.map((a, i) => (
      <li key={i} class="wf-row wf-agent">
        <WorkflowMark state={a.state === 'queued' || a.state === 'unknown' ? 'waiting' : a.state} />
        <span class="wf-name">{a.label}</span>
        <span class="wf-what">{a.error ?? a.activity}</span>
        <span class="subagent-stats">
          {[a.total_tokens === undefined ? '' : tokens(a.total_tokens), a.duration_ms === undefined ? '' : elapsed(a.duration_ms)]
            .filter(Boolean)
            .join(' · ')}
        </span>
      </li>
    ));
  return (
    <section class={`subagent subagent-${s.state} ${open ? 'is-open' : ''}`} aria-label="Workflow" data-rx-seq={reactable(actions, call.seq)}>
      <button type="button" class="subagent-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span class="subagent-icon">
          <IconWorkflow />
        </span>
        <span class="subagent-label">Workflow:</span>
        {title && <span class="subagent-task">{title}</span>}
        <span class="chevron">
          <IconChevron />
        </span>
      </button>
      <div class="subagent-status">{status}</div>
      {summary && (summary.phases.length > 0 || (open && summary.loose.length > 0)) && (
        <ul class="wf-list">
          {open && agents(summary.loose)}
          {summary.phases.map((p, i) => (
            <Fragment key={`phase-${i}`}>
              <li class="wf-row wf-phase">
                <WorkflowMark state={p.state} />
                <span class="wf-name">{p.name}</span>
                <span class="wf-count">{p.agents.length > 0 && `${p.done} of ${count(p.agents.length, 'agent')}`}</span>
                <span class="subagent-stats">{p.ms !== undefined && elapsed(p.ms)}</span>
              </li>
              {open && agents(p.agents)}
            </Fragment>
          ))}
        </ul>
      )}
      {open &&
        (progress ? (
          <>
            <button type="button" class="wf-script" aria-expanded={script} onClick={() => setScript(!script)}>
              Script and result
              <span class="chevron">
                <IconChevron size={12} />
              </span>
            </button>
            {script && <ToolCallBody call={call} result={result} actions={actions} />}
          </>
        ) : (
          <ToolCallBody call={call} result={result} actions={actions} />
        ))}
    </section>
  );
}

/** The mark of a phase's or an agent's line: a hollow dot before it starts, the pulse dot while it
 *  runs, the check, the cross, or the stop sign. */
function WorkflowMark({ state }: { state: WorkflowPhase['state'] }) {
  if (state === 'done') return <StateMark state="ok" />;
  if (state === 'failed') return <StateMark state="error" />;
  if (state === 'running') return <StateMark state="running" />;
  if (state === 'stopped')
    return (
      <span class="mark mark-no" role="img" aria-label="stopped">
        <IconStop size={10} />
      </span>
    );
  return <span class="wf-wait" role="img" aria-label="not started" />;
}

/** A subagent's prompt as Markdown, in the end card's text style; `cut`: the call's preview ended
 *  inside it (`word`: what the text is called in the note that says so). Opened start card and the
 *  subagent's history panel show it. */
export function SubagentPrompt({
  text,
  cut,
  word = 'prompt',
  rxText,
  marks,
}: {
  text: string;
  cut?: boolean;
  word?: string;
  /** The prompt takes reactions: the `seq` of the call, and the marks on it (reactions.ts). */
  rxText?: number;
  marks?: readonly TextMark[];
}) {
  return (
    <>
      <Markdown class="subagent-prompt" text={text} marks={marks} rxText={rxText} />
      {cut && <div class="subagent-prompt-cut muted">The {word} is cut: the rest is not shown.</div>}
    </>
  );
}

/** Where a subagent ended (its notification, or the result of one that ran in the
 *  foreground): a lighter card of the start card's family, two lines that never wrap. The
 *  head: the state's mark, "Agent finished:" ("Agent:" on a phone), the task, "done", "failed"
 *  or "stopped", the tokens and tool calls its notification's `usage` says (since 0.181; on a
 *  phone the token count alone) and, on the call's first end, the run time from the call; under
 *  it the end's text on one line, without Markdown marks; the head opens the whole text as
 *  Markdown. An end whose call is not loaded has no task, and its run time is the `usage`'s. */
function SubagentEndCard({ block, actions }: { block: Extract<Block, { kind: 'subagent-end' }>; actions: ChatActions }) {
  const [open, setOpen] = useState(false);
  // Its open text takes reactions (SPEC 0.330).
  const seq = block.end.seq;
  const e = subagentEnd(block.call, block.end);
  const usage = (block.end.type === 'system' && block.end.payload.usage) || {};
  const ms = block.first ? e.ms : undefined;
  const task = block.call ? subagentTask(block.call) : '';
  // A report runs to tens of KB; its first 2000 characters are wider than any window.
  const peek = useMemo(() => markdownLine(e.text.slice(0, 2000)), [e.text]);
  return (
    <section class={`subagent subagent-end subagent-${e.state} ${open ? 'is-open' : ''}`} aria-label="Subagent ended" data-rx-seq={reactable(actions, seq)}>
      <button type="button" class="subagent-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span class="subagent-icon">
          {e.state === 'stopped' ? (
            <span class="mark mark-no" role="img" aria-label="stopped">
              <IconStop size={10} />
            </span>
          ) : (
            <StateMark state={e.state === 'done' ? 'ok' : 'error'} />
          )}
        </span>
        <span class="subagent-label">
          Agent<span class="subagent-verb"> finished</span>:
        </span>
        {task && <span class="subagent-task">{task}</span>}
        <span class="subagent-state">{e.state}</span>
        {stats(usage, ms) && <Stats cls="subagent-stats" a={usage} ms={ms} />}
        <span class="chevron">
          <IconChevron />
        </span>
      </button>
      {open ? <Markdown class="subagent-end-text" text={e.text} marks={ownMarks(actions, seq)} rxText={seq} /> : <div class="subagent-end-peek">{peek}</div>}
    </section>
  );
}

/** "Other" of a question with options: whether it is chosen, and its text. */
interface OtherAnswer {
  on: boolean;
  text: string;
}

/** What the user made of an option of the agent's question: its label and its description as they
 *  stand in the fields of the chosen option. */
interface OptionEdit {
  label: string;
  desc: string;
}

/** What goes to the agent for an option: its label as the agent wrote it when neither text was
 *  edited; else the label as edited, and, when the description differs from the agent's, after
 *  it ` — ` and the description. Each part is trimmed and one left empty is dropped. */
function optionAnswer(label: string, desc: string | undefined, edit: OptionEdit | undefined): string {
  if (!edit) return label;
  const text = edit.label === label ? label : edit.label.trim();
  const described = edit.desc.trim();
  return [text, described !== (desc ?? '').trim() ? described : ''].filter((part) => part !== '').join(' — ');
}

/** The text of a chosen option's label or description, edited in place: one line however it is
 *  typed (Enter answers, as in Other), as tall as its text. */
function OptionField({
  class: cls,
  value,
  label,
  onValue,
  kept,
  ...focus
}: {
  class: string;
  value: string;
  label: string;
  onValue: (value: string) => void;
  /** The edit is kept on the device with the card's other choices (`data-kept`, as Other). */
  kept: boolean;
  onFocus?: () => void;
  onBlur?: (e: FocusEvent) => void;
}) {
  const box = useRef<HTMLTextAreaElement>(null);
  // Shrunk first: `scrollHeight` is not less than the box's own height.
  const fit = () => {
    const el = box.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  };
  useLayoutEffect(fit, [value]);
  // The text wraps again when the card gets wider or narrower.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    let width = el.offsetWidth;
    let frame = 0;
    const watch = new ResizeObserver(() => {
      if (el.offsetWidth === width) return;
      width = el.offsetWidth;
      // Not inside the observer's own delivery: the height it sets resizes the field again.
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(fit);
    });
    watch.observe(el);
    return () => {
      cancelAnimationFrame(frame);
      watch.disconnect();
    };
  }, []);
  return (
    <textarea
      ref={box}
      class={`${cls} choice-edit`}
      rows={1}
      value={value}
      aria-label={label}
      data-kept={kept ? '' : undefined}
      onInput={(e) => onValue((e.currentTarget as HTMLTextAreaElement).value.replace(/[\r\n]+/g, ' '))}
      onKeyDown={(e) => {
        if (e.key !== 'Enter' || e.isComposing) return;
        e.preventDefault();
        (e.currentTarget as HTMLTextAreaElement).form?.requestSubmit();
      }}
      {...focus}
    />
  );
}

/** The agent's questions (AskUserQuestion), as the tab asks them: a question's header, each
 *  option's description under its label, checkboxes for a multi question, and "Other" whose
 *  text is the answer (with multi, beside the checked labels). An MCP server's request
 *  (`server`) is headed by the server, has its text above the questions, its link with Done in
 *  place of questions, no "Other", its required fields marked, and Decline. The options'
 *  previews (SPEC 0.199) are plain text, never rendered: on a desktop beside the options, the
 *  one of the option last under the pointer while the pointer is over the question, or of the
 *  option with the keyboard focus (kept when the focus moves into the preview), else of the
 *  chosen one, else the first one that has a preview; on a phone under the chosen option. The
 *  label and the description of the chosen option of the agent's own question are fields while the
 *  card is open: what they say goes to the agent in place of the label. The cross on the agent's
 *  own question declines it, while the agent waits for the answer. */
export function ClarifyCard({ event, actions }: { event: EventOf<'clarify.request'>; actions: ChatActions }) {
  const p = event.payload;
  const fate = actions.timeline.requestFate(p.request_id);
  // Questions a worker restart or Stop cancelled are answered by a message, as the VS Code tab
  // offers an earlier question again (`web:161989`), until a message of the user stands after
  // the cancel: that message, when it is the answer (`web:162093`), says what was chosen; any
  // other closes the card. Any other cancel closes it at once.
  // An MCP server's request is not: a message goes to the agent, not to the server.
  const earlier =
    p.server === undefined &&
    !fate.response &&
    (fate.cancel?.reason === 'worker_restart' || fate.cancel?.reason === 'stopped');
  const after = earlier ? actions.timeline.userMessageAfter(fate.cancelSeq!) : undefined;
  const replayed = after && earlierAnswers(after.text.trim(), p.questions);
  // An answer whose message failed to be sent is not given yet.
  const answeredLater = !!replayed && !after!.failed;
  const later = earlier && !after && !!actions.send;
  const open = (!fate.response && !fate.cancel) || later;
  const drafts = actions.answerDrafts;
  const [kept] = useState(() => drafts?.answerDraft(event.session_id, p.request_id));
  const [answers, setAnswers] = useState<Record<string, ClarifyAnswer>>(kept?.answers ?? {});
  const [others, setOthers] = useState<Record<string, OtherAnswer>>(kept?.others ?? {});
  // Per question and option index, the option as the user edited it; kept when another option is
  // chosen, so the edit is there when the option is chosen again.
  const [edits, setEdits] = useState<Record<string, Record<number, OptionEdit>>>(kept?.edits ?? {});
  // Options chosen (or Other) and not sent are kept while the card is open, so leaving the chat
  // or reloading the page does not lose them; a closed card keeps nothing.
  const chosen =
    Object.values(answers).some((v) => (Array.isArray(v) ? v.length > 0 : v.trim() !== '')) ||
    Object.values(others).some((o) => o.on || o.text.trim() !== '');
  useEffect(() => {
    drafts?.setAnswerDraft(event.session_id, p.request_id, open && chosen ? { answers, others, edits } : null);
  }, [open, answers, others, edits]);
  // Per question, the option under the pointer or the keyboard focus (desktop previews).
  const [pointed, setPointed] = useState<Record<string, number>>({});
  const { busy, error, run } = useAction();
  const phone = useIsPhone();
  const given = fate.response && 'answers' in fate.response ? fate.response.answers : replayed;
  const declined = !!fate.response && 'action' in fate.response && fate.response.action === 'decline';
  const href = p.url ? safeHref(p.url) : null;

  const point = (q: ClarifyQuestion, i: number) => setPointed((pt) => ({ ...pt, [q.id]: i }));
  // Without an option, whichever one is pointed at.
  const unpoint = (q: ClarifyQuestion, i?: number) =>
    setPointed((pt) => {
      if (!(q.id in pt) || (i !== undefined && pt[q.id] !== i)) return pt;
      const rest = { ...pt };
      delete rest[q.id];
      return rest;
    });

  const set = (q: ClarifyQuestion, v: string, checked: boolean) => {
    setAnswers((a) => {
      if (!q.multi) return { ...a, [q.id]: v };
      const cur = Array.isArray(a[q.id]) ? (a[q.id] as string[]) : [];
      return { ...a, [q.id]: checked ? [...cur, v] : cur.filter((x) => x !== v) };
    });
    // A single answer: an option takes the place of Other.
    if (!q.multi && q.options?.length) setOthers((o) => (o[q.id]?.on ? { ...o, [q.id]: { ...o[q.id], on: false } } : o));
  };
  const setOther = (q: ClarifyQuestion, change: Partial<OtherAnswer>) => {
    setOthers((o) => ({ ...o, [q.id]: { ...(o[q.id] ?? { on: false, text: '' }), ...change } }));
    // A single answer: Other takes the place of the chosen option.
    if (!q.multi && change.on) {
      setAnswers((a) => {
        const rest = { ...a };
        delete rest[q.id];
        return rest;
      });
    }
  };
  const setEdit = (q: ClarifyQuestion, i: number, change: Partial<OptionEdit>) =>
    setEdits((all) => {
      const was = all[q.id]?.[i] ?? { label: q.options![i], desc: q.option_descriptions?.[i] ?? '' };
      return { ...all, [q.id]: { ...all[q.id], [i]: { ...was, ...change } } };
    });
  // What an option is answered with: its label, or what the user made of it.
  const answerOf = (q: ClarifyQuestion, i: number) =>
    optionAnswer(q.options![i], q.option_descriptions?.[i], edits[q.id]?.[i]);
  // What goes to the agent: the options picked as the user edited them, and an Other chosen with
  // nothing typed is "Other", as the tab sends it.
  const collect = (): Record<string, ClarifyAnswer> => {
    const out = { ...answers };
    for (const q of p.questions) {
      if (!q.options?.length) continue;
      const sent = (label: string) => answerOf(q, q.options!.indexOf(label));
      const picked = out[q.id];
      if (Array.isArray(picked)) out[q.id] = picked.map(sent).filter((text) => text.trim() !== '');
      else if (picked !== undefined) out[q.id] = sent(picked);
      const o = others[q.id];
      if (!o?.on) continue;
      const typed = o.text.trim() || 'Other';
      const cur = out[q.id];
      out[q.id] = q.multi ? [...(Array.isArray(cur) ? cur : []), typed] : typed;
    }
    return out;
  };
  // Answer waits for an answer to every question, as in the VS Code tab: an option picked, a
  // text typed, or Other chosen.
  const toSend = collect();
  const complete = p.questions.every((q) => {
    const v = toSend[q.id];
    return Array.isArray(v) ? v.length > 0 : v !== undefined && v.trim() !== '';
  });
  // An MCP server's form waits for what its schema says, which a server on the MCP SDK checks
  // the answer against: every required field answered, an integer or a number that reads as one
  // to the worker too (a safe integer; a decimal number, not `0x10`).
  const fits = p.questions.every((q) => {
    const v = toSend[q.id];
    const t = (Array.isArray(v) ? v.join(', ') : (v ?? '')).trim();
    if (t === '') return !q.required;
    if (q.input === 'integer') return /^-?\d+$/.test(t) && Number.isSafeInteger(Number(t));
    if (q.input === 'number') return /^-?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(t) && Number.isFinite(Number(t));
    return true;
  });
  const ready = p.server === undefined ? complete : fits;
  // What a question shows: the options picked and Other; once answered, what was sent, an
  // answer that is neither an option's label nor an option as edited being the text of Other.
  const shown = (q: ClarifyQuestion): { picked: string[]; edited: boolean[]; other: OtherAnswer } => {
    const opts = q.options ?? [];
    if (!given) {
      const cur = answers[q.id];
      const picked = Array.isArray(cur) ? cur : cur === undefined ? [] : [cur];
      return { picked, edited: opts.map((o) => picked.includes(o)), other: others[q.id] ?? { on: false, text: '' } };
    }
    const v = given[q.id];
    const vals = Array.isArray(v) ? v : v === undefined ? [] : [v];
    const sentAt = (x: string, i: number) => x === opts[i] || x === answerOf(q, i);
    const typed = vals.filter((x) => !opts.some((_, i) => sentAt(x, i)));
    return {
      picked: opts.filter((_, i) => vals.some((x) => sentAt(x, i))),
      // An edit of this card is what an option shows only if it is what was sent.
      edited: opts.map((o, i) => answerOf(q, i) !== o && vals.includes(answerOf(q, i))),
      other: { on: typed.length > 0, text: typed.join(', ') },
    };
  };

  // What each question shows, once: the texts drawn and the fields that stand in place of text.
  const rxText = event.seq;
  const views = p.questions.map((q) => {
    const s = shown(q);
    const options = (q.options ?? []).map((o, i) => {
      const picked = s.picked.includes(o);
      // The chosen option of the agent's question, while it can be answered, is edited in place;
      // once answered, it shows what was sent.
      const editing = picked && open && p.server === undefined;
      const edited = picked && s.edited[i] ? edits[q.id]?.[i] : undefined;
      const desc = q.option_descriptions?.[i];
      return { picked, editing, label: edited ? edited.label : o, desc, shownDesc: edited ? edited.desc : desc, descField: editing && !!desc };
    });
    return { s, header: [q.header, q.required && 'required'].filter(Boolean).join(' · '), options };
  });
  // Its texts take reactions (SPEC 0.360): the marks go to the text that holds the piece, the
  // texts being one run in the order they are drawn, under the place each is drawn at.
  const rxTexts: { place: string; text: string }[] = [];
  if (p.message) rxTexts.push({ place: 'message', text: p.message });
  p.questions.forEach((q, qi) => {
    const v = views[qi];
    if (v.header) rxTexts.push({ place: `${q.id}:header`, text: v.header });
    rxTexts.push({ place: `${q.id}:text`, text: q.text });
    v.options.forEach((o, i) => {
      if (!o.editing) rxTexts.push({ place: `${q.id}:label${i}`, text: o.label });
      if (!o.descField && o.shownDesc) rxTexts.push({ place: `${q.id}:desc${i}`, text: o.shownDesc });
    });
  });
  const rxMarks = new Map(splitMarks(ownMarks(actions, event.seq), rxTexts).map((m, i) => [rxTexts[i].place, m] as const));
  return (
    <form
      class={`card card-clarify ${open ? 'is-open' : 'is-closed'}`}
      data-rx-seq={reactable(actions, event.seq)}
      onSubmit={(e) => {
        e.preventDefault();
        if (later) {
          const text = earlierAnswer(p.questions, collect());
          if (complete && text !== undefined) actions.send!(text);
        } else if (open && ready) {
          run(() => (p.server === undefined ? actions.answer(p.request_id, toSend) : actions.answer(p.request_id, toSend, 'accept')));
        }
      }}
    >
      <div class="card-title">
        {p.server === undefined ? `${asker(p.subagent, 'Agent')} asks` : `${p.server} asks`}
        {open && !later && p.server === undefined && (
          <button
            type="button"
            class="icon-btn clarify-decline"
            title="Don't answer; the agent is told not to ask again"
            aria-label="Don't answer"
            disabled={busy}
            onClick={() => run(() => actions.answer(p.request_id, {}, 'decline'))}
          >
            <IconCross />
          </button>
        )}
      </div>
      {p.message && <Plain class="clarify-message" text={p.message} rxText={rxText} marks={rxMarks.get('message')} />}
      {p.url && (
        <div class="clarify-link">
          {href ? (
            <a href={href} target="_blank" rel="noopener noreferrer">
              {href}
            </a>
          ) : (
            p.url
          )}
        </div>
      )}
      {p.questions.map((q, qi) => {
        const { s, header, options } = views[qi];
        const name = `${p.request_id}-${q.id}`;
        const other = {
          name,
          'aria-label': 'Other',
          checked: s.other.on,
          onChange: (e: Event) => setOther(q, { on: (e.currentTarget as HTMLInputElement).checked }),
        };
        const previews = q.option_previews?.some((v) => v) ? q.option_previews : undefined;
        const chosen = q.options?.findIndex((o) => s.picked.includes(o)) ?? -1;
        // A desktop shows beside the options the preview of the option pointed at, else of the
        // chosen one, else the first one that has a preview.
        const beside =
          previews && !phone ? (pointed[q.id] ?? (chosen >= 0 ? chosen : previews.findIndex((v) => v))) : undefined;
        // The pointed option stays while the pointer is over the question, so its preview can be
        // scrolled and selected; the Other row and leaving the question let it go.
        const hoverOf = (i: number) => (beside === undefined ? {} : { onMouseEnter: () => point(q, i) });
        // Focus that moves into the preview column (a scrollable <pre>) keeps the option too.
        const focusOf = (i: number) =>
          beside === undefined
            ? {}
            : {
                onFocus: () => point(q, i),
                onBlur: (e: FocusEvent) => {
                  const to = e.relatedTarget as Element | null;
                  if (!to?.closest('.question-preview')) unpoint(q, i);
                },
              };
        const choices = (
          <>
            {q.options?.map((o, i) => {
              const { picked, editing, label, shownDesc, descField } = options[i];
              const preview = previews?.[i];
              const input = {
                name,
                value: o,
                'aria-label': editing ? o : undefined,
                checked: picked,
                onChange: (e: Event) => set(q, o, (e.currentTarget as HTMLInputElement).checked),
                ...focusOf(i),
              };
              return (
                <Fragment key={o}>
                  <label
                    class="choice"
                    onClick={(e) => {
                      if ((e.target as Element).tagName === 'INPUT') return;
                      // A click on the label that is not on the box is not the user's choice while the
                      // fields are in it (a selection made in a field and released beside it), nor
                      // when it ends a drag that selected some of the option's text: WebKit clicks
                      // the label then, and it would toggle the box or take the focus.
                      if (editing || (open && selectionIn(e.currentTarget))) e.preventDefault();
                    }}
                    {...hoverOf(i)}
                  >
                    {q.multi ? <input type="checkbox" {...input} /> : <input type="radio" {...input} />}
                    <span class="choice-body">
                      {editing ? (
                        <OptionField class="choice-label" label={`Edit “${o}”`} value={label} onValue={(v) => setEdit(q, i, { label: v })} kept={!!drafts} {...focusOf(i)} />
                      ) : (
                        <Plain tag="span" class="choice-label" text={label} rxText={rxText} marks={rxMarks.get(`${q.id}:label${i}`)} />
                      )}
                      {descField ? (
                        <OptionField class="choice-desc" label={`Edit the description of “${o}”`} value={shownDesc ?? ''} onValue={(v) => setEdit(q, i, { desc: v })} kept={!!drafts} {...focusOf(i)} />
                      ) : (
                        shownDesc && <Plain tag="span" class="choice-desc" text={shownDesc} rxText={rxText} marks={rxMarks.get(`${q.id}:desc${i}`)} />
                      )}
                    </span>
                  </label>
                  {/* A phone opens the preview under the chosen option. */}
                  {phone && picked && !!preview && <pre class="pre choice-preview">{preview}</pre>}
                </Fragment>
              );
            })}
            {!!q.options?.length && p.server === undefined && (
              <div class="choice choice-other" onMouseEnter={beside === undefined ? undefined : () => unpoint(q)}>
                {q.multi ? <input type="checkbox" {...other} /> : <input type="radio" {...other} />}
                {/* Typing into the field chooses Other, as in the tab. */}
                <input
                  class="input"
                  type="text"
                  placeholder="Other"
                  aria-label="Other answer"
                  data-kept={drafts ? '' : undefined}
                  value={s.other.text}
                  onInput={(e) => {
                    const text = (e.currentTarget as HTMLInputElement).value;
                    setOther(q, text.trim() ? { text, on: true } : { text });
                  }}
                />
              </div>
            )}
          </>
        );
        return (
          <fieldset key={q.id} class={previews ? 'question question-previews' : 'question'} disabled={!open || busy}>
            <legend>
              {header && <Plain tag="span" class="question-header" text={header} rxText={rxText} marks={rxMarks.get(`${q.id}:header`)} />}
              <Plain tag="span" class="question-text" text={q.text} rxText={rxText} marks={rxMarks.get(`${q.id}:text`)} />
            </legend>
            {previews && beside !== undefined ? (
              <div class="question-split" onMouseLeave={() => unpoint(q)}>
                <div class="question-choices">{choices}</div>
                {/* Every preview in one cell, only the current one visible: the column is as tall
                    as the tallest preview, so the options do not move under the pointer. */}
                <div class="question-preview">
                  {previews.map((v, i) =>
                    v ? (
                      <pre
                        key={i}
                        class="pre choice-preview"
                        style={i === beside ? undefined : { visibility: 'hidden' }}
                        aria-hidden={i === beside ? undefined : 'true'}
                      >
                        {v}
                      </pre>
                    ) : null,
                  )}
                </div>
              </div>
            ) : (
              choices
            )}
            {!q.options?.length && (
              <input
                class="input"
                type="text"
                data-kept={drafts ? '' : undefined}
                value={String((given ?? answers)[q.id] ?? '')}
                onInput={(e) => set(q, (e.currentTarget as HTMLInputElement).value, true)}
              />
            )}
          </fieldset>
        );
      })}
      {/* #129: what the server's form gets is not kept in the session's history. */}
      {p.server !== undefined && p.questions.length > 0 && (
        <div class="muted small clarify-note">Your answers go to {p.server} only; hqc keeps that you answered, not what.</div>
      )}
      {open && (
        <div class="actions">
          <button
            type="submit"
            class="btn btn-primary"
            disabled={busy || (later && earlierAnswer(p.questions, collect()) === undefined) || !ready}
          >
            {p.url ? 'Done' : 'Answer'}
          </button>
          {p.server !== undefined && (
            <button type="button" class="btn btn-ghost" disabled={busy} onClick={() => run(() => actions.answer(p.request_id, {}, 'decline'))}>
              Decline
            </button>
          )}
        </div>
      )}
      {(fate.response || answeredLater) && (
        <div class="outcome">{declined ? (p.server === undefined ? 'Not answered' : 'Declined') : p.url ? 'Done' : p.server !== undefined ? `Answers sent to ${p.server}` : 'Answers sent'}</div>
      )}
      {fate.cancel && !answeredLater && <div class="outcome">Cancelled: {CANCEL_LABELS[fate.cancel.reason]}</div>}
      {error && <div class="error-text">{error}</div>}
    </form>
  );
}

/** The message the VS Code tab sends for an earlier question it shows again (`web:162062`):
 *  the questions answered, in their order, the items of a multi answer joined by ", ";
 *  undefined when none is, as the tab then sends nothing. */
function earlierAnswer(questions: ClarifyQuestion[], answers: Record<string, ClarifyAnswer>): string | undefined {
  const given = questions.flatMap((q) => {
    const a = answers[q.id];
    const text = Array.isArray(a) ? a.join(', ') : a;
    return text ? [{ question: q.text, answer: text }] : [];
  });
  if (given.length === 0) return undefined;
  if (given.length === 1) return `${EARLIER_ONE}${given[0].question}": ${given[0].answer}`;
  return [EARLIER_SEVERAL, ...given.map((g) => `- "${g.question}": ${g.answer}`)].join('\n');
}

const EARLIER_ONE = 'Answering your earlier question "';
const EARLIER_SEVERAL = 'Answering your earlier questions:';

/** The answers a message in those words gives, read by the card's question texts as the tab
 *  reads them (`web:162093`), the items of a `multi` answer split at ", "; undefined when the
 *  message answers none of them. */
function earlierAnswers(text: string, questions: ClarifyQuestion[]): Record<string, ClarifyAnswer> | undefined {
  const texts = questions.map((q) => q.text);
  const found = new Map<string, string>();
  if (text.startsWith(EARLIER_ONE)) {
    // The longest question that fits: one may begin with another.
    let best: { question: string; marker: string } | undefined;
    for (const q of texts) {
      const marker = `${EARLIER_ONE}${q}": `;
      if (text.startsWith(marker) && (!best || marker.length > best.marker.length)) best = { question: q, marker };
    }
    if (best) found.set(best.question, text.slice(best.marker.length));
  } else if (text.startsWith(`${EARLIER_SEVERAL}\n`)) {
    const lines = text.slice(EARLIER_SEVERAL.length + 1);
    let at = 0;
    for (let i = 0; i < texts.length; i++) {
      const marker = `- "${texts[i]}": `;
      if (!lines.startsWith(marker, at)) continue;
      const from = at + marker.length;
      let to = lines.length;
      for (let j = i + 1; j < texts.length; j++) {
        const next = lines.indexOf(`\n- "${texts[j]}": `, from);
        if (next !== -1 && next < to) to = next;
      }
      found.set(texts[i], lines.slice(from, to));
      at = to + 1;
    }
  }
  const out: Record<string, ClarifyAnswer> = {};
  for (const q of questions) {
    const a = found.get(q.text);
    if (a !== undefined) out[q.id] = q.multi ? a.split(', ') : a;
  }
  return Object.keys(out).length ? out : undefined;
}

function InvalidCard({ invalid }: { invalid: InvalidEvent }) {
  const type = (invalid.raw as { type?: unknown })?.type;
  return (
    <details class="card card-unknown card-invalid">
      <summary>Malformed event · {typeof type === 'string' ? type : '?'}</summary>
      <div class="error-text">{invalid.error}</div>
      <pre class="pre">{JSON.stringify(invalid.raw, null, 2)}</pre>
    </details>
  );
}
