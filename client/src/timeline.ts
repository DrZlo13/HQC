// What one chat shows: stored events by `seq`, the live `agent.delta` stream and
// `subagents.live` list, optimistic messages keyed by `client_op_id`, and the fate of
// approval/clarify requests.
// Pure logic, no DOM and no network.

import type {
  AgentTask,
  ApprovalResponse,
  ApproverRef,
  ClarifyResponse,
  DeliveryChange,
  EventOf,
  HandoverWhy,
  HqcEvent,
  LiveSchedule,
  LiveSubagent,
  AgentReaction,
  Reaction,
  RequestCancel,
} from "./proto";

/** Claude Code's tools whose calls, made at once, run side by side and may each take long. It
 *  runs read-only commands and read-only MCP tools so too, which the client cannot tell from
 *  the others: such a call counts as one that waited (`Timeline.runSince`). */
const SIDE_BY_SIDE: ReadonlySet<string> = new Set(["Agent", "Task", "WebFetch", "WebSearch"]);

/** A file of a message not yet stored: shown by name, images by their local preview. */
export interface PendingAttachment {
  name: string;
  size: number;
  /** `data:` URL of an image (the CSP allows no `blob:`). */
  preview?: string;
}

export interface PendingMessage {
  client_op_id: string;
  text: string;
  attachments?: PendingAttachment[];
  /** `sending` until the hub echoes it back; `failed` if the POST failed. */
  status: "sending" | "failed";
  error?: string;
  /** The text is a reaction to a piece of an agent's text (SPEC 0.303). */
  reaction?: Reaction;
}

/** The session's agent's reaction to a piece of a message of the owner or of another session
 *  (`agent.reaction`, SPEC 0.311), with when the hub stored it. */
export interface AgentReactionOn {
  reaction: AgentReaction & { emoji: string };
  ts: string;
}

/** A reaction of the owner to a piece of an agent's text, stored (with its `ts`) or not yet
 *  (sending), for the mark on the piece. */
export interface ReactionOn {
  reaction: Reaction;
  /** When the hub stored it; absent for a pending one. */
  ts?: string;
}

export interface InvalidEvent {
  key: string;
  seq?: number;
  error: string;
  raw: unknown;
}

export type Item =
  /** `queued`: an input that came while a turn ran and waits for a turn of its own (SPEC §6),
   *  out of its `seq` place. */
  | { kind: "event"; key: string; event: HqcEvent; queued?: boolean }
  | { kind: "invalid"; key: string; invalid: InvalidEvent }
  | { kind: "pending"; key: string; pending: PendingMessage };

/** An `approval.response` this client wrote itself, before the hub's event arrived: `by` is
 *  the hub's to name, and this client does not know it. */
export type LocalApprovalResponse = Omit<ApprovalResponse, "by"> & { by?: string };

export interface RequestFate {
  response?: LocalApprovalResponse | ClarifyResponse;
  cancel?: RequestCancel;
  /** `seq` of the cancel. */
  cancelSeq?: number;
}

export class Timeline {
  private readonly bySeq = new Map<number, HqcEvent>();
  private readonly invalid: InvalidEvent[] = [];
  private readonly pending = new Map<string, PendingMessage>();
  private readonly echoed = new Set<string>();
  private readonly fates = new Map<string, RequestFate>();
  /** The answers this client sent and the hub took, with when the hub took them (this client's
   *  clock), by request id, until the hub's `*.response` or `*.cancel` event for the request
   *  arrives. */
  private readonly answered = new Map<string, { response: LocalApprovalResponse | ClarifyResponse; at: number }>();
  private readonly results = new Map<string, EventOf<"tool.result">>();
  private readonly calls = new Map<string, EventOf<"tool.call">>();
  /** The first `system task_notification` by its `call_id`; all of them by their `task_id`, in
   *  the order of `seq`. */
  private readonly endsByCall = new Map<string, EventOf<"system">>();
  private readonly endsByTask = new Map<string, EventOf<"system">[]>();
  /** The `side.answer` with the lowest `seq` of each side question, by the question's `event_id` (SPEC 0.232). */
  private readonly sideAnswers = new Map<string, EventOf<"side.answer">>();
  /** The last `card.ended` of each live card, by `card_id` (SPEC 0.313): the hub's own `lost`
   *  can be followed by the end the worker sends after it. */
  private readonly cardEnds = new Map<string, EventOf<"card.ended">>();
  /** Event ids a `retraction` took back (SPEC 0.179): not shown, also when they load later. */
  private readonly retracted = new Set<string>();
  private readonly requests = new Map<
    string,
    EventOf<"approval.request" | "clarify.request">
  >();
  /** The `approval.handover` of each request that went from its approver to the owner (SPEC
   *  0.300), by request id. */
  private readonly handovers = new Map<string, EventOf<"approval.handover">>();
  private readonly listeners = new Set<() => void>();
  /** `seq` of a stored `agent.thinking` that ended a thinking being written -> that thinking's
   *  item key, so the feed keeps its block and a block the user opened stays open. */
  private readonly keys = new Map<number, string>();
  /** Thinkings written so far, which name their items (`t<n>`). */
  private thinkings = 0;
  /** The item key of the thinking being written. */
  private thinkingKey = "";
  private sorted: HqcEvent[] | null = [];
  lastSeq = 0;
  /** Events before this `seq` are not loaded yet (`ChatSession` loads the newest page first);
   *  0 once the history is in. */
  olderFrom = 0;
  /** Text of the answer's `agent.delta` (not the thinking's) since the last `agent.message` or
   *  `reset`. */
  streaming = "";
  /** The subagents of the latest `subagents.live`. */
  liveAgents: LiveSubagent[] = [];
  /** When that list came (`Date.now()`): its `duration_ms` were counted then. */
  liveAgentsAt = 0;
  /** The session's schedules of the latest `schedules.live`, and when it came: its
   *  `due_in_ms` were counted then. */
  liveSchedules: LiveSchedule[] = [];
  liveSchedulesAt = 0;
  /** The agent's task list: the items of the stored `tasks` event with the highest `seq`, which
   *  is never a feed item (SPEC §6). The hub sends the latest one on subscribe also when the
   *  loaded history is newer than it, so an old `seq` is no gap. */
  tasks: AgentTask[] = [];
  private tasksSeq = 0;
  /** Every `tasks` event known, by `seq`: the feed shows what a task call changed in the list. */
  private taskLists: { seq: number; items: AgentTask[] }[] = [];
  /** The `seq` of every `tool.result` known, ascending: which `tasks` event belongs to a call. */
  private resultSeqs: number[] = [];
  /** The task list around the call whose `tool.result` has `resultSeq`. The worker writes the
   *  calls of a response first, then, for each result, a `tasks` event if the list changed and the
   *  result; so the call's own `tasks` is the last one below the result with no other result
   *  between it and the result (`own`). Its list after the call is that one and its list before
   *  the `tasks` before it; the list before is `[]` when none precedes and the history is loaded
   *  from its start, else undefined (not known). Without its own the call changed nothing: before
   *  and after are the last `tasks` below the result, undefined when none. */
  tasksAround(resultSeq: number): { own: boolean; before?: AgentTask[]; after?: AgentTask[] } {
    let at = this.taskLists.length - 1;
    while (at >= 0 && this.taskLists[at].seq >= resultSeq) at--;
    if (at < 0) return { own: false };
    const last = this.taskLists[at];
    if (hasSeqBetween(this.resultSeqs, last.seq, resultSeq)) return { own: false, before: last.items, after: last.items };
    const before = at > 0 ? this.taskLists[at - 1].items : this.olderFrom === 0 ? [] : undefined;
    return { own: true, before, after: last.items };
  }
  /** The thinking being written: the first `agent.delta` with `thinking` since the last
   *  `agent.thinking`, `agent.message` or `reset`, with the text of all of them (SPEC §6). */
  thinking: EventOf<"agent.delta"> | null = null;
  version = 0;
  /** Grows with every change of what `items()` and the feed built from them (`buildFeed`) read:
   *  a stored event (new, or one whose fields changed), the thinking being written, the invalid
   *  events, the messages not stored yet, the answer's text beginning while a thinking is
   *  written (`buildFeed` reads `streaming` then). It does not grow with the rest of the answer's
   *  text (`streaming`, drawn on its own), `subagents.live` or `schedules.live` (read by the cards
   *  when they render, not by `buildFeed`), or the answers to requests (`markAnswered`, read by
   *  the header and the request cards), which only `version` follows. */
  revision = 0;
  private agentReactionsAt = -1;
  private agentReactionsCache = new Map<number, AgentReactionOn[]>();
  private reactionsAt = -1;
  private reactionsCache = new Map<number, ReactionOn[]>();
  private itemsAt = -1;
  private itemsCache: Item[] = [];

