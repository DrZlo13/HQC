// What the feed draws, built from the timeline's items (T26): runs of tool calls fold into
// one group, and every agent message stays a message of its own (what it writes is for the
// user). The agent's thinking is drawn as the user picked (SPEC 0.295): `separate`, a block of
// its own that ends the group before it, so a group holds calls only; `folded`, a row of the
// group it comes in (it opens one when none is open), so everything between two of the agent's
// texts is one group with its thinking inside, and a group of thinking only is a group too, with
// the thinking as its head. Nothing drawn moves between a group and a block of its own as the
// feed grows, in either look. The `usage` after a
// final answer goes into the answer's meta line; a `tool.call` that an `approval.request` is for
// is shown by the request card, not as a row of its own. Messages
// between sessions (T51) are blocks of their own: the agent's `hqc_send` / `hqc_ask` call and
// the ask's result, and the final message answering a question with the attachments and sends
// of its turn. A subagent the agent starts (its `Agent` call) is a block of its own too, with
// its result and its state, and so is its end: its notification, or its result when it ran in
// the foreground. A `Workflow` call is a block of its own too, with its result and its state.
// Any other task's notification, a Workflow's too, is a "Background task" line, and the output
// file the worker uploads after it folds into that line, not a card of its own. The calls of the
// agent's task list tools (`TodoWrite`, `TaskCreate`, …) are not tool calls of a group: the ones
// that follow each other are a block of their own, which says what they did to the list. Pure
// logic, no DOM.

import type { AgentTask, EventOf, FeedThinking, HqcEvent, LiveSubagent, Patch, ToolResult, WorkflowAgent, WorkflowProgress } from '../proto';
import { handoverRequest, type Item, type Timeline } from '../timeline';
import { count, oneLine } from './labels';

export type ToolRow =
  /** `unfinished`: a call without a result whose turn ended after it (SPEC §6). */
  | { kind: 'call'; key: string; call?: EventOf<'tool.call'>; result?: EventOf<'tool.result'>; unfinished?: boolean }
  | { kind: 'thinking'; key: string; event: EventOf<'agent.thinking' | 'agent.delta'> };

/** An `hqc_send` / `hqc_ask` call of this session's agent and its result (T51). */
export interface PeerCall {
  call: EventOf<'tool.call'>;
  result?: EventOf<'tool.result'>;
}

export type CallRow = Extract<ToolRow, { kind: 'call' }>;
/** A call of a task tool, with its call event always known. */
export type TaskCallRow = CallRow & { call: EventOf<'tool.call'> };

export type Block =
  | { kind: 'item'; key: string; item: Item }
  | { kind: 'agent'; key: string; event: EventOf<'agent.message'>; usage?: EventOf<'usage'> }
  | { kind: 'tools'; key: string; rows: ToolRow[] }
  /** Calls of the task list tools that follow each other, with only results and hidden events
   *  between them. */
  | { kind: 'tasks'; key: string; rows: TaskCallRow[] }
  /** A permission request, with the call it is for and what came of the call once it ran. */
  | { kind: 'approval'; key: string; event: EventOf<'approval.request'>; call?: EventOf<'tool.call'>; result?: EventOf<'tool.result'> }
  /** A subagent: a call of `Agent` (`Task` in older Claude Code) and its result, or a
   *  `SendMessage` that resumed a stopped one in the background. */
  | { kind: 'subagent'; key: string; call: EventOf<'tool.call'>; result?: EventOf<'tool.result'> }
  /** A call of `Workflow` and its result; where it ended is its notification's line. */
  | { kind: 'workflow'; key: string; call: EventOf<'tool.call'>; result?: EventOf<'tool.result'> }
  /** Where a subagent ended: its `task_notification`, or the result of one that ran in the
   *  foreground (`subagentEnd`); `first`: the call's first end, the only one that shows the run
   *  time (a later one, a SendMessage that continued the subagent, would count from the call).
   *  `call`: absent for a notification of a subagent whose call is not loaded (an older page). */
  | {
      kind: 'subagent-end';
      key: string;
      call?: EventOf<'tool.call'>;
      end: EventOf<'system'> | EventOf<'tool.result'>;
      first: boolean;
    }
  /** "↗ Sent to X": a call of `hqc_send` / `hqc_ask`. */
  | ({ kind: 'sent'; key: string } & PeerCall)
  /** "↙ Reply from X": the result of an `hqc_ask`. */
  | { kind: 'reply-from'; key: string; call: EventOf<'tool.call'>; result: EventOf<'tool.result'> }
  /** "↗ Reply to X": the final message answering a question, with the turn's attachments and
   *  the sends that went with it (T42). */
  | {
      kind: 'reply-to';
      key: string;
      event: EventOf<'agent.message'>;
      question: EventOf<'peer.message'>;
      files: EventOf<'attachment'>[];
      sends: PeerCall[];
      usage?: EventOf<'usage'>;
    }
  /** A background task's notification that is no subagent's end (the "Background task ·"
   *  line), with the output file the worker uploaded after it (SPEC §8.1), drawn inside the
   *  line. */
  | { kind: 'task'; key: string; event: EventOf<'system'>; files: EventOf<'attachment'>[] }
  /** The `script_call` lines of a script's MCP calls (SPEC 0.321) that follow each other with
   *  nothing between them: one line, or, from two, a fold of "N script calls". */
  | { kind: 'script-calls'; key: string; events: EventOf<'system'>[] };

/** Events the feed does not draw at all: `status` but an error with a reason (SPEC §17.1). */
function hidden(e: HqcEvent): boolean {
  return e.type === 'status' && (e.payload.state !== 'error' || !e.payload.detail);
}

/** What the exchanges between sessions take out of the feed's order (T51). */
interface Relays {
  /** Final messages that answer a question of this session, by their `seq`. */
  replies: Map<number, Extract<Block, { kind: 'reply-to' }>>;
  /** Events drawn inside a reply: its attachments and the sends that went with it. */
  inside: Set<number>;
  /** Messages in the asker that went with a reply (T42) and are drawn inside it. */
  folded: Set<number>;
}

function relays(items: Item[], timeline: Timeline): Relays {
  const evs = items.flatMap((it) => (it.kind === 'event' ? [it.event] : []));
  // Questions by `event_id`, with their place in `evs` (sorted by `seq`).
  const questions = new Map<string, number>();
  evs.forEach((e, i) => e.type === 'peer.message' && e.payload.mode === 'ask' && questions.set(e.event_id, i));
  const r: Relays = { replies: new Map(), inside: new Set(), folded: new Set() };
  evs.forEach((e, i) => {
    if (e.type !== 'agent.message' || !e.payload.final || !e.payload.in_reply_to) return;
    const qi = questions.get(e.payload.in_reply_to);
    const question = qi === undefined ? undefined : evs[qi];
    // A question that joined a running turn is answered by a send, not by a final message
    // (SPEC 0.302): one that names it, in a turn the runtime carried it into, is no reply.
    if (question?.type !== 'peer.message' || qi! > i || question.payload.joined) return;
    const block: Extract<Block, { kind: 'reply-to' }> = { kind: 'reply-to', key: `e${e.seq}`, event: e, question, files: [], sends: [] };
    // What the hub gives the asker with the reply (SPEC §7.1): the turn's attachments and its
    // sends to the asker that went `with_reply`.
    for (const x of evs.slice(qi! + 1, i)) {
      if (x.type === 'attachment') {
        block.files.push(x);
        r.inside.add(x.seq!);
      } else if (x.type === 'tool.call' && hqcTool(x.payload.tool) === 'send') {
        const result = timeline.resultFor(x.payload.call_id);
        if (sendResult(result)?.delivery !== 'with_reply') continue;
        block.sends.push({ call: x, result });
        r.inside.add(x.seq!);
      }
    }
    r.replies.set(e.seq!, block);
  });
  // In the asker, a send that went with a reply is also a `peer.message` without `delivery`:
  // the reply's block shows its text after the separator.
  const joined = new Set<string>();
  for (const e of evs) {
    if (e.type !== 'tool.result' || e.payload.error) continue;
    const call = timeline.callFor(e.payload.call_id);
    if (!call || hqcTool(call.payload.tool) !== 'ask') continue;
    const res = askResult(e);
    for (const part of splitReply(res.reply).slice(1)) joined.add(`${res.from}\n${part}`);
  }
  for (const e of evs) {
    if (e.type !== 'peer.message' || e.payload.mode !== 'send') continue;
    // The send that answered an ask whose question joined the target's turn (SPEC 0.302): the
    // hub marks it, and the ask's reply shows it.
    if (e.payload.reply_to_ask) r.folded.add(e.seq!);
    else if (joined.size && !e.delivery && joined.has(`${e.payload.from}\n${e.payload.text}`)) r.folded.add(e.seq!);
  }
  return r;
}