  onChange(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  changed(): void {
    this.version++;
    for (const fn of this.listeners) fn();
  }

  apply(ev: HqcEvent): void {
    this.applyQuiet(ev);
    this.changed();
  }

  applyAll(evs: HqcEvent[]): void {
    for (const ev of evs) this.applyQuiet(ev);
    this.changed();
  }

  /** The stored input from the reply to `POST /input`. Shown at once, but `lastSeq` stays:
   *  events before it may still be on their way, and `subscribe` resumes from `lastSeq`. */
  applyReply(ev: HqcEvent): void {
    this.applyQuiet(ev, false);
    this.changed();
  }

  /** Applies `ev` without telling the listeners: the caller calls `changed()` after a batch.
   *  `advance` false leaves `lastSeq` where it is (`applyReply`). */
  applyQuiet(ev: HqcEvent, advance = true): void {
    if (ev.type === "agent.delta") {
      // `reset`: the runtime abandoned the attempt that wrote the text so far, and the thinking
      // with it (SPEC §4).
      if (ev.payload.reset) {
        if (this.thinking) this.revision++;
        this.streaming = "";
        this.thinking = null;
      } else if (!ev.payload.thinking) {
        // The text begun while a thinking is written ends the run that thinking is in: the feed
        // reads `streaming` for that (folded), so it is built again; later chunks change nothing.
        if (!this.streaming && this.thinking) this.revision++;
        this.streaming += ev.payload.text;
      } else {
        this.revision++;
        if (!this.thinking) this.thinkingKey = `t${++this.thinkings}`;
        const text = (this.thinking?.payload.text ?? "") + ev.payload.text;
        this.thinking = { ...(this.thinking ?? ev), payload: { ...ev.payload, text } };
      }
      return;
    }
    if (ev.type === "subagents.live") {
      this.liveAgents = ev.payload.agents;
      this.liveAgentsAt = Date.now();
      return;
    }
    if (ev.type === "schedules.live") {
      this.liveSchedules = ev.payload.schedules;
      this.liveSchedulesAt = Date.now();
      return;
    }
    // Clients see only stored events (SPEC §5.2); anything else without seq is dropped.
    if (ev.seq === undefined) return;
    if (ev.type === "tasks") {
      if (advance) this.lastSeq = Math.max(this.lastSeq, ev.seq);
      if (ev.seq > this.tasksSeq) {
        this.tasksSeq = ev.seq;
        this.tasks = ev.payload.items;
      }
      let at = this.taskLists.length;
      while (at > 0 && this.taskLists[at - 1].seq > ev.seq) at--;
      if (at === 0 || this.taskLists[at - 1].seq !== ev.seq) {
        this.taskLists.splice(at, 0, { seq: ev.seq, items: ev.payload.items });
        this.revision++;
      }
      return;
    }
    // Events are append-only: a seq seen before (REST page and subscribe backlog overlap,
    // the POST /input reply and its echo) is the same event. Only an input's `delivery`
    // changes (and with it a message's `payload.joined`), normally by a `delivery` frame
    // (`applyDelivery`); a frame sent while the socket
    // was down is lost, so a copy the hub sent again carries the current one. The reply to
    // `POST /input` (`advance: false`) may come after newer copies and never overrides them.
    // The hub also sends a reply to an ask again once it was delivered (`reply_delivered_at`,
    // SPEC §6), and a later copy keeps a time an earlier one had.
    const seen = this.bySeq.get(ev.seq);
    if (seen) {
      if (advance) {
        this.lastSeq = Math.max(this.lastSeq, ev.seq);
        const replyAt = ev.reply_delivered_at ?? seen.reply_delivered_at;
        if (
          seen.event_id === ev.event_id &&
          (seen.delivery !== ev.delivery ||
            seen.delivered_at !== ev.delivered_at ||
            seen.reply_delivered_at !== replyAt ||
            joined(seen) !== joined(ev) ||
            joinedAfter(seen) !== joinedAfter(ev) ||
            quiet(seen) !== quiet(ev))
        ) {
          this.bySeq.set(
            ev.seq,
            withFlags(
              { ...seen, delivery: ev.delivery, delivered_at: ev.delivered_at, reply_delivered_at: replyAt },
              joined(ev),
              quiet(ev),
              joinedAfter(ev),
            ),
          );
          this.sorted = null;
          this.revision++;
        }
      }
      return;
    }
    this.bySeq.set(ev.seq, ev);
    this.sorted = null;
    this.revision++;
    // An older page loaded behind the live tail ends no stream.
    const fresh = ev.seq > this.lastSeq;
    if (advance) this.lastSeq = Math.max(this.lastSeq, ev.seq);

    switch (ev.type) {
      case "user.message":
        if (ev.client_op_id) {
          this.pending.delete(ev.client_op_id);
          this.echoed.add(ev.client_op_id);
        }
        break;
      case "agent.message":
        if (fresh) {
          this.streaming = "";
          this.thinking = null;
        }
        break;
      case "agent.thinking":
        // It takes the place of the thinking being written, and its key.
        if (fresh && this.thinking) this.keys.set(ev.seq, this.thinkingKey);
        if (fresh) this.thinking = null;
        break;
      case "status":
        if (fresh && ev.payload.state !== "running") {
          this.streaming = "";
          this.thinking = null;
        }
        break;
      case "tool.call":
        this.calls.set(ev.payload.call_id, ev);
        break;
      case "tool.result":
        this.results.set(ev.payload.call_id, ev);
        insertSeq(this.resultSeqs, ev.seq);
        break;
      case "system":
        if (ev.payload.code === "task_notification") {
          earliest(this.endsByCall, ev.payload.call_id, ev);
          const task = ev.payload.task_id;
          if (task !== undefined) {
            const ends = this.endsByTask.get(task) ?? [];
            if (!ends.some((x) => x.seq === ev.seq)) insertSorted(ends, ev);
            this.endsByTask.set(task, ends);
          }
        }
        break;
      case "side.answer":
        earliest(this.sideAnswers, ev.payload.question, ev);
        break;
      case "card.ended": {
        const had = this.cardEnds.get(ev.payload.card_id);
        if (!had || had.seq! < ev.seq!) this.cardEnds.set(ev.payload.card_id, ev);
        break;
      }
      case "approval.request":
      case "clarify.request":
        this.requests.set(ev.payload.request_id, ev);
        break;
      case "approval.handover":
        earliest(this.handovers, ev.payload.request_id, ev);
        // A request whose own event is on a page not loaded: the card's fields are in the event.
        if (!this.requests.has(ev.payload.request_id)) this.requests.set(ev.payload.request_id, handoverRequest(ev));
        break;
      case "approval.response":
      case "clarify.response":
        this.fate(ev.payload.request_id).response = ev.payload;
        this.answered.delete(ev.payload.request_id);
        break;
      case "approval.cancel":
      case "clarify.cancel": {
        this.answered.delete(ev.payload.request_id);
        const f = this.fate(ev.payload.request_id);
        f.cancel = ev.payload;
        f.cancelSeq = ev.seq;
        break;
      }
      case "retraction":
        for (const id of ev.payload.event_ids) this.retracted.add(id);
        // The answer being written was taken back too: no message ends it (SPEC 0.179), nor
        // the thinking being written.
        if (fresh) {
          this.streaming = "";
          this.thinking = null;
        }
        break;
    }
  }

  /** Where a (re)subscription resumes: before the first input still `pending`, so the hub
   *  sends it again with its current `delivery` (a `delivery` frame may have been lost while
   *  the socket was down), else `lastSeq`. */
  resumeSeq(): number {
    let from = this.lastSeq;
    for (const [seq, ev] of this.bySeq) {
      if (ev.delivery === "pending" && seq <= from) from = seq - 1;
    }
    return Math.max(0, from);
  }

  /** A `delivery` frame (SPEC §6): new `delivery` / `delivered_at` of a stored input, and
   *  `joined` (and `joined_after`) when it went into the turn already running. A change for an event not loaded
   *  yet is dropped: the event arrives with current fields. */
  applyDelivery(d: DeliveryChange): void {
    const ev = this.bySeq.get(d.seq);
    if (!ev || ev.event_id !== d.event_id) return;
    this.bySeq.set(
      d.seq,
      withFlags(
        { ...ev, delivery: d.delivery, delivered_at: d.delivered_at },
        d.joined === true,
        d.quiet === true,
        d.joined_after,
      ),
    );
    this.sorted = null;
    this.revision++;
    this.changed();
  }

  /** The hub's copies of events already loaded (the newest page fetched again when a kept
   *  chat opens): `delivery`, `delivered_at`, `reply_delivered_at` and `payload.joined`, `joined_after` may
   *  have changed while nothing was subscribed, and the hub tells only subscriptions. Events
   *  not loaded, `lastSeq` and `olderFrom` stay: the subscription brings what came after
   *  `lastSeq`. */
  refresh(evs: HqcEvent[]): void {
    let changed = false;
    for (const ev of evs) {
      const seen = ev.seq === undefined ? undefined : this.bySeq.get(ev.seq);
      if (!seen || seen.event_id !== ev.event_id) continue;
      const replyAt = ev.reply_delivered_at ?? seen.reply_delivered_at;
      if (
        seen.delivery === ev.delivery &&
        seen.delivered_at === ev.delivered_at &&
        seen.reply_delivered_at === replyAt &&
        joined(seen) === joined(ev) &&
        joinedAfter(seen) === joinedAfter(ev) &&
        quiet(seen) === quiet(ev)
      )
        continue;
      this.bySeq.set(
        ev.seq!,
        withFlags(
          { ...seen, delivery: ev.delivery, delivered_at: ev.delivered_at, reply_delivered_at: replyAt },
          joined(ev),
          quiet(ev),
          joinedAfter(ev),
        ),
      );
      changed = true;
    }
    if (!changed) return;
    this.sorted = null;
    this.revision++;
    this.changed();
  }

  addInvalid(raw: unknown, error: string): void {
    const seq = (raw as { seq?: unknown })?.seq;
    const s = typeof seq === "number" ? seq : undefined;
    if (s !== undefined && this.invalid.some((i) => i.seq === s)) return;
    if (s !== undefined) this.lastSeq = Math.max(this.lastSeq, s);
    this.invalid.push({
      key: `inv-${s ?? this.invalid.length}-${this.version}`,
      seq: s,
      error,
      raw,
    });
    this.revision++;
    this.changed();
  }

  private fate(requestId: string): RequestFate {
    let f = this.fates.get(requestId);
    if (!f) this.fates.set(requestId, (f = {}));
    return f;
  }

  /** The request counts as answered once the hub took the answer, without waiting for its
   *  `*.response` event over the socket, which may come late. */
  markAnswered(requestId: string, response: LocalApprovalResponse | ClarifyResponse): void {
    // The event came before the reply of the POST: it is the answer already.
    const f = this.fates.get(requestId);
    if (f?.response || f?.cancel) return;
    this.answered.set(requestId, { response, at: Date.now() });
    this.changed();
  }

  /** An answer of this client is still missing its event: the session's `state`, which comes
   *  over the same socket, may still say it waits for it. */
  answeredLocally(): boolean {
    return this.answered.size > 0;
  }

  /** The hub's response or cancel when it has one, else the answer sent from this client. */
  requestFate(requestId: string): RequestFate {
    const f = this.fates.get(requestId);
    if (f?.response || f?.cancel) return f;
    const local = this.answered.get(requestId);
    return local ? { ...f, response: local.response } : (f ?? {});
  }

  /** The first user's message after `seq`: a stored one, else one not stored yet (`failed`
   *  when its POST failed); undefined when none stands after it. Another session's message,
   *  which the agent takes as input too, counts as one with no text: it answers nothing. */
  userMessageAfter(seq: number): { text: string; failed: boolean } | undefined {
    for (const e of this.events()) {
      if (e.seq! <= seq) continue;
      if (e.type === "user.message") return { text: e.payload.text, failed: false };
      if (e.type === "peer.message") return { text: "", failed: false };
    }
    const [p] = this.pending.values();
    return p && { text: p.text, failed: p.status === "failed" };
  }

  request(
    requestId: string,
  ): EventOf<"approval.request" | "clarify.request"> | undefined {
    return this.requests.get(requestId);
  }

  /** How live card `cardId` ended, once it did (SPEC 0.313). */
  cardEnd(cardId: string): EventOf<"card.ended"> | undefined {
    return this.cardEnds.get(cardId);
  }

  /** The runtime's answer to side question `eventId`, once it came (SPEC 0.232). */
  sideAnswerFor(eventId: string): EventOf<"side.answer"> | undefined {
    return this.sideAnswers.get(eventId);
  }

  resultFor(callId: string): EventOf<"tool.result"> | undefined {
    return this.results.get(callId);
  }

  /** The first `system task_notification` of the task the call `callId` started: by its
   *  `call_id`, else the first by its `task_id` after `after` (the call's `seq`) when `taskId`
   *  (the runtime's id of the task) is given: one before it ended an earlier run of the task. A
   *  later one, a SendMessage that continued a subagent, is not the end of the call. */
  taskEnd(callId: string, taskId?: string, after = -1): EventOf<"system"> | undefined {
    return this.endsByCall.get(callId) ?? (taskId === undefined ? undefined : this.endsByTask.get(taskId)?.find((e) => e.seq! > after));
  }

  /** The call that runs now, of the `tool.call`s after the last end of a turn. The model may
   *  make several at once. `inOrder` (Claude Code): the agent starts them in order, so the first
   *  without a `tool.result` runs, and a later one may still wait for it. Otherwise (Codex, ACP
   *  agents) a call is started when it comes, and a command may run on in the background while
   *  the agent makes further calls: the last call, while it has no result. */
  runningCall(inOrder: boolean): EventOf<"tool.call"> | undefined {
    const evs = this.events();
    let first: EventOf<"tool.call"> | undefined;
    for (let i = evs.length - 1; i >= 0; i--) {
      const e = evs[i];
      if (endsTurn(e)) break;
      if (e.type !== "tool.call") continue;
      const open = !this.results.has(e.payload.call_id);
      if (!inOrder) return open ? e : undefined;
      if (open) first = e;
    }
    return first;
  }

  /** Whether `result`, which came after `call`, is of a call `call` waited for: one made before
   *  it, unless the agent runs the two side by side. */
  private waitedFor(call: EventOf<"tool.call">, result: EventOf<"tool.result">): boolean {
    const before = this.calls.get(result.payload.call_id);
    return (
      !!before &&
      before.seq! < call.seq! &&
      !(SIDE_BY_SIDE.has(before.payload.tool) && SIDE_BY_SIDE.has(call.payload.tool))
    );
  }

  /** From when `call` (`runningCall`, the same `inOrder`) counts as running, in ms: its `ts`, or
   *  if later the `ts` of the last event after it that it waited for: `inOrder`, the result of a
   *  call made before it (`waitedFor`); the answer to a request of its own, or when the hub took
   *  this client's answer to one whose event has not come yet. A request of a subagent comes
   *  while the call goes on, and so does one of another tool beside a `SIDE_BY_SIDE` call: not
   *  every runtime's request names its call, so the tool's name tells them apart. */
  runSince(call: EventOf<"tool.call">, inOrder: boolean): number {
    const evs = this.events();
    let since = Date.parse(call.ts);
    const own = (requestId: string) => {
      const r = this.requests.get(requestId);
      if (r?.payload.subagent) return false;
      return !SIDE_BY_SIDE.has(call.payload.tool) || (r?.type === "approval.request" && r.payload.tool === call.payload.tool);
    };
    for (let i = evs.length - 1; i >= 0 && evs[i].seq! > call.seq!; i--) {
      const e = evs[i];
      if (
        ((e.type === "approval.response" || e.type === "clarify.response") && own(e.payload.request_id)) ||
        (inOrder && e.type === "tool.result" && this.waitedFor(call, e))
      ) {
        since = Math.max(since, Date.parse(e.ts));
        break;
      }
    }
    for (const [id, local] of this.answered)
      if ((this.requests.get(id)?.seq ?? 0) > call.seq! && own(id)) since = Math.max(since, local.at);
    return since;
  }

  /** `seq` of the last event that ended a turn (`endsTurn`), 0 if none did. */
  lastTurnEnd(): number {
    const evs = this.events();
    for (let i = evs.length - 1; i >= 0; i--) if (endsTurn(evs[i])) return evs[i].seq!;
    return 0;
  }

  /** Why a request is the owner's after its approver had it (SPEC 0.300): the hub's
   *  `approval.handover`, else the `handover` a request carries when the approver could not be
   *  asked at all; undefined for a request that never was an approver's. */
  handoverFor(requestId: string): { why: HandoverWhy; note?: string; approver: ApproverRef } | undefined {
    const h = this.handovers.get(requestId)?.payload;
    if (h) return { why: h.why, note: h.note, approver: h.approver };
    const r = this.requests.get(requestId);
    return r?.type === "approval.request" ? r.payload.handover : undefined;
  }

  /** Whether the hub's `approval.handover` of the request is here: its card stands there. */
  handedOver(requestId: string): boolean {
    return this.handovers.has(requestId);
  }

  /** Whether the request is with its approver: it names one and has not been handed over. */
  private atApprover(r: EventOf<"approval.request" | "clarify.request">): boolean {
    return r.type === "approval.request" && !!r.payload.approver && !this.handoverFor(r.payload.request_id);
  }

  /** Requests with neither an answer nor a cancellation that are the owner's, oldest first: one
   *  an approver has is not (SPEC 0.300). */
  openRequests(): EventOf<"approval.request" | "clarify.request">[] {
    return this.unanswered().filter((r) => !this.atApprover(r));
  }

  /** The open requests an approver decides now, oldest first (SPEC 0.300): the owner sees no
   *  card for them, only that the agent waits. */
  requestsAtApprover(): EventOf<"approval.request">[] {
    return this.unanswered().filter((r): r is EventOf<"approval.request"> => this.atApprover(r));
  }

  private unanswered(): EventOf<"approval.request" | "clarify.request">[] {
    return [...this.requests.values()]
      .filter((r) => {
        const f = this.requestFate(r.payload.request_id);
        return !f.response && !f.cancel;
      })
      .sort((a, b) => a.seq! - b.seq!);
  }

  /** Model of the last `usage` that names one, and the session's cost: the runtime's own
   *  running total of the last `usage` that has one (`session_cost_usd`, T27) plus the last
   *  total before each `/clear`, after which the runtime counts from 0 again (`system
   *  conversation_cleared`, SPEC §8.1), else the sum of `cost_usd` over the loaded history.
   *  `tokens` is counted the same way from `session_tokens` (SPEC 0.229), with no fallback: none
   *  when no `usage` has one. */
  usageTotals(): { model?: string; cost?: number; tokens?: number } {
    let model: string | undefined;
    let sum: number | undefined;
    let total: number | undefined;
    let before: number | undefined;
    let tokensTotal: number | undefined;
    let tokensBefore: number | undefined;
    for (const e of this.events()) {
      if (e.type === "system" && e.payload.code === "conversation_cleared") {
        if (total !== undefined) before = (before ?? 0) + total;
        total = undefined;
        if (tokensTotal !== undefined) tokensBefore = (tokensBefore ?? 0) + tokensTotal;
        tokensTotal = undefined;
        continue;
      }
      if (e.type !== "usage") continue;
      if (e.payload.model) model = e.payload.model;
      if (e.payload.cost_usd !== undefined)
        sum = (sum ?? 0) + e.payload.cost_usd;
      if (e.payload.session_cost_usd !== undefined)
        total = e.payload.session_cost_usd;
      if (e.payload.session_tokens !== undefined)
        tokensTotal = e.payload.session_tokens;
    }
    const runtime =
      before === undefined && total === undefined
        ? undefined
        : (before ?? 0) + (total ?? 0);
    const tokens =
      tokensBefore === undefined && tokensTotal === undefined
        ? undefined
        : (tokensBefore ?? 0) + (tokensTotal ?? 0);
    return { model, cost: runtime ?? sum, tokens };
  }

  /** The goal of the session while one is set (SPEC 0.218), from the stored `system goal`
   *  events: set starts it, each "not met" is a check and keeps the runtime's reason; met,
   *  failed and cleared end it, and so does `/clear`, whose new conversation has none. A
   *  compaction makes the CLI write the active goal's `set` again: a `set` of the condition
   *  already active keeps its checks. */
  goal(): { condition: string; checks: number; reason?: string } | null {
    let goal = null as { condition: string; checks: number; reason?: string } | null;
    for (const e of this.events()) {
      if (e.type !== "system") continue;
      if (e.payload.code === "conversation_cleared") {
        goal = null;
        continue;
      }
      const g = e.payload.code === "goal" ? e.payload.goal : undefined;
      if (!g) continue;
      if (g.state === "set") {
        if (goal?.condition !== g.condition) goal = { condition: g.condition, checks: 0 };
      } else if (g.state === "unmet") {
        // A check whose `set` is on a page not loaded still shows the goal, from its own condition.
        goal = { condition: g.condition, checks: (goal?.checks ?? 0) + 1, reason: g.reason };
      } else if (g.state === "met" || g.state === "failed" || g.state === "cleared") goal = null;
    }
    return goal;
  }

  /** The main agent's context as of the last `usage` that gives its size (SPEC §4, 0.222): its
   *  tokens, the limit the runtime compacts at, and when the prompt cache of the session ends
   *  (the `usage`'s time plus the seconds its cache had left then, `cache_ttl_s`; ms). A
   *  `/clear` after it empties it: the conversation is a new one. */
  contextUse(): { tokens: number; limit?: number; cacheEnd?: number } | undefined {
    let found: { tokens: number; limit?: number; cacheEnd?: number } | undefined;
    for (const e of this.events()) {
      if (e.type === "system" && e.payload.code === "conversation_cleared") {
        found = undefined;
        continue;
      }
      if (e.type !== "usage" || e.payload.context_tokens === undefined) continue;
      const ttl = e.payload.cache_ttl_s;
      const at = Date.parse(e.ts);
      found = {
        tokens: e.payload.context_tokens,
        limit: e.payload.context_limit,
        cacheEnd: ttl !== undefined && !Number.isNaN(at) ? at + ttl * 1000 : undefined,
      };
    }
    return found;
  }

  /** The call of a result: results whose call is in the timeline are shown with it. */
  callFor(callId: string): EventOf<"tool.call"> | undefined {
    return this.calls.get(callId);
  }

  addPending(
    clientOpId: string,
    text: string,
    attachments?: PendingAttachment[],
    reaction?: Reaction,
  ): void {
    if (this.echoed.has(clientOpId)) return;
    const p: PendingMessage = {
      client_op_id: clientOpId,
      text,
      status: "sending",
    };
    if (attachments?.length) p.attachments = attachments;
    if (reaction) p.reaction = reaction;
    this.pending.set(clientOpId, p);
    this.revision++;
    this.changed();
  }

  failPending(clientOpId: string, error: string): void {
    const p = this.pending.get(clientOpId);
    if (!p) return;
    this.pending.set(clientOpId, { ...p, status: "failed", error });
    this.revision++;
    this.changed();
  }

  dropPending(clientOpId: string): PendingMessage | undefined {
    const p = this.pending.get(clientOpId);
    this.pending.delete(clientOpId);
    this.revision++;
    this.changed();
    return p;
  }

  /** Drops the stored events and all that was drawn from them, when what was loaded does not
   *  continue the hub's history (`ChatSession.load`). Messages not stored yet, the answers this
   *  client sent and the transport state (deltas, live lists) stay, and so do the listeners. */
  clear(): void {
    this.bySeq.clear();
    this.invalid.length = 0;
    this.echoed.clear();
    this.fates.clear();
    this.results.clear();
    this.calls.clear();
    this.endsByCall.clear();
    this.endsByTask.clear();
    this.sideAnswers.clear();
    this.cardEnds.clear();
    this.retracted.clear();
    this.requests.clear();
    this.keys.clear();
    this.tasks = [];
    this.tasksSeq = 0;
    this.taskLists = [];
    this.resultSeqs = [];
    this.sorted = null;
    this.lastSeq = 0;
    this.olderFrom = 0;
    this.revision++;
    this.changed();
  }

  /** The socket dropped: deltas after the gap would not continue the buffered text, and the
   *  subagents and schedules may have ended meanwhile (the next subscribe brings the hub's
   *  lists). */
  reset(): void {
    if (!this.streaming && !this.thinking && !this.liveAgents.length && !this.liveSchedules.length) return;
    if (this.thinking) this.revision++;
    this.streaming = "";
    this.thinking = null;
    this.liveAgents = [];
    this.liveSchedules = [];
    this.changed();
  }

  /** The stored events in `seq` order, without the retracted ones and the retractions, and the
   *  inputs the owner took back (`delivery` `withdrawn`, SPEC 0.219). */
  events(): HqcEvent[] {
    if (!this.sorted)
      this.sorted = [...this.bySeq.values()]
        .filter((e) => e.type !== "retraction" && !this.retracted.has(e.event_id) && e.delivery !== "withdrawn")
        .sort((a, b) => a.seq! - b.seq!);
    return this.sorted;
  }

  /** Whether the owner took the input at `seq` back. */
  isWithdrawn(seq: number): boolean {
    return this.bySeq.get(seq)?.delivery === "withdrawn";
  }

  /** The agent's reactions to pieces of the message at `seq` (SPEC 0.311): per piece (`at`,
   *  `len`) the latest `agent.reaction`, none when that one took it back; the same arrays while
   *  `revision` stays. */
  agentReactionsOn(seq: number): readonly AgentReactionOn[] {
    if (this.agentReactionsAt !== this.revision) {
      const latest = new Map<string, { reaction: AgentReaction; ts: string }>();
      for (const e of this.events()) {
        if (e.type !== "agent.reaction") continue;
        const r = e.payload;
        latest.set(`${r.seq}:${r.at}:${r.len}`, { reaction: r, ts: e.ts });
      }
      const by = new Map<number, AgentReactionOn[]>();
      for (const { reaction, ts } of latest.values()) {
        if (!reaction.emoji) continue;
        const r = { reaction: { ...reaction, emoji: reaction.emoji }, ts };
        by.set(reaction.seq, [...(by.get(reaction.seq) ?? []), r]);
      }
      this.agentReactionsCache = by;
      this.agentReactionsAt = this.revision;
    }
    return this.agentReactionsCache.get(seq) ?? [];
  }

  /** The owner's reactions to pieces of the text of the event at `seq` (any event of the
   *  feed), stored ones in the order of their events, then those not stored
   *  yet; the same arrays while `revision` stays. */
  reactionsOn(seq: number): readonly ReactionOn[] {
    if (this.reactionsAt !== this.revision) {
      const by = new Map<number, ReactionOn[]>();
      const add = (r: ReactionOn) => by.set(r.reaction.seq, [...(by.get(r.reaction.seq) ?? []), r]);
      for (const e of this.events()) {
        // A message that failed to send is no reaction (a failed POST marks nothing either).
        if (e.type !== "user.message" || !e.payload.reaction || e.delivery === "failed") continue;
        add({ reaction: e.payload.reaction, ts: e.ts });
      }
      for (const p of this.pending.values()) {
        if (p.reaction && p.status === "sending") add({ reaction: p.reaction });
      }
      this.reactionsCache = by;
      this.reactionsAt = this.revision;
    }
    return this.reactionsCache.get(seq) ?? [];
  }

  /** The feed's items; the same array while `revision` stays, so callers do not change it. */
  items(): Item[] {
    if (this.itemsAt !== this.revision) {
      this.itemsCache = this.buildItems();
      this.itemsAt = this.revision;
    }
    return this.itemsCache;
  }

  private buildItems(): Item[] {
    // A side answer is drawn in its question's block (SPEC 0.232), the end of a live card in the
    // block of its start (SPEC 0.313), not as items of their own. An agent's reaction is a mark on
    // the message it is on (SPEC 0.311), no item either.
    const bySeq: Item[] = this.events().filter((e) => e.type !== "side.answer" && e.type !== "card.ended" && e.type !== "agent.reaction").map((e) => ({
      kind: "event",
      key: this.keys.get(e.seq!) ?? `e${e.seq}`,
      event: e,
    }));
    for (const inv of this.invalid) {
      const item: Item = { kind: "invalid", key: inv.key, invalid: inv };
      const at =
        inv.seq === undefined ? -1 : bySeq.findIndex((i) => seqOf(i) > inv.seq!);
      if (at < 0) bySeq.push(item);
      else bySeq.splice(at, 0, item);
    }
    const out = placeQueued(bySeq);
    // An input that came while the agent's text or thinking was being written stands under it
    // (SPEC §6): the `agent.message` or `agent.thinking` goes above the inputs with
    // `during_text` right before it in `seq` order, never above the input it answers. A final
    // message takes the `usage` right after it along, which the feed draws in its block, and
    // the line that says how the turn ended (`turn_interrupted`, `turn_ended_early`), which the
    // worker sends after that `usage`. An input `placeQueued` moved after the turn it waited
    // through is no longer there: its own turn's text stays under it.
    let floor = 0;
    for (let i = 0; i < out.length; i++) {
      const a = out[i];
      if (a.kind !== "event") continue;
      if (a.event.type !== "agent.message" && a.event.type !== "agent.thinking") continue;
      const message = a.event.type === "agent.message" ? a.event : undefined;
      let n = 1;
      if (message?.payload.final) {
        const u = out[i + n];
        if (u?.kind === "event" && u.event.type === "usage") n++;
        const end = out[i + n];
        if (end?.kind === "event" && isTurnEndLine(end.event)) n++;
      }
      const answers = message?.payload.in_reply_to;
      let at = i;
      while (at > floor) {
        const prev = out[at - 1];
        if (prev.kind !== "event" || prev.queued || prev.event.event_id === answers) break;
        // An input the agent took after some of its work right before the text is stepped over:
        // its place is behind this text or later (the next pass moves it there), and the inputs
        // above it may have come while this text was written.
        if (!duringText(prev) && joinedAfter(prev.event) === undefined) break;
        at--;
      }
      if (at < i) out.splice(at, 0, ...out.splice(i, n));
      floor = i + n;
      i += n - 1;
    }
    // An input the agent took after some of its work (`joined_after`) stands where it took it:
    // behind the last event of the agent stored before the hub took the runtime's ack (SPEC §6),
    // below the text and the calls that came before. It only moves down: one `placeQueued`
    // already put behind a waiting input stays. Several behind the same event keep their `seq`
    // order.
    const moved = new Set<Item>();
    for (let i = 0; i < out.length; i++) {
      const input = out[i];
      const after = input.kind === "event" ? joinedAfter(input.event) : undefined;
      if (input.kind !== "event" || after === undefined || moved.has(input)) continue;
      // The events that are no input stand in `seq` order here (the passes above move inputs, or
      // a text up past inputs), so the anchor is the last of them after the input up to `after`.
      let anchor = -1;
      for (let j = i + 1; j < out.length; j++) {
        const e = out[j];
        if (e.kind !== "event" || e.event.type === "user.message" || e.event.type === "peer.message") continue;
        if (e.event.seq! > after) break;
        anchor = j;
      }
      if (anchor < 0) continue;
      out.splice(i, 1);
      let at = anchor;
      for (let o = out[at]; o && o.kind === "event" && moved.has(o) && o.event.seq! < input.event.seq!; o = out[at]) at++;
      out.splice(at, 0, input);
      moved.add(input);
      i--;
    }
    // The thinking being written stands after the stored events, above the inputs that came
    // while it was written and those still waiting for a turn of their own, before the
    // messages not stored yet.
    if (this.thinking) {
      let at = out.length;
      while (at > floor && underThinking(out[at - 1])) at--;
      out.splice(at, 0, { kind: "event", key: this.thinkingKey, event: this.thinking });
    }
    for (const p of this.pending.values()) {
      out.push({ kind: "pending", key: `p-${p.client_op_id}`, pending: p });
    }
    return out;
  }

  /** True if some user message ended with `delivery: failed` (SPEC §5.2): offer retry. */
  hasFailedDelivery(): boolean {
    return this.events().some(
      (e) => e.type === "user.message" && e.delivery === "failed",
    );
  }
}

/** A stored input, or side question (SPEC 0.232), the hub marked as come while the agent's text
 *  or thinking was being written (SPEC §6), unless the agent took it after some of its work (`joined_after`): it stands where
 *  the agent took it, under the text it came during already. */
export function duringText(it: Item): boolean {
  return (
    it.kind === "event" &&
    (it.event.type === "user.message" || it.event.type === "peer.message" || it.event.type === "side.question") &&
    it.event.payload.during_text === true &&
    joinedAfter(it.event) === undefined
  );
}

/** An input that stands under the thinking being written: one that came while it was written,
 *  unless `placeQueued` moved it after the turn it waited through, or one still waiting for a
 *  turn of its own, as under the text being written. One the agent took after some of its work
 *  (`joined_after`) is not under it: the agent took it before it began the thinking. */
function underThinking(it: Item): boolean {
  if (it.kind !== "event") return false;
  return it.queued ? it.event.delivery === "pending" : duringText(it);
}

/** The line the worker sends after a turn's `usage` when the turn did not complete (SPEC §4). */
function isTurnEndLine(e: HqcEvent): boolean {
  return e.type === "system" && (e.payload.code === "turn_interrupted" || e.payload.code === "turn_ended_early");
}

/** The event ends a turn (SPEC §17.1): the final `agent.message`, `status` `idle` or `error`,
 *  `system turn_lost`. */
export function endsTurn(e: HqcEvent): boolean {
  switch (e.type) {
    case "agent.message":
      return e.payload.final;
    case "status":
      return e.payload.state === "idle" || e.payload.state === "error";
    case "system":
      return e.payload.code === "turn_lost";
    default:
      return false;
  }
}

/** The input whose turn this event ends (`in_reply_to`). */
function endOf(e: HqcEvent | undefined): string | undefined {
  return e?.type === "agent.message" || e?.type === "status" ? e.payload.in_reply_to : undefined;
}

/** `end` is a `system turn_lost` the hub wrote after it took `e`'s delivery: the runtime took `e`
 *  into the turn that was lost (its own, or one the runtime ran by itself, which a lost turn
 *  does not name), so `e` waited for nothing. Both times are the hub's clock. */
function takenBeforeLoss(e: EventOf<"user.message" | "peer.message">, end: HqcEvent): boolean {
  return (
    end.type === "system" &&
    end.payload.code === "turn_lost" &&
    e.delivered_at !== undefined &&
    Date.parse(e.delivered_at) <= Date.parse(end.ts)
  );
}

/** An input the hub queued for the agent (SPEC §5.2): it has a `delivery`. */
function isInput(e: HqcEvent): e is EventOf<"user.message" | "peer.message"> {
  return (e.type === "user.message" || e.type === "peer.message") && e.delivery !== undefined;
}

/** An input that, come while a turn runs, waits for a turn of its own: not `joined` to that
 *  turn, not failed, and not taken when it was written (a mirrored one is delivered at its own
 *  `ts`, SPEC §9.2). One with `during_text` too: taken only after that turn, it stands after it. */
function mayWait(e: EventOf<"user.message" | "peer.message">): boolean {
  return (
    !joined(e) &&
    e.delivery !== "failed" &&
    !(e.delivered_at && Date.parse(e.delivered_at) <= Date.parse(e.ts))
  );
}

/** An event of the agent's work in a turn: `status running`, `system context_compacted` (a
 *  `/compact` starts its turn with it), `system command_output` (a slash command's turn starts
 *  with its output, SPEC 0.218), or what its runtime wrote but an input and the turn's `usage`. */
function agentWork(e: HqcEvent): boolean {
  if (e.type === "status") return e.payload.state === "running";
  if (e.type === "system" && (e.payload.code === "context_compacted" || e.payload.code === "command_output")) return true;
  return e.author.kind === "agent" && e.type !== "peer.message" && e.type !== "usage";
}

/** The inputs that came while a turn ran and wait for a turn of their own (SPEC §6), out of
 *  their `seq` place: each stands where its turn starts, after the turns it waited through,
 *  before the agent's first event of work, or before the end of its own turn: one that names it
 *  (`in_reply_to`), or one with no turn opened since the end before that names no input and is
 *  no `status` closing that same turn; one whose turn has not started stands at the bottom. In
 *  `seq` order a turn runs from an input that does not wait, or from the agent's work, to an
 *  event that `endsTurn`. A delivered input waited only if the first end of a turn after it is
 *  not its own and, when that end is a `system turn_lost`, came before its delivery. An input
 *  that opens a turn and does not wait takes the waiting ones delivered by then along in front
 *  of it (SPEC 0.365): the hub delivers in order, so no later turn is theirs. A `joined`
 *  input behind waiting ones went into one of the later turns after the last of them that was
 *  delivered before it: it stays right behind that one; if each was still
 *  pending when it was delivered it went past them all, into the turn running then, and stands
 *  at its own `seq`. A `quiet` input (the hub keeps it as `payload.quiet`: written into the
 *  history as a Stop ended the turn that ran then, no turn of its own) never waits and opens no
 *  turn: it stays at its own `seq` until the `joined_after` pass of `items` moves it behind the
 *  last event of the agent stored before it was written. */
function placeQueued(items: Item[]): Item[] {
  const nextEnd: (HqcEvent | undefined)[] = [];
  let end: HqcEvent | undefined;
  for (let i = items.length - 1; i >= 0; i--) {
    nextEnd[i] = end;
    const it = items[i];
    if (it.kind === "event" && endsTurn(it.event)) end = it.event;
  }
  const out: Item[] = [];
  const waiting: Extract<Item, { kind: "event" }>[] = [];
  // The first `n` waiting inputs, with the joined ones right behind them.
  const take = (n: number) => {
    while (n > 0 && n < waiting.length && joined(waiting[n].event)) n++;
    for (const w of waiting.splice(0, n)) out.push({ ...w, queued: true });
  };
  const headDelivered = () => waiting[0]?.event.delivery === "delivered";
  let open = false;
  items.forEach((it, i) => {
    if (it.kind !== "event") return void out.push(it);
    const e = it.event;
    if (isInput(e)) {
      if (quiet(e) && e.delivery !== "failed") {
        out.push(it);
        return;
      }
      if (joined(e) && waiting.length > 0) {
        // Behind the last waiting input delivered before it (and the inputs that joined behind
        // that one); it went past those delivered after it or still pending.
        const k = anchorOf(e, waiting);
        if (k >= 0) {
          let at = k + 1;
          while (at < waiting.length && joined(waiting[at].event)) at++;
          waiting.splice(at, 0, it);
          return;
        }
      }
      const next = nextEnd[i];
      const waited =
        e.delivery === "pending" ||
        (next !== undefined && endOf(next) !== e.event_id && !takenBeforeLoss(e, next));
      if ((open || waiting.length > 0) && mayWait(e) && waited) {
        waiting.push(it);
        return;
      }
      if (e.delivery !== "failed" && !joined(e)) {
        // The hub delivers in order: a waiting input delivered before this one was taken
        // before it, into a turn or the one running then, though no turn showed it.
        let n = 0;
        while (n < waiting.length && deliveredBy(waiting[n].event, e)) n++;
        take(n);
        open = true;
      }
      out.push(it);
      return;
    }
    if (endsTurn(e)) {
      // The end of a waiting input's own turn: it started without work of the agent before.
      const own = waiting.findIndex((w) => w.event.event_id === endOf(e));
      if (own >= 0) take(own + 1);
      else if (!open && e.type !== "status" && endOf(e) === undefined && headDelivered()) take(1);
      out.push(it);
      open = false;
      return;
    }
    if (!open && agentWork(e)) {
      if (headDelivered()) take(1);
      open = true;
    }
    out.push(it);
  });
  take(waiting.length);
  return out;
}

/** `w` was delivered no later than the delivered `e`. */
function deliveredBy(w: HqcEvent, e: HqcEvent): boolean {
  return (
    w.delivery === "delivered" &&
    w.delivered_at !== undefined &&
    e.delivered_at !== undefined &&
    Date.parse(w.delivered_at) <= Date.parse(e.delivered_at)
  );
}

/** Where the joined input `e` stands in `waiting`: the index of the last waiting input delivered
 *  at or before `e` was (it joined a turn after that one's start), -1 when it went past all of
 *  them (each was still pending when `e` was delivered, or is now). Inputs that joined
 *  themselves are not counted: they stand behind the input they follow. */
function anchorOf(e: HqcEvent, waiting: Extract<Item, { kind: "event" }>[]): number {
  if (!e.delivered_at) return waiting.length - 1;
  const at = Date.parse(e.delivered_at);
  for (let i = waiting.length - 1; i >= 0; i--) {
    const w = waiting[i].event;
    if (!joined(w) && w.delivery !== "pending" && w.delivered_at && Date.parse(w.delivered_at) <= at) return i;
  }
  return -1;
}

function seqOf(i: Item): number {
  if (i.kind === "event") return i.event.seq ?? Infinity;
  if (i.kind === "invalid") return i.invalid.seq ?? Infinity;
  return Infinity;
}

/** `payload.joined` of an input (a message of the user or of another session): the hub sets it
 *  when the runtime took the message into the turn already running (SPEC §17.2), the one change
 *  of a stored payload. */
function joined(e: HqcEvent): boolean {
  return (e.type === "user.message" || e.type === "peer.message") && e.payload.joined === true;
}

/** `payload.quiet` of an input: the hub sets it when the runtime wrote the message into the
 *  agent's history without a turn, at a Stop (SPEC 0.231). */
function quiet(e: HqcEvent): boolean {
  return (e.type === "user.message" || e.type === "peer.message") && e.payload.quiet === true;
}

/** `payload.joined_after` of a joined or a quiet input (SPEC §6): the `seq` of the last event of
 *  the agent stored before the hub took the runtime's ack, when it is past the input's own; none
 *  for an input joined before 0.221. */
function joinedAfter(e: HqcEvent): number | undefined {
  if (!joined(e) && !quiet(e)) return undefined;
  const a = (e.payload as { joined_after?: number }).joined_after;
  return typeof a === "number" && a > e.seq! ? a : undefined;
}

/** `e` with `payload.joined`, `payload.quiet` and `joined_after` set when `joined`, `quiet` and
 *  `after` say so; none of them is taken back. */
function withFlags(e: HqcEvent, joined: boolean, quiet: boolean, after?: number): HqcEvent {
  if ((e.type !== "user.message" && e.type !== "peer.message") || (!joined && !quiet)) return e;
  const add: { joined?: true; quiet?: true; joined_after?: number } = {};
  if (joined && !e.payload.joined) add.joined = true;
  if (quiet && !e.payload.quiet) add.quiet = true;
  if (after !== undefined && e.payload.joined_after !== after) add.joined_after = after;
  if (Object.keys(add).length === 0) return e;
  return { ...e, payload: { ...e.payload, ...add } } as HqcEvent;
}

/** The request an `approval.handover` hands to the owner as an `approval.request` event of the
 *  handover's place, carrying the handover: what a card is built from (SPEC 0.300). Its author is
 *  the session's agent, as of every request an approver gets: the hub's own authorship of the
 *  handover would make it a worker's request. */
export function handoverRequest(ev: EventOf<"approval.handover">): EventOf<"approval.request"> {
  const { request_id, why, approver, request } = ev.payload;
  return {
    ...ev,
    type: "approval.request",
    author: { kind: "agent", id: ev.session_id },
    payload: { ...request, request_id, approver: undefined, handover: { why, approver } },
  };
}

/** `seq` into the ascending `seqs`, once. */
function insertSeq(seqs: number[], seq: number | undefined): void {
  if (seq === undefined) return;
  const i = lowerBound(seqs, seq);
  if (seqs[i] !== seq) seqs.splice(i, 0, seq);
}

/** The index of the first of the ascending `seqs` that is not below `seq`. */
function lowerBound(seqs: number[], seq: number): number {
  let lo = 0;
  let hi = seqs.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (seqs[mid] < seq) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** Whether one of the ascending `seqs` lies strictly between `from` and `to`. */
function hasSeqBetween(seqs: number[], from: number, to: number): boolean {
  const i = lowerBound(seqs, from + 1);
  return i < seqs.length && seqs[i] < to;
}

/** `ev` in `list`, which is in the order of `seq`, at its place. */
function insertSorted(list: HqcEvent[], ev: HqcEvent): void {
  let i = list.length;
  while (i > 0 && list[i - 1].seq! > ev.seq!) i--;
  list.splice(i, 0, ev);
}

/** `ev` under `key` in `m` unless an earlier one (by `seq`) is there: an older page may load
 *  after it. No key, no entry. */
function earliest<T extends HqcEvent>(m: Map<string, T>, key: string | undefined, ev: T): void {
  if (key === undefined) return;
  const had = m.get(key);
  if (!had || had.seq! > ev.seq!) m.set(key, ev);
}