/** A run of calls: an open one takes the calls that follow. */
type Run = Extract<Block, { kind: 'tools' | 'tasks' }>;

/** `thinking`: how the agent's thinking is drawn (SPEC 0.295), the user's setting. */
export function buildFeed(items: Item[], timeline: Timeline, thinking: FeedThinking): Block[] {
  const out: Block[] = [];
  let group: Run | null = null;
  // The `script_call` lines that came while a group of calls was open: an event taken into a line
  // must not split a group, so they stand right after it, where it closes.
  let held: { key: string; event: EventOf<'system'> }[] = [];
  const close = () => {
    if (group && held.length) {
      out.push({ kind: 'script-calls', key: held[0].key, events: held.map((h) => h.event) });
      held = [];
    }
    group = null;
  };
  const rel = relays(items, timeline);
  // The latest start of each subagent so far, by its `agentId`: the `Agent` call of a background
  // launch, or the `SendMessage` that resumed it, as their results name it. A notification of the
  // agent without a call id belongs to the start before it.
  const launches = new Map<string, EventOf<'tool.call'>>();
  // The calls whose subagent has an end card already.
  const ended = new Set<string>();
  // The task lines, by the name of the output file the worker uploads for them.
  const tasks = new Map<string, Extract<Block, { kind: 'task' }>>();
  const end = (key: string, call: EventOf<'tool.call'> | undefined, e: EventOf<'system'> | EventOf<'tool.result'>) => {
    close();
    out.push({ kind: 'subagent-end', key, call, end: e, first: !call || !ended.has(call.payload.call_id) });
    if (call) ended.add(call.payload.call_id);
  };
  const turnEnd = timeline.lastTurnEnd();
  // The open run, else the one before: the calls of one batch run together, so a subagent's card
  // or the card of a subagent's end may stand between a call and its request.
  const runBefore = (): Run | undefined => {
    if (group) return group;
    for (let i = out.length - 1; i >= 0; i--) {
      const b = out[i];
      if (b.kind === 'tools' || b.kind === 'tasks') return b;
      if (b.kind !== 'subagent' && b.kind !== 'subagent-end' && b.kind !== 'workflow') return;
    }
  };
  // The run each call stands in, by its `call_id`.
  const runs = new Map<string, Run>();
  // A request's card; it takes the call it is for out of its run.
  const card = (key: string, e: EventOf<'approval.request'>) => {
    const id = e.payload.call_id;
    const g = id === undefined ? runBefore() : runs.get(id);
    const row = id === undefined ? g?.rows.at(-1) : g?.rows.find((r) => r.kind === 'call' && r.call?.payload.call_id === id);
    let call: EventOf<'tool.call'> | undefined;
    let result: EventOf<'tool.result'> | undefined;
    // A request that does not name its call: the last one, unless it is of another tool or its
    // result came before the request, which is another's then, such as a subagent's (its calls are
    // not in the feed, its requests are).
    const fits =
      id !== undefined ||
      (row?.kind === 'call' && row.call?.payload.tool === e.payload.tool && !(row.result && row.result.seq! < e.seq!));
    if (g && row?.kind === 'call' && fits) {
      ({ call, result } = row);
      const rows: ToolRow[] = g.rows;
      rows.splice(rows.indexOf(row), 1);
      // A run left with no row at all is no run; one left with thinking stays before the card.
      const empty = out.indexOf(g);
      if (!g.rows.length && empty >= 0) out.splice(empty, 1);
    }
    close();
    out.push({ kind: 'approval', key, event: e, call, result });
  };

  for (const it of items) {
    if (it.kind !== 'event') {
      close();
      out.push({ kind: 'item', key: it.key, item: it });
      continue;
    }
    const e = it.event;
    if (e.type === 'tool.result') {
      const call = timeline.callFor(e.payload.call_id);
      const agentId = call && startedAgent(call, e);
      if (call && agentId) launches.set(agentId, call);
    }
    if (hidden(e) || rel.inside.has(e.seq!) || rel.folded.has(e.seq!)) continue;
    switch (e.type) {
      case 'tool.call':
      case 'tool.result': {
        if (e.type === 'tool.call' && hqcTool(e.payload.tool)) {
          close();
          out.push({ kind: 'sent', key: it.key, call: e, result: timeline.resultFor(e.payload.call_id) });
          continue;
        }
        if (e.type === 'tool.call') {
          const result = timeline.resultFor(e.payload.call_id);
          const own = subagentCall(e, result) ? 'subagent' : e.payload.tool === 'Workflow' ? 'workflow' : undefined;
          if (own) {
            close();
            out.push({ kind: own, key: it.key, call: e, result });
            continue;
          }
        }
        if (e.type === 'tool.result') {
          const call = timeline.callFor(e.payload.call_id);
          if (call && hqcTool(call.payload.tool) === 'ask' && !e.payload.error) {
            close();
            out.push({ kind: 'reply-from', key: it.key, call, result: e });
            continue;
          }
          // A subagent that ran in the foreground ends here; a background launch's ends with
          // its notification.
          if (call && foregroundEnd(call, e)) {
            end(it.key, call, e);
            continue;
          }
          // A result is drawn in its call's row.
          if (call) continue;
        }
        if (e.type === 'tool.call' && taskTool(e.payload.tool)) {
          if (group?.kind !== 'tasks') {
            close();
            group = { kind: 'tasks', key: it.key, rows: [] };
            out.push(group);
          }
          const result = timeline.resultFor(e.payload.call_id);
          group.rows.push({ kind: 'call', key: it.key, call: e, result, unfinished: !result && e.seq! < turnEnd });
          runs.set(e.payload.call_id, group);
          continue;
        }
        if (group?.kind !== 'tools') {
          close();
          group = { kind: 'tools', key: it.key, rows: [] };
          out.push(group);
        }
        if (e.type === 'tool.call') {
          const result = timeline.resultFor(e.payload.call_id);
          group.rows.push({ kind: 'call', key: it.key, call: e, result, unfinished: !result && e.seq! < turnEnd });
          runs.set(e.payload.call_id, group);
        } else group.rows.push({ kind: 'call', key: it.key, result: e });
        continue;
      }
      // Separate: the thinking, stored or being written (the timeline's only `agent.delta` item),
      // is a block of its own and ends the group before it. Folded: a row of the open group.
      case 'agent.thinking':
      case 'agent.delta':
        // Hidden (SPEC 0.392): no trace of a thinking, stored or being written; the calls around
        // it are one run, as if it were not there.
        if (thinking === 'hidden' && (e.type === 'agent.thinking' || e.payload.thinking)) continue;
        if (thinking === 'folded' && (e.type === 'agent.thinking' || e.payload.thinking)) {
          // A text being written came before the thinking being written (the worker holds a text
          // until the next block of the response is stored) and is drawn after the blocks: that
          // thinking does not join the run above the text but starts its own, under the text,
          // where it stays once the text is stored.
          if (e.type === 'agent.delta' && timeline.streaming) close();
          if (group?.kind !== 'tools') {
            close();
            group = { kind: 'tools', key: it.key, rows: [] };
            out.push(group);
          }
          group.rows.push({ kind: 'thinking', key: it.key, event: e });
          continue;
        }
        break;
      case 'approval.request': {
        // With an approver: no card while it decides, nor once the owner has it by an
        // `approval.handover` (the card stands there); answered or cancelled at the approver, the
        // row of the answer; handed over by the request itself, its card (SPEC 0.300).
        const id = e.payload.request_id;
        if (e.payload.approver) {
          const f = timeline.requestFate(id);
          if (timeline.handedOver(id) || (!f.response && !f.cancel && !e.payload.handover)) continue;
        }
        card(it.key, e);
        continue;
      }
      // The request an approver had is the owner's now: its card stands here.
      case 'approval.handover':
        card(it.key, handoverRequest(e));
        continue;
      case 'usage': {
        // The session's total only (what background subagents spent between turns, SPEC
        // §8.1): the header counts it, the feed draws no `0 → 0 tokens` line for it.
        const u = e.payload;
        const input = u.input_tokens + (u.cache_read ?? 0) + (u.cache_write ?? 0);
        if (!input && !u.output_tokens && u.cost_usd === undefined) continue;
        const prev = out.at(-1);
        if (((prev?.kind === 'agent' && prev.event.payload.final) || prev?.kind === 'reply-to') && !prev.usage) {
          prev.usage = e;
          continue;
        }
        break;
      }
      case 'agent.message': {
        const reply = rel.replies.get(e.seq!);
        // A reply the runtime wrote itself is a service line, not the agent's message.
        if (e.payload.runtime && !reply) break;
        // A final answer of nothing visible (blank, or a lone zero-width space an agent sent to
        // get past "no visible output" after answering with a reaction): no empty message.
        if (!reply && e.payload.final && invisible(e.payload.text)) continue;
        close();
        out.push(reply ?? { kind: 'agent', key: it.key, event: e });
        continue;
      }
      case 'attachment':
        // A finished task's output file (kind `text`, named after its `task_id`) folds into
        // its line: the worker uploads it beside the session's loop, so it can arrive between
        // calls of the next turn, and an event taken into a line must not split a tool group.
        // Without its line (the line is on an older page not loaded) it is a card as any.
        if (e.payload.kind === 'text') {
          const b = tasks.get(e.payload.name);
          if (b) {
            b.files.push(e);
            continue;
          }
        }
        break;
      case 'system': {
        // A subagent's end, by its call or by the `agentId` of its background launch; any other
        // task's stays a "Background task" line, its output file folding inside it.
        const p = e.payload;
        // A goal set or cleared is told by the slash command's own output line (SPEC 0.218);
        // the row above the input shows a set one. The feed draws neither, and a group of calls
        // goes on past it.
        if (p.code === 'goal' && (p.goal?.state === 'set' || p.goal?.state === 'cleared')) continue;
        if (p.code === 'script_call') {
          // A card's script may call every few seconds: the calls that follow each other fold.
          if (group) {
            held.push({ key: it.key, event: e });
            continue;
          }
          const prev = out.at(-1);
          if (prev?.kind === 'script-calls') prev.events.push(e);
          else {
            close();
            out.push({ kind: 'script-calls', key: it.key, events: [e] });
          }
          continue;
        }
        if (p.code !== 'task_notification') break;
        const byCall = p.call_id === undefined ? undefined : timeline.callFor(p.call_id);
        const call =
          byCall && subagentCall(byCall, timeline.resultFor(byCall.payload.call_id))
            ? byCall
            : p.task_id === undefined
              ? undefined
              : launches.get(p.task_id);
        // A subagent's notification carries `usage` (Claude Code 2.1.325: a failed dynamic workflow's
        // too, never a command's), so one that has it and whose call is not loaded at all (it is on
        // an older page) is taken for a subagent's end; not a Workflow's, which says what it is
        // by its `workflow`.
        if (!call && byCall === undefined && p.usage && !p.workflow && SUBAGENT_ENDS.has(p.status ?? '')) {
          end(it.key, undefined, e);
          continue;
        }
        if (!call || !SUBAGENT_ENDS.has(p.status ?? '')) {
          close();
          const line: Extract<Block, { kind: 'task' }> = { kind: 'task', key: it.key, event: e, files: [] };
          if (p.task_id !== undefined) tasks.set(`${p.task_id}.output`, line);
          out.push(line);
          continue;
        }
        end(it.key, call, e);
        continue;
      }
    }
    close();
    out.push({ kind: 'item', key: it.key, item: it });
  }
  close();
  return out;
}

/** The tool call rows of a group. */
export function callRows(rows: ToolRow[]): CallRow[] {
  return rows.filter((r): r is CallRow => r.kind === 'call');
}

/** `running` while a call has no result and its turn goes on, or while the thinking being written
 *  is the run's last row (folded), else by the last call: `unfinished` without a result, `error`
 *  or `ok`. */
export function groupState(rows: ToolRow[]): 'running' | 'unfinished' | 'error' | 'ok' {
  const lastRow = rows.at(-1);
  if (lastRow?.kind === 'thinking' && lastRow.event.type === 'agent.delta') return 'running';
  const calls = callRows(rows);
  if (calls.some((r) => !r.result && !r.unfinished)) return 'running';
  const last = calls.at(-1);
  if (last && !last.result) return 'unfinished';
  return last?.result!.payload.error ? 'error' : 'ok';
}

/** From the first call to the last result; the sum of `duration_ms` if the times say nothing. */
export function groupDuration(rows: ToolRow[]): number | undefined {
  const calls = callRows(rows);
  if (!calls.length || calls.some((r) => !r.result)) return undefined;
  const start = Math.min(...calls.map((r) => Date.parse((r.call ?? r.result!).ts)));
  const end = Math.max(...calls.map((r) => Date.parse(r.result!.ts)));
  if (Number.isFinite(start) && Number.isFinite(end) && end > start) return end - start;
  const sum = calls.reduce((n, r) => n + (r.result!.payload.duration_ms ?? 0), 0);
  return sum || undefined;
}

/** The time the model thought in a run's thinkings together, of those that have one; none while
 *  one of them is being written. */
export function thoughtDuration(rows: ToolRow[]): number | undefined {
  let sum: number | undefined;
  for (const r of rows) {
    if (r.kind !== 'thinking') continue;
    if (r.event.type === 'agent.delta') return undefined;
    const ms = r.event.payload.duration_ms;
    if (ms !== undefined) sum = (sum ?? 0) + ms;
  }
  return sum;
}

/** A result's text as a call's line and its opened row show it beside its thumbnails, and as a
 *  quote of it is looked for: the worker leaves an `[image]` line in place of each image (SPEC
 *  §8.1), and a thumbnail is that image, so as many such lines go as there are thumbnails, from
 *  the first; one stays for each image that was not uploaded (which one is not known). A text of
 *  only those lines is empty, and the result is its thumbnails alone. */
export function besideImages(preview: string, images: number): string {
  if (images === 0) return preview;
  let left = images;
  return preview
    .split('\n')
    .filter((l) => !(l === '[image]' && left-- > 0))
    .join('\n');
}

/** How an `Artifact` call's result that names its page starts (the VS Code tab's list,
 *  extension 2.1.319). */
const ARTIFACT_PAGE = [
  'Published ',
  'Created a new Artifact at http',
  'An earlier attempt of this call already created the Artifact at http',
  'Opened the Artifact at http',
];

/** The page address an `Artifact` call's result names (SPEC §6): its one `at http(s)://…`, in a
 *  result that starts as the CLI's does, as the VS Code tab reads it. */
export function artifactPage(tool: string, r: EventOf<'tool.result'>['payload'] | undefined): string | undefined {
  if (tool !== 'Artifact' || !r || r.error) return undefined;
  const t = r.result_preview;
  if (!ARTIFACT_PAGE.some((p) => t.startsWith(p))) return undefined;
  const at = [...t.matchAll(/\bat (https?:\/\/\S+)/g)];
  return at.length === 1 ? at[0][1] : undefined;
}

/** Whether the runtime runs `text` as a slash command: `/` and a name up to the first whitespace.
 *  A name with a `/` in it is a file path (`/Users/me/part.stl`, `/src/main.rs:12`), except
 *  `apps/web:deploy`, as Claude Code names a skill of a subfolder. */
export function isSlashCommand(text: string): boolean {
  const name = /^\s*\/(\S*)/.exec(text)?.[1];
  return name !== undefined && (!name.includes('/') || /:\p{L}[^:]*$/u.test(name));
}

/** Whether a background task's text is one line, which its line shows whole. */
export function taskOneLine(text: string): boolean {
  return !text.trim().includes('\n');
}

/** Whether a background task's line folds: its text runs over several lines, or the worker
 *  uploaded its output file. One line of text with no file is just that line. */
export function taskFolds(text: string, files: readonly unknown[]): boolean {
  return files.length > 0 || !taskOneLine(text);
}

/** `Agent` (`Task` in older Claude Code): the tool that starts a subagent. */
export function subagentTool(tool: string): boolean {
  return tool === 'Agent' || tool === 'Task';
}

/** The id of the stopped subagent that a `SendMessage` resumed in the background, which its
 *  result names (`resumedAgentId`, else `revivedAgentId`). A message queued to a running
 *  subagent, or answered inline, names none. */
export function resumedAgent(result: EventOf<'tool.result'> | undefined): string | undefined {
  const read = result && !result.payload.error ? cutJson(result.payload.result_preview) : undefined;
  if (!read || !isRecord(read.value)) return undefined;
  const { resumedAgentId, revivedAgentId } = read.value;
  const id = typeof resumedAgentId === 'string' ? resumedAgentId : revivedAgentId;
  return typeof id === 'string' && id ? id : undefined;
}

/** Whether `call` starts a subagent run: an `Agent` call, or a `SendMessage` whose `result`
 *  says it resumed one. */
export function subagentCall(call: EventOf<'tool.call'>, result: EventOf<'tool.result'> | undefined): boolean {
  return subagentTool(call.payload.tool) || (call.payload.tool === 'SendMessage' && resumedAgent(result) !== undefined);
}

/** What a subagent call is for, as its cards show it: an `Agent` call's `description`, a resuming
 *  `SendMessage`'s `summary`; empty when it has none. */
export function subagentTask(call: EventOf<'tool.call'>): string {
  const args = callArgs(call.payload.args_preview);
  const task = subagentTool(call.payload.tool) ? args.description : args.summary;
  return typeof task === 'string' ? task : '';
}

/** Where a subagent or a Workflow is: `running` (`live`: its row above the input, when the
 *  runtime lists it), `background` (sent or moved to the background, no end seen), `done`,
 *  `failed` or `stopped`; `ms`: how long it ran, when known. */
export interface SubagentState {
  state: 'running' | 'background' | 'done' | 'failed' | 'stopped';
  live?: LiveSubagent;
  ms?: number;
}

/** The `status` of a `task_notification` (SPEC §4) as the state it ends a subagent in; any
 *  other leaves the state to the call's result. */
const SUBAGENT_ENDS = new Map<string, SubagentState['state']>([
  ['completed', 'done'],
  ['failed', 'failed'],
  ['stopped', 'stopped'],
]);

/** The state of the subagent of `call`: running while `subagents.live` lists it; else as the
 *  first `system task_notification` of the call says it ended (one of the call by its
 *  `call_id`, else the first after the call with the `task_id` that the result of a background
 *  launch or of a resuming SendMessage names as `agentId`: after a restart the CLI reports the
 *  subagent without the call; a later one, a SendMessage that continued the subagent, is not its
 *  end), after the call for as long as between them; else by its result: the CLI's answer for a
 *  subagent the user stopped ("[Request interrupted…") is stopped, another error failed,
 *  `run_in_background` or the CLI's answer for a subagent sent or moved to the background
 *  ("Async agent launched…") is in the background, as is the result of a SendMessage that resumed
 *  one, any other is done, after the call for as long as between them (else the result's
 *  `duration_ms`); running without one. */
export function subagentState(
  call: EventOf<'tool.call'>,
  result: EventOf<'tool.result'> | undefined,
  timeline: Timeline,
): SubagentState {
  const seen = taskState(call, startedAgent(call, result), timeline)?.state;
  if (seen) return seen;
  if (!result) return { state: 'running' };
  const r = result.payload;
  if (r.error) return { state: interrupted(r) ? 'stopped' : 'failed' };
  if (
    !subagentTool(call.payload.tool) ||
    callArgs(call.payload.args_preview).run_in_background === true ||
    r.result_preview.startsWith(LAUNCHED)
  )
    return { state: 'background' };
  return { state: 'done', ms: between(call.ts, result.ts) ?? r.duration_ms };
}

/** What the session says of the task `call` started, `taskId` the runtime's id of it when the
 *  call's result names one: running while `subagents.live` lists the call, else as its
 *  notification says it ended; undefined when neither says. */
function taskState(
  call: EventOf<'tool.call'>,
  taskId: string | undefined,
  timeline: Timeline,
): { state: SubagentState; end?: EventOf<'system'> } | undefined {
  const id = call.payload.call_id;
  const live = timeline.liveAgents.find((a) => a.call_id === id);
  if (live) return { state: { state: 'running', live } };
  const end = timeline.taskEnd(id, taskId, call.seq);
  const ended = end && SUBAGENT_ENDS.get(end.payload.status ?? '');
  return end && ended ? { state: { state: ended, ms: between(call.ts, end.ts) }, end } : undefined;
}

/** The state of the Workflow of `call`, and the notification that said it ended: as its row or its
 *  notification says (`taskState`, by the call or by the task id its result names); else by its
 *  result, failed with an error (refused, or the script did not start) or launched with no end
 *  seen; else not launched: its turn ended before a result came (stopped; an open request is a
 *  later call's), it waits for permission (`asks`), or it runs. */
export function workflowState(
  call: EventOf<'tool.call'>,
  result: EventOf<'tool.result'> | undefined,
  timeline: Timeline,
): { state: SubagentState; end?: EventOf<'system'>; asks?: boolean } {
  const task = result && /\bTask ID: (\S+)/.exec(result.payload.result_preview)?.[1];
  const seen = taskState(call, task, timeline);
  if (seen) return seen;
  if (result) return { state: { state: result.payload.error ? 'failed' : 'background' } };
  if (call.seq! < timeline.lastTurnEnd()) return { state: { state: 'stopped' } };
  const { call_id, tool } = call.payload;
  const asks = [...timeline.openRequests(), ...timeline.requestsAtApprover()].some((r) => {
    if (r.type !== 'approval.request' || r.payload.subagent) return false;
    // A request that does not name its call is one of the same tool after it.
    return r.payload.call_id === undefined ? r.payload.tool === tool && r.seq! > call.seq! : r.payload.call_id === call_id;
  });
  return asks ? { state: { state: 'background' }, asks } : { state: { state: 'running' } };
}

/** What a Workflow is called: its row's description; else the `Summary:` of the call's result,
 *  the call's `name` (a saved one) or the `description` in its script; empty without any. */
export function workflowTitle(
  call: EventOf<'tool.call'>,
  result: EventOf<'tool.result'> | undefined,
  live: LiveSubagent | undefined,
): string {
  const summary = result && /^Summary: (.+)$/m.exec(result.payload.result_preview)?.[1];
  if (live?.description) return live.description;
  if (summary) return summary;
  const { name, script } = callArgs(call.payload.args_preview);
  if (typeof name === 'string') return name;
  const said = typeof script === 'string' ? /\bdescription:\s*(['"])((?:\\.|(?!\1)[^\\\n])*)\1/.exec(script) : null;
  return said ? said[2].replace(/\\(.)/g, '$1') : '';
}

/** A phase of a Workflow. `done`: how many of its agents ended, failed ones too, cut off ones not.
 *  `state`: `waiting` while none of its agents started, `running` while one has not ended and the
 *  Workflow runs, else `stopped` if one was cut off or never came to start, `failed` if they all
 *  failed, `done`; `ms`: from the first start of its agents to the last end, none before any
 *  start. */
export interface WorkflowPhase {
  name: string;
  agents: WorkflowAgent[];
  done: number;
  state: 'waiting' | 'running' | 'done' | 'failed' | 'stopped';
  ms?: number;
}

/** What the card and the row above the input say of a Workflow: its phases, the agents of none
 *  (`loose`), how many agents ended (as a phase's `done`) of how many, and the phase it is in now:
 *  that of the running agents (the last such phase), else that of the last started one; none
 *  without phases. */
export interface WorkflowSummary {
  phases: WorkflowPhase[];
  loose: WorkflowAgent[];
  done: number;
  total: number;
  now?: string;
}

/** `age`: how long since `w` was sent, which a running agent's run time goes on by; `runs`: the
 *  Workflow goes on, else an agent `w` leaves running was cut off. */
export function workflowSummary(w: WorkflowProgress, age: number, runs: boolean): WorkflowSummary {
  const agents = w.agents.map((a): WorkflowAgent => {
    if (a.state !== 'running') return a;
    if (!runs) return { ...a, state: 'stopped', activity: undefined };
    return a.duration_ms === undefined ? a : { ...a, duration_ms: a.duration_ms + Math.max(0, age) };
  });
  const ended = (a: WorkflowAgent) => a.state !== 'running' && a.state !== 'queued' && a.state !== 'stopped';
  const phases = w.phases.map((name, i): WorkflowPhase => {
    const own = agents.filter((a) => a.phase === i);
    const done = own.filter(ended).length;
    const started = own.filter((a) => a.start_ms !== undefined);
    const state = (): WorkflowPhase['state'] => {
      if (!started.length && !done) return 'waiting';
      if (done < own.length) return runs ? 'running' : 'stopped';
      return own.every((a) => a.state === 'failed') ? 'failed' : 'done';
    };
    const ms = started.length
      ? Math.max(...started.map((a) => a.start_ms! + (a.duration_ms ?? 0))) - Math.min(...started.map((a) => a.start_ms!))
      : undefined;
    return { name, agents: own, done, state: state(), ms };
  });
  const running = agents.filter((a) => a.state === 'running' && a.phase !== undefined);
  const last = agents
    .filter((a) => a.start_ms !== undefined && a.phase !== undefined)
    .sort((a, b) => a.start_ms! - b.start_ms!)
    .at(-1);
  const at = running.length ? Math.max(...running.map((a) => a.phase!)) : last?.phase;
  return {
    phases,
    loose: agents.filter((a) => a.phase === undefined || !w.phases[a.phase]),
    done: agents.filter(ended).length,
    total: agents.length,
    now: at === undefined ? undefined : w.phases[at],
  };
}

/** `Verify · 6 of 9 agents done`; empty before the Workflow has an agent. */
export function workflowWords(s: WorkflowSummary): string {
  if (!s.total) return '';
  return `${s.now ? `${s.now} · ` : ''}${s.done} of ${count(s.total, 'agent')} done`;
}

/** The start of the CLI's answer for a subagent sent or moved to the background. */
const LAUNCHED = 'Async agent launched';

/** Whether `result` is the end of a subagent that ran in the foreground (its report, drawn as
 *  Markdown on the end card); a background launch's result only says it was launched. */
export function foregroundEnd(call: EventOf<'tool.call'>, result: EventOf<'tool.result'>): boolean {
  return subagentTool(call.payload.tool) && !result.payload.result_preview.startsWith(LAUNCHED);
}

/** The agent that the result of a start call names: an `Agent` call's background launch
 *  (`launchedAgent`), a `SendMessage`'s resumed agent (`resumedAgent`); none for any other call. */
function startedAgent(call: EventOf<'tool.call'>, result: EventOf<'tool.result'> | undefined): string | undefined {
  if (subagentTool(call.payload.tool)) return launchedAgent(result);
  return call.payload.tool === 'SendMessage' ? resumedAgent(result) : undefined;
}

/** The `agentId` that the result of a background launch names. Only a launch's: the CLI names
 *  a finished foreground subagent too, and a later SendMessage that continues it ends with the
 *  same `task_id`. */
function launchedAgent(result: EventOf<'tool.result'> | undefined): string | undefined {
  const t = result?.payload.result_preview;
  return t?.startsWith(LAUNCHED) ? /^agentId: (\S+)/m.exec(t)?.[1] : undefined;
}

/** A finished foreground subagent's result without the trailer the CLI adds (2.1.312): from the
 *  last `agentId: <id> (use SendMessage …)` line that the `<usage>` block follows. */
function withoutTrailer(t: string): string {
  let at = -1;
  for (const m of t.matchAll(/(?:^|\n)agentId: [^\n]*\n<usage>/g)) at = m.index!;
  return at < 0 ? t : t.slice(0, at);
}

/** The CLI's answer for a subagent the user stopped. */
function interrupted(r: EventOf<'tool.result'>['payload']): boolean {
  return [r.error_text ?? '', r.result_preview].some((t) => t.startsWith('[Request interrupted'));
}

/** How a subagent ended at `end`: by its notification's `status`, or by its result (an error
 *  that says the request was interrupted is stopped, another failed, else done); `ms`: from the
 *  call to the end, else (no call loaded) the run time the notification's `usage` says; `text`: the notification's text, or the result's (an error's
 *  `error_text`). */
export function subagentEnd(
  call: EventOf<'tool.call'> | undefined,
  end: EventOf<'system'> | EventOf<'tool.result'>,
): { state: 'done' | 'failed' | 'stopped'; ms?: number; text: string } {
  const ms = call ? between(call.ts, end.ts) : end.type === 'system' ? end.payload.usage?.duration_ms : undefined;
  if (end.type === 'system') {
    const state = SUBAGENT_ENDS.get(end.payload.status ?? '');
    return { state: state === 'failed' || state === 'stopped' ? state : 'done', ms, text: end.payload.text };
  }
  const r = end.payload;
  if (!r.error) return { state: 'done', ms: ms ?? r.duration_ms, text: withoutTrailer(r.result_preview) };
  return { state: interrupted(r) ? 'stopped' : 'failed', ms: ms ?? r.duration_ms, text: r.error_text ?? r.result_preview };
}

/** From `from` to `to`; undefined when the times say nothing. */
export function between(from: string, to: string): number | undefined {
  const ms = Date.parse(to) - Date.parse(from);
  return Number.isFinite(ms) && ms > 0 ? ms : undefined;
}

/** The interim message as a one-line caption. */
/** The arguments of a call: `args_preview` is the input as JSON, cut at 4 KB (SPEC §4), so a
 *  long one may not parse. */
export function callArgs(argsPreview: string): Record<string, unknown> {
  try {
    const v = JSON.parse(argsPreview);
    if (v && typeof v === 'object' && !Array.isArray(v)) return v as Record<string, unknown>;
  } catch {
    // Cut JSON: fish the string fields out.
    const out: Record<string, unknown> = {};
    for (const m of argsPreview.matchAll(/"(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)"/g)) {
      try {
        out[m[1]] = JSON.parse(`"${m[2]}"`);
      } catch {
        out[m[1]] = m[2];
      }
    }
    // The string the cut ran into, as far as it goes, with "…": a long `hqc_send` text is the
    // last field and would otherwise show nothing. An escape the cut split is dropped.
    const last = /"(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)$/.exec(argsPreview);
    if (last && !(last[1] in out)) {
      const head = last[2].replace(/\\(u[0-9a-fA-F]{0,3})?$/, '');
      try {
        out[last[1]] = `${JSON.parse(`"${head}"`)}…`;
      } catch {
        out[last[1]] = `${head}…`;
      }
    }
    // An `Agent` or `Task` call's `prompt` comes last (SPEC §8.1): the head before it, whole,
    // adds the fields that are not strings. In a string value a quote is escaped, so an
    // unescaped `,"prompt":` is the key.
    const at = argsPreview.indexOf(',"prompt":');
    if (at > 0)
      try {
        Object.assign(out, JSON.parse(argsPreview.slice(0, at) + '}'));
      } catch {
        // Not a whole head: the string fields only.
      }
    return out;
  }
  return {};
}

// `skill`: the Skill tool's skill name ("Skill worktree"). `summary`, then `message`: what a
// SendMessage call sent, its summary, else its plain-text message on one line.
const BRIEF_KEYS = ['file_path', 'notebook_path', 'path', 'pattern', 'url', 'query', 'command', 'description', 'prompt', 'skill', 'summary', 'message'];

/** One line for a call: `$ command` for Bash, else the tool and its main argument; a call with
 *  none of the keys above (an MCP tool's, say) shows its arguments, `name: "a", x: 90.7`. The
 *  preview is read as far as it goes (cut at 4 KB, SPEC §4): a script longer than that, cut
 *  inside its `command`, still shows its first line; `cut`: the preview was cut, so more lines
 *  may follow than are counted. `about`: what a command does, in the agent's own words (its
 *  `description`), when it gave them. */
export function callLine(tool: string, argsPreview: string): { shell: boolean; text: string; about?: string; more?: number; cut?: boolean } {
  const read = cutJson(argsPreview);
  const args = read && isRecord(read.value) ? read.value : {};
  if (tool === 'Bash' && typeof args.command === 'string') {
    // A script (a heredoc, several commands) shows its first line and how many follow.
    const lines = args.command.trim().split('\n');
    const more = lines.slice(1).filter((l) => l.trim()).length;
    const about = typeof args.description === 'string' ? oneLine(args.description, 400) : '';
    return { shell: true, text: oneLine(lines[0], 400), about: about || undefined, more: more || undefined, cut: read?.cut || undefined };
  }
  return { shell: false, text: oneLine(callLineText(args), 400) };
}

/** What `callLine` writes for a call that is not a command, before it cuts it to one line: the
 *  value of the first brief key, else the fields. */
export function callLineText(args: Record<string, unknown>): string {
  const key = BRIEF_KEYS.find((k) => typeof args[k] === 'string' && args[k]);
  return key ? String(args[key]) : fieldsLine(args);
}

/** An object's fields on one line, each as Claude Code 2.1.325 shows a field of an MCP tool's
 *  input: `key: value, …`, the value as JSON (a string in quotes). In the order of the object:
 *  for `args_preview` the worker's, the shortest value first (SPEC §4), as the opened row shows
 *  them. */
export function fieldsLine(v: Record<string, unknown>): string {
  return Object.entries(v)
    .map(([k, x]) => `${k}: ${JSON.stringify(x)}`)
    .join(', ');
}

/** A call's result on its line, after its arguments: what its opened row shows, the error,
 *  else the result, so nothing for a change that went through (an Edit, a MultiEdit or a Write
 *  shows its change instead). A JSON object as `key: value, …`; a lone `result` field (what an
 *  MCP tool that returns a plain value answers) as that value. Empty: nothing to show. */
export function resultLine(tool: string, argsPreview: string, r: ToolResult | undefined): string {
  if (!r || (!r.error && callChange(tool, argsPreview, r.patch))) return '';
  // Claude Code wraps a tool's own error in `<tool_use_error>`: on a line the tags are noise. The
  // closing one may be cut off (`error_text` is cut at 300 bytes) or have text after it; a text
  // that does not open with the tag (output that mentions it) stays as it is.
  // An uploaded image is a thumbnail beside the line, so its `[image]` line is not written.
  const raw = besideImages(r.error ? r.error_text || r.result_preview : r.result_preview, r.artifact_ids.length);
  const text = /^\s*<tool_use_error>/.test(raw)
    ? raw.replace(/^\s*<tool_use_error>/, '').replace('</tool_use_error>', ' ')
    : raw;
  // Only a whole JSON object is read; a cut preview, a number, a list or a text that only starts
  // like JSON stay as written (written again, `1.10` would read `1.1`).
  if (!/^\s*\{/.test(text)) return oneLine(text, 400);
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return oneLine(text, 400);
  }
  if (!isRecord(value)) return oneLine(text, 400);
  if (Object.keys(value).length === 1 && 'result' in value) {
    const v = value.result;
    return oneLine(typeof v === 'string' ? v : isRecord(v) ? fieldsLine(v) : JSON.stringify(v), 400);
  }
  return oneLine(fieldsLine(value), 400);
}

/** A tool as the Claude Code tab names it: an MCP tool `mcp__<server>__<tool>` as
 *  `<tool> (<server>)`, a plugin's server without its `plugin_<plugin>_` prefix
 *  (`mcp__plugin_chrome-devtools-mcp_chrome-devtools__take_screenshot` →
 *  `take_screenshot (chrome-devtools)`); any other tool as it is. */
export function toolLabel(tool: string): string {
  const m = MCP_TOOL.exec(tool);
  return m ? `${m[2]} (${m[1]})` : tool;
}

/** A tool in a group's list of the tools it called: an MCP tool as `<server>/<tool>`, any
 *  other as it is. */
export function toolKind(tool: string): string {
  const m = MCP_TOOL.exec(tool);
  return m ? `${m[1]}/${m[2]}` : tool;
}

const MCP_TOOL = /^mcp__(?:plugin_[^_]+_)?([^:\s]*)__([^:\s]+)$/;

/** `text` with the paths under `root` (the session's folder, absolute) relative to it: only
 *  where a path starts (at the start, after a space, a quote, `=` or `(`), not inside a
 *  longer one such as `/backup<root>/f`. */
export function relativePaths(text: string, root: string | undefined): string {
  const r = root?.replace(/\/+$/, '');
  if (!r) return text;
  const escaped = r.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return text.replace(new RegExp(`(^|[\\s"'\`=(])${escaped}/`, 'g'), '$1');
}

/** A call as one line of text, as the header of a group of one call shows it: `$ command`
 *  for Bash, else the tool and its main argument; paths under `root` relative to it. */
export function callPeek(tool: string, argsPreview: string, root: string | undefined): string {
  const line = callLine(tool, argsPreview);
  const text = relativePaths(line.text, root);
  return line.shell ? `$ ${text}` : [toolLabel(tool), text].filter(Boolean).join(' ');
}

/** A JSON text cut at some point, as `args_preview` is at 4 KB (SPEC §4), read as far as it
 *  goes: a string open at the cut ends there (a half escape dropped), a key without its value,
 *  a half number or literal and a trailing comma go, open arrays and objects close. `cut`: the
 *  text did not parse as it was; undefined if even the closed text does not parse. */
export function cutJson(s: string): { value: unknown; cut: boolean } | undefined {
  try {
    return { value: JSON.parse(s), cut: false };
  } catch {
    // Cut, or not JSON at all: closed below.
  }
  const closers: string[] = [];
  // Where the text can end: after the last whole value or opening bracket, with the brackets
  // open there; `tail` ends a string open at the cut.
  let safe = 0;
  let safeClosers: string[] = [];
  let tail = '';
  const mark = (end: number, quote = '') => {
    safe = end;
    safeClosers = [...closers];
    tail = quote;
  };
  // The last character outside strings that is not a space: says whether a string is a key.
  let prev = '';
  let i = 0;
  scan: while (i < s.length) {
    const c = s[i];
    if (c === '"') {
      const key = closers.at(-1) === '}' && (prev === '{' || prev === ',');
      let j = i + 1;
      while (s[j] !== '"') {
        // A string open at the cut: a value ends there, a key goes.
        if (j >= s.length) {
          if (!key) mark(j, '"');
          break scan;
        }
        if (s[j] !== '\\') {
          j++;
          continue;
        }
        const len = s[j + 1] === 'u' ? 6 : 2;
        if (j + len > s.length) {
          if (!key) mark(j, '"');
          break scan;
        }
        j += len;
      }
      i = j + 1;
      prev = '"';
      if (!key) mark(i);
    } else if (c === '{' || c === '[') {
      closers.push(c === '{' ? '}' : ']');
      prev = c;
      mark(++i);
    } else if (c === '}' || c === ']') {
      closers.pop();
      prev = c;
      mark(++i);
    } else if (c === ',' || c === ':') {
      prev = c;
      i++;
    } else if (/\s/.test(c)) {
      i++;
    } else {
      // A number or a literal is whole only if something follows it.
      const end = i + /^[^\s,:\]}]*/.exec(s.slice(i))![0].length;
      if (end >= s.length) break;
      prev = c;
      i = end;
      mark(i);
    }
  }
  try {
    return { value: JSON.parse(s.slice(0, safe) + tail + safeClosers.reverse().join('')), cut: true };
  } catch {
    return undefined;
  }
}

/** The tools of the agent's task list: `TodoWrite` writes the whole list, the others create,
 *  change, list or read one task. */
const TASK_TOOLS = new Set(['TodoWrite', 'TaskCreate', 'TaskUpdate', 'TaskList', 'TaskGet']);

export function taskTool(tool: string): boolean {
  return TASK_TOOLS.has(tool);
}

const TASK_MARKS: Record<string, string> = { completed: '✓', in_progress: '◐', deleted: '✕' };

/** A task's mark by its status (or the status a `TaskUpdate` sets: `deleted`). */
export function taskMark(status: string): string {
  return TASK_MARKS[status] ?? '○';
}

const TASK_WORDS: Record<string, string> = { completed: 'completed', in_progress: 'in progress', deleted: 'deleted' };

/** The word a task's mark stands for, for a reader that does not see the mark; a status this
 *  client does not know is `pending`, as its mark says. */
export function taskStatusWord(status: string): string {
  return TASK_WORDS[status] ?? 'pending';
}

const TASK_TAGS: Record<string, string> = { completed: 'done', in_progress: 'started', pending: 'reopened' };

/** What a call changed in a task: the tag beside it in the list the call leaves. */
export function taskTag(status: string): string {
  return TASK_TAGS[status] ?? 'changed';
}

/** Where `after` differs from `before`, by index in `after`: tasks whose subject `before` lacks
 *  (`added`) and tasks of the same subject with another status (`moved`). The same subject twice
 *  is matched in order. `[]` before: every task is new; before not known (undefined): nothing
 *  can be said of what changed. */
export function diffTasks(
  before: readonly AgentTask[] | undefined,
  after: readonly AgentTask[],
): { added: number[]; moved: number[] } {
  if (!before) return { added: [], moved: [] };
  const pool = new Map<string, AgentTask[]>();
  for (const t of before) pool.set(t.subject, [...(pool.get(t.subject) ?? []), t]);
  const added: number[] = [];
  const moved: number[] = [];
  after.forEach((t, i) => {
    const was = pool.get(t.subject)?.shift();
    if (!was) added.push(i);
    else if (was.status !== t.status) moved.push(i);
  });
  return { added, moved };
}

/** The list a call leaves: `snapshot`, what `Timeline.tasksAround` says. A `TodoWrite` whose own
 *  `tasks` event is empty (`own`; the worker empties the list when every todo is completed), or
 *  that has no snapshot at all, leaves the todos of its arguments, read as far as the preview
 *  goes. */
export function taskListAfter(
  tool: string,
  argsPreview: string,
  own: boolean,
  snapshot: readonly AgentTask[] | undefined,
): readonly AgentTask[] | undefined {
  if (tool !== 'TodoWrite' || (snapshot && !(own && snapshot.length === 0))) return snapshot;
  const read = cutJson(argsPreview);
  const todos = isRecord(read?.value) ? read.value.todos : undefined;
  if (!Array.isArray(todos)) return snapshot;
  return todos.flatMap((t): AgentTask[] =>
    isRecord(t) && typeof t.content === 'string' && typeof t.status === 'string'
      ? [
          {
            subject: t.content,
            status: t.status as AgentTask['status'],
            ...(typeof t.activeForm === 'string' ? { active_form: t.activeForm } : {}),
          },
        ]
      : [],
  );
}

/** What a task call did to the list: tasks planned, and tasks whose status it set. */
export interface TaskEffect {
  planned: number;
  moves: { status: string; subject: string }[];
}

/** The subject of a `TaskCreate`'s task: its result says it (`Task #3 created successfully:
 *  <subject>`), else the call's argument. */
function createdSubject(args: Record<string, unknown>, r: ToolResult | undefined): string | undefined {
  const named = /created successfully: (.+)/.exec(r?.result_preview ?? '')?.[1]?.trim();
  return named || (typeof args.subject === 'string' && args.subject ? args.subject : undefined);
}

/** The subject of the task a `TaskUpdate` changed: the first place where the list before and the
 *  list after differ (in `before` when a task was deleted, so shorter), else the call's `subject`,
 *  else `#<id>`. */
function updatedSubject(
  args: Record<string, unknown>,
  before: readonly AgentTask[] | undefined,
  after: readonly AgentTask[] | undefined,
): string {
  if (before && after) {
    const n = Math.min(before.length, after.length);
    let i = 0;
    while (i < n && JSON.stringify(before[i]) === JSON.stringify(after[i])) i++;
    const changed = (before.length > after.length ? before : after)[i];
    if (changed) return changed.subject;
  }
  if (typeof args.subject === 'string' && args.subject) return args.subject;
  return args.taskId === undefined ? '' : `#${String(args.taskId)}`;
}

/** What one call of a task tool did to the list, `before` and `after` being the list around it
 *  when known; a failed call did nothing. */
export function taskEffect(
  tool: string,
  argsPreview: string,
  r: ToolResult | undefined,
  before: readonly AgentTask[] | undefined,
  after: readonly AgentTask[] | undefined,
): TaskEffect {
  const effect: TaskEffect = { planned: 0, moves: [] };
  if (r?.error) return effect;
  const args = callArgs(argsPreview);
  if (tool === 'TaskCreate') effect.planned = 1;
  else if (tool === 'TaskUpdate' && typeof args.status === 'string') {
    effect.moves.push({ status: args.status, subject: updatedSubject(args, before, after) });
  } else if (tool === 'TodoWrite' && after) {
    const diff = diffTasks(before, after);
    effect.planned = diff.added.length;
    effect.moves = diff.moved.map((i) => ({ status: after[i].status, subject: after[i].subject }));
  }
  return effect;
}

/** The effects of several calls as one. */
export function mergeTaskEffects(effects: readonly TaskEffect[]): TaskEffect {
  return { planned: effects.reduce((n, e) => n + e.planned, 0), moves: effects.flatMap((e) => e.moves) };
}

/** A piece of what a call changed: a task's words, led by the mark of its new `status`. */
export interface TaskPart {
  text: string;
  status?: string;
}

/** An effect as pieces: how many tasks were planned ("5 planned" when `short`, else "5 tasks
 *  planned"), then each task whose status was set. */
export function taskParts(effect: TaskEffect, short: boolean): TaskPart[] {
  const parts: TaskPart[] = [];
  if (effect.planned) parts.push({ text: short ? `${effect.planned} planned` : `${effect.planned} task${effect.planned === 1 ? '' : 's'} planned` });
  for (const m of effect.moves) parts.push({ text: m.subject, status: m.status });
  return parts;
}

/** What a call's row says in place of the usual line of arguments: a created task's subject; an
 *  updated task's subject led by the mark of its new status; a `TodoWrite`'s changes; the id of a
 *  `TaskGet`; nothing for a `TaskList`. Undefined for a failed call: its row shows the line and
 *  the error as any call's does. */
export function taskRowParts(
  tool: string,
  argsPreview: string,
  r: ToolResult | undefined,
  before: readonly AgentTask[] | undefined,
  after: readonly AgentTask[] | undefined,
): TaskPart[] | undefined {
  if (r?.error) return undefined;
  const args = callArgs(argsPreview);
  switch (tool) {
    case 'TaskCreate': {
      const subject = createdSubject(args, r);
      return subject ? [{ text: subject }] : [];
    }
    case 'TaskUpdate': {
      const subject = updatedSubject(args, before, after);
      return [typeof args.status === 'string' ? { text: subject, status: args.status } : { text: subject }];
    }
    case 'TaskGet':
      return args.taskId === undefined ? [] : [{ text: `#${String(args.taskId)}` }];
    case 'TaskList':
      return [];
    default:
      return taskParts(taskEffect(tool, argsPreview, r, before, after), false);
  }
}

/** A call's arguments as its opened row shows them: `args_preview` read as far as it goes
 *  (cut at 4 KB, SPEC §4) and written as indented JSON, the lines of a string each on a line of
 *  its own, without the fields named in `skip`. An object is written without its outer braces:
 *  its fields alone, at no indent, so an object with no field is an empty text. `cut`: the
 *  preview was cut. Undefined if it is not JSON: then it is shown as it is. */
export function argsText(argsPreview: string, skip: string[] = []): { text: string; cut: boolean } | undefined {
  const read = cutJson(argsPreview);
  if (!read) return undefined;
  const value =
    skip.length && isRecord(read.value) ? Object.fromEntries(Object.entries(read.value).filter(([k]) => !skip.includes(k))) : read.value;
  return { text: isRecord(value) ? indentedFields(value, '') : indentedJson(value, ''), cut: read.cut };
}

/** The fields of an object, each from a new line at `indent`. */
function indentedFields(v: object, indent: string): string {
  return Object.entries(v)
    .map(([k, x]) => `${indent}${JSON.stringify(k)}: ${indentedJson(x, indent)}`)
    .join(',\n');
}

function indentedJson(v: unknown, indent: string): string {
  const inner = `${indent}  `;
  // A string's next lines go under its key, one step in; an empty line stays empty, but the
  // last one carries the closing quote.
  if (typeof v === 'string')
    return `"${v
      .split('\n')
      .map((l, i, all) => (i && (l || i === all.length - 1) ? inner : '') + JSON.stringify(l).slice(1, -1))
      .join('\n')}"`;
  if (Array.isArray(v))
    return v.length ? `[\n${v.map((x) => inner + indentedJson(x, inner)).join(',\n')}\n${indent}]` : '[]';
  if (v && typeof v === 'object') {
    const fields = indentedFields(v, inner);
    return fields ? `{\n${fields}\n${indent}}` : '{}';
  }
  return JSON.stringify(v);
}

/** One edit as a diff: the lines both sides share at the start and at the end as context,
 *  the rest removed, then added. `cut`: a side may end mid-line, so nothing is matched. */
export function editDiff(before: string, after: string, cut = false): string {
  const a = before ? before.split('\n') : [];
  const b = after ? after.split('\n') : [];
  let head = 0;
  let foot = 0;
  if (!cut) {
    while (head < a.length && head < b.length && a[head] === b[head]) head++;
    while (foot < a.length - head && foot < b.length - head && a[a.length - 1 - foot] === b[b.length - 1 - foot]) foot++;
  }
  return [
    ...a.slice(0, head).map((l) => ` ${l}`),
    ...a.slice(head, a.length - foot).map((l) => `-${l}`),
    ...b.slice(head, b.length - foot).map((l) => `+${l}`),
    ...a.slice(a.length - foot).map((l) => ` ${l}`),
  ].join('\n');
}

/** A part of an Edit's, a MultiEdit's or a Write's change, in its permission card or its row
 *  of the feed: a diff of an edit, or a file's content; `title`, when set, names it in the
 *  code block's bar. */
export interface ChangePart {
  title?: string;
  code: string;
  diff: boolean;
  /** Of a patch's diff: the lines of `code`, numbered. */
  rows?: DiffRow[];
  /** What Copy gives, when it is not `code`. */
  copy?: string;
}

/** A line of a patch's diff: its text, its number in the new file, of a removed line in the old
 *  one (none for a note); `gap`: lines of the file are left out before it. */
export interface DiffRow {
  text: string;
  n?: number;
  gap: boolean;
}

/** What a call changes in its file. `cut`: the preview it was read from ends early, at this
 *  many KB, so the last part may end early and later ones are missing. */
export interface FileChange {
  parts: ChangePart[];
  cut?: number;
}

/** The change a call of `tool` shows: once its result has a `patch` with hunks, the diff of it,
 *  else what its arguments ask for. Undefined for other tools and for arguments without a
 *  change. */
export function callChange(tool: string, argsPreview: string, patch?: Patch): FileChange | undefined {
  return patch?.hunks.length ? patchChange(patch) : fileChange(tool, argsPreview);
}

/** The change of a result's `patch` as one diff: its lines on screen, numbered, and for Copy a
 *  unified diff with the hunk headers. Claude Code writes each leading tab of a line as two
 *  spaces there, so both have the spaces. */
function patchChange({ hunks, cut }: Patch): FileChange {
  const rows: DiffRow[] = [];
  const copy: string[] = [];
  hunks.forEach((h, i) => {
    let [before, after] = [h.old_start, h.new_start];
    h.lines.forEach((line, j) => {
      const mark = line[0];
      rows.push({ text: line, n: mark === '-' ? before : mark === '\\' ? undefined : after, gap: i > 0 && j === 0 });
      if (mark === '-' || mark === ' ') before++;
      if (mark === '+' || mark === ' ') after++;
    });
    copy.push(`@@ -${h.old_start},${before - h.old_start} +${h.new_start},${after - h.new_start} @@`, ...h.lines);
  });
  const code = hunks.flatMap((h) => h.lines).join('\n');
  return { parts: [{ code, diff: true, rows, copy: copy.join('\n') }], cut: cut ? 16 : undefined };
}

export const isRecord = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);

/** Tools whose card and row show what they change (`callChange`), not their arguments. */
export const CHANGE_TOOLS = ['Edit', 'MultiEdit', 'Write'];

/** What an Edit, a MultiEdit or a Write changes, from its call's `args_preview`: a diff
 *  per edit (`old_string` → `new_string`), the content of a Write. */
function fileChange(tool: string, argsPreview: string): FileChange | undefined {
  if (!CHANGE_TOOLS.includes(tool)) return undefined;
  const read = cutJson(argsPreview);
  if (!read || !isRecord(read.value)) return undefined;
  const args = read.value;
  const parts: ChangePart[] = [];
  if (tool === 'Write') {
    if (typeof args.content === 'string') parts.push({ title: 'Content', code: args.content, diff: false });
  } else {
    const edits = (tool === 'Edit' ? [args] : Array.isArray(args.edits) ? args.edits : [])
      .filter(isRecord)
      .filter((e) => typeof e.old_string === 'string' || typeof e.new_string === 'string');
    edits.forEach((e, i) => {
      // A cut preview may have lost later edits: their number is not known. An Edit with
      // `replace_all` changes every occurrence, which its one diff does not show by itself.
      const title =
        tool === 'Edit'
          ? e.replace_all === true
            ? 'All occurrences'
            : undefined
          : read.cut
            ? `Edit ${i + 1}`
            : `Edit ${i + 1} of ${edits.length}`;
      parts.push({ title, code: editDiff(str(e.old_string) ?? '', str(e.new_string) ?? '', read.cut), diff: true });
    });
  }
  return parts.length ? { parts, cut: read.cut ? 4 : undefined } : undefined;
}

/** `send` / `ask` for the hqc tools `hqc_send` / `hqc_ask` (`mcp__hqc__hqc_ask` in Claude
 *  Code, SPEC §7), undefined for any other tool. */
export function hqcTool(tool: string): 'send' | 'ask' | undefined {
  for (const t of ['send', 'ask'] as const) if (tool === `hqc_${t}` || tool.endsWith(`__hqc_${t}`)) return t;
  return undefined;
}

/** For a call of `hqc_ask` (SPEC §7.1): the session it asked, '' if the arguments do not say;
 *  undefined for any other tool. */
export function askTarget(tool: string, argsPreview: string): string | undefined {
  if (hqcTool(tool) !== 'ask') return undefined;
  const s = callArgs(argsPreview).session;
  return typeof s === 'string' ? oneLine(s, 200) : '';
}

/** What a send or an ask took from the agent (SPEC §7): `text`, `session` and `files` (paths
 *  or artifact ids); a cut `args_preview` loses `files`. */
export function peerArgs(argsPreview: string): { text: string; session: string; files: string[] } {
  const a = callArgs(argsPreview);
  const files = Array.isArray(a.files) ? a.files.filter((f): f is string => typeof f === 'string') : [];
  return { text: typeof a.text === 'string' ? a.text : '', session: typeof a.session === 'string' ? a.session : '', files };
}

const str = (v: unknown) => (typeof v === 'string' ? v : undefined);
const num = (v: unknown) => (typeof v === 'number' ? v : undefined);

/** The result of `hqc_send` (`{to, delivery, message_seq}`, SPEC §7), undefined for none or an
 *  error. */
export function sendResult(r: EventOf<'tool.result'> | undefined): { to?: string; delivery?: string; message_seq?: number } | undefined {
  if (!r || r.payload.error) return undefined;
  const v = callArgs(r.payload.result_preview);
  return { to: str(v.to), delivery: str(v.delivery), message_seq: num(v.message_seq) };
}

/** A file of an ask's reply as the asking worker gives it (SPEC §7): the local `path` of the
 *  copy, or the `error` that stopped the download; `artifact_id` since T51. */
export interface ReplyFile {
  artifact_id?: string;
  name: string;
  kind?: string;
  path?: string;
  size?: number;
  error?: string;
}

/** The result of `hqc_ask` (`{from, reply, files?, message_seq}`, SPEC §7). A preview cut at
 *  4 KB keeps the whole strings before the cut; a reply cut itself is shown as the raw
 *  preview. */
export function askResult(r: EventOf<'tool.result'>): { from?: string; reply: string; files: ReplyFile[]; message_seq?: number } {
  const v = callArgs(r.payload.result_preview);
  const files = (Array.isArray(v.files) ? v.files : []).flatMap((f): ReplyFile[] => {
    if (!f || typeof f !== 'object') return [];
    const o = f as Record<string, unknown>;
    const name = str(o.name);
    if (!name) return [];
    return [{ artifact_id: str(o.artifact_id), name, kind: str(o.kind), path: str(o.path), size: num(o.size), error: str(o.error) }];
  });
  return { from: str(v.from), reply: str(v.reply) ?? r.payload.result_preview, files, message_seq: num(v.message_seq) };
}

/** Separates the final message of a reply from a send that went with it (T42, the hub's
 *  `peers::JOINED_SEPARATOR`). */
export const JOINED_SEPARATOR = '\n\n--- sent with hqc_send while answering ---\n';

/** The final message, then the texts of the sends that went with it. */
export function splitReply(reply: string): string[] {
  return reply.split(JOINED_SEPARATOR);
}

/** Paths a call touches: the path arguments and, for Bash, absolute or `~` words of the
 *  command. */
export function callPaths(tool: string, args: Record<string, unknown>): string[] {
  const out: string[] = [];
  for (const k of ['file_path', 'notebook_path', 'path']) if (typeof args[k] === 'string') out.push(args[k] as string);
  if (tool === 'Bash' && typeof args.command === 'string') {
    for (const w of args.command.split(/[\s;|&()<>'"=]+/)) if (/^(\/|~\/|~$)/.test(w)) out.push(w);
  }
  return out;
}

/** The first of `paths` outside `root` (an absolute folder), or undefined. `~` is taken for
 *  the home folder of `root` (`/Users/<name>` or `/home/<name>`). */
export function outsidePath(paths: string[], root: string | undefined): string | undefined {
  if (!root) return undefined;
  const home = /^\/(?:Users|home)\/[^/]+/.exec(root)?.[0];
  const norm = (p: string) => (home && (p === '~' || p.startsWith('~/')) ? home + p.slice(1) : p).replace(/\/+$/, '') || '/';
  const r = norm(root);
  return paths.find((p) => {
    const n = norm(p);
    if (!n.startsWith('/')) return false;
    return n !== r && !n.startsWith(`${r}/`);
  });
}

/** Text with nothing to see: whitespace, format characters (zero-width space and joiners, the
 *  byte order mark, the soft hyphen) and the blank-looking fillers (Hangul, Braille). */
export function invisible(text: string): boolean {
  return /^[\s\p{Cf}\u115F\u1160\u2800\u3164\uFFA0]*$/u.test(text);
}
