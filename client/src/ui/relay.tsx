// Messages between sessions in the feed (T51, SPEC §7.1): violet blocks, ↗ for what left this
// session and ↙ for what came into it, the other session's address as a link (plain text when
// the session is deleted or unknown). The answering session shows the `peer.message` and the
// final message answering it; the asking one its own `hqc_send` / `hqc_ask` call and the ask's
// result. The time a message was delivered comes from the event in the other session.

import { Fragment, type ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import type { Api } from '../api';
import { PROJECT_COLORS } from '../theme';
import { ARTIFACT_KINDS, type ArtifactKind, type EventOf, type HqcEvent } from '../proto';
import { AttachmentView } from './attachments';
import { MessageButtons, SEEN_LABEL, UsageParts, type ChatActions, type RoomAgent } from './cards';
import { askResult, hqcTool, peerArgs, sendResult, splitReply, type Block, type ReplyFile } from './feed';
import { IconArrowIn, IconArrowOut } from './icons';
import { formatTime, modelName } from './labels';
import { CopyButton, Markdown } from './Markdown';
import { agentMarks, allMarks, takesReactions, splitMarks, ownMarks, reactable } from './reactions';

/** `ChatActions.peerMessage` over the events API: the event at `seq` of a session, kept once
 *  it is delivered (it does not change after that), asked again after 15 s until then. */
export function peerMessages(api: Api): (sessionId: string, seq: number) => Promise<HqcEvent | undefined> {
  const cache = new Map<string, { at: number; p: Promise<HqcEvent | undefined> }>();
  return (sessionId, seq) => {
    const key = `${sessionId}/${seq}`;
    const hit = cache.get(key);
    if (hit && Date.now() - hit.at < 15_000) return hit.p;
    const p = api.events(sessionId, seq - 1, 1).then((page) => page.events.find((e) => e.seq === seq));
    cache.set(key, { at: Date.now(), p });
    p.then(
      (e) => e?.delivered_at && cache.set(key, { at: Infinity, p }),
      () => cache.delete(key),
    );
    return p;
  };
}

/** The `peer.message` this session left in session `sessionId` at `seq`. */
function usePeerMessage(actions: ChatActions, sessionId: string | undefined, seq: number | undefined) {
  const [ev, setEv] = useState<EventOf<'peer.message'>>();
  const version = actions.timeline.version;
  useEffect(() => {
    if (!sessionId || seq === undefined || !actions.peerMessage || ev?.delivered_at) return;
    let live = true;
    actions.peerMessage(sessionId, seq).then(
      (e) => live && e?.type === 'peer.message' && setEv(e),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [sessionId, seq, version]);
  return ev;
}

/** The message's buttons as `Relay` hands them to its body: `tail`, for the end of the text's
 *  last line (`Markdown`'s `tail`); `meta`, for the right end of a line of its own below. Both
 *  null for an empty text. */
interface RelayButtons {
  tail: ComponentChildren;
  meta: ComponentChildren;
}

/** A message from or to another session: a head (arrow, label, the other session, the time) and
 *  the body `children` draws, given the message's buttons. `rx`: its `data-rx-seq`, when the texts
 *  in it take reactions (reactions.ts). */
function Relay({
  dir,
  label,
  peer,
  when,
  text,
  rx,
  children,
}: {
  dir: 'in' | 'out';
  label: string;
  peer: ComponentChildren;
  when?: ComponentChildren;
  /** The message's text, for its Copy button; an empty text has none. */
  text: string;
  rx?: number;
  children: (buttons: RelayButtons) => ComponentChildren;
}) {
  const buttons = text ? <CopyButton text={text} icon /> : null;
  return (
    <section class={`relay relay-${dir}`} aria-label={`${label} another session`} data-rx-seq={rx}>
      <div class="relay-head">
        <span class="relay-arrow">{dir === 'out' ? <IconArrowOut /> : <IconArrowIn />}</span>
        <span class="relay-label">{label}</span>
        {peer}
        <span class="relay-when meta">{when}</span>
      </div>
      {children({
        tail: buttons && <MessageButtons tail>{buttons}</MessageButtons>,
        meta: buttons && <MessageButtons>{buttons}</MessageButtons>,
      })}
    </section>
  );
}

/** The other session: a link with its title (the address in the tooltip) while the user has
 *  it, else `label` (or `target`) as text. */
function PeerLink({ target, label, actions }: { target: string; label?: string; actions: ChatActions }) {
  const s = target ? actions.findSession?.(target) : undefined;
  if (s)
    return (
      <a class={s.title ? 'relay-peer' : 'relay-peer mono'} href={`#/s/${s.id}`} title={s.address}>
        {s.title || s.address}
      </a>
    );
  return <span class="relay-peer mono">{label ?? target}</span>;
}

function Files({ ids, seq, actions }: { ids: string[]; seq?: number; actions: ChatActions }) {
  if (!ids.length) return null;
  return (
    <div class="relay-files">
      {ids.map((id) => (
        <AttachmentView key={id} id={id} seq={seq} actions={actions} />
      ))}
    </div>
  );
}

/** Files known only by what the agent named (`files` of a call): their names. */
function FileNames({ names }: { names: string[] }) {
  if (!names.length) return null;
  return (
    <div class="relay-files">
      {names.map((n) => (
        <div key={n} class="relay-file">
          <span class="mono">{n.split('/').pop() || n}</span>
        </div>
      ))}
    </div>
  );
}

function Separator() {
  return <div class="relay-sep">sent with hqc_send while answering</div>;
}

const kindOf = (k: string | undefined): ArtifactKind | undefined =>
  (ARTIFACT_KINDS as readonly string[]).includes(k ?? '') ? (k as ArtifactKind) : undefined;

/** "↙ Question from X" / "↙ Message from X": a `peer.message` that came into this session;
 *  `queued`: it waits for a turn of its own (`Item.queued`), said while it is `pending`. In a
 *  room, a post of one of its agents is a chat message of its own (`RoomPost`). */
export function PeerMessageBlock({ event, actions, queued }: { event: EventOf<'peer.message'>; actions: ChatActions; queued?: boolean }) {
  const p = event.payload;
  const agent = actions.roomAgent?.(p.from_session_id);
  if (agent) return <RoomPost event={event} agent={agent} actions={actions} />;
  const from = <PeerLink target={p.from_session_id} label={p.from ?? `session ${p.from_session_id.slice(-8)}`} actions={actions} />;
  if (p.mode === 'reaction') return <PeerReactionLine event={event} from={from} />;
  // The owner's reactions to pieces of it and the agent's (SPEC 0.311).
  const marks = allMarks(ownMarks(actions, event.seq), agentMarks(actions, event.seq));
  return (
    <Relay
      rx={reactable(actions, event.seq)}
      dir="in"
      label={p.mode === 'ask' ? 'Question from' : 'Message from'}
      peer={from}
      when={
        <>
          {p.joined && (
            <span class="msg-seen" role="img" aria-label={SEEN_LABEL} title={SEEN_LABEL}>
              👀{' '}
            </span>
          )}
          {queued && event.delivery === 'pending' ? `${formatTime(event.ts)} · queued` : formatTime(event.ts)}
        </>
      }
      text={p.text}
    >
      {({ tail }) => (
        <>
          <Markdown class="text" text={p.text} tail={tail} marks={marks} rxText={event.seq} />
          <Files ids={p.artifact_ids} seq={event.seq} actions={actions} />
        </>
      )}
    </Relay>
  );
}

/** Another session's reaction to a message this session sent it (SPEC 0.311): one line, as the
 *  owner's reaction is: from whom, the emoji (the meaning it was sent with in the tooltip), the
 *  start of the piece, and the time; "took back" when it was taken back. */
function PeerReactionLine({ event, from }: { event: EventOf<'peer.message'>; from: ComponentChildren }) {
  const r = event.payload.reaction;
  const quote = (r?.quote ?? '').replace(/\s+/g, ' ').trim();
  return (
    <div class="rx-line rx-line-peer">
      <span class="rx-line-icon" aria-hidden="true">
        <IconArrowIn size={13} />
      </span>
      {from}
      {r?.emoji ? (
        <span class="rx-chip" title={r.meaning || undefined}>
          {r.emoji}
        </span>
      ) : (
        <span class="rx-quiet">took back a reaction</span>
      )}
      {quote && <span class="rx-frag rx-frag-peer">«{quote}»</span>}
      <span class="msg-time">{formatTime(event.ts)}</span>
    </div>
  );
}

/** An agent's post in its room: its name in a color of its own (by its place among the room's
 *  agents, from the project colors), its model muted beside it, then the text and files. */
function RoomPost({
  event,
  agent,
  actions,
}: {
  event: EventOf<'peer.message'>;
  agent: RoomAgent;
  actions: ChatActions;
}) {
  const p = event.payload;
  const color = PROJECT_COLORS[agent.index % PROJECT_COLORS.length].hex;
  const buttons = (
    <MessageButtons tail>
      <CopyButton text={p.text} icon />
    </MessageButtons>
  );
  return (
    <article class="msg-agent room-post">
      <div class="room-post-head">
        <span class="room-post-name" style={{ color }}>
          {agent.name ?? p.from ?? `session ${p.from_session_id.slice(-8)}`}
        </span>
        {agent.model && <span class="room-post-model">{modelName(agent.model)}</span>}
        <span class="room-post-when">{formatTime(event.ts)}</span>
      </div>
      <Markdown class="text" text={p.text} tail={buttons} />
      <Files ids={p.artifact_ids} actions={actions} />
    </article>
  );
}

/** "↗ Reply to X · delivered <time>": the final message that answered a question, with the
 *  turn's attachments and the sends that went with it (T42). */
export function ReplyToBlock({ block, actions }: { block: Extract<Block, { kind: 'reply-to' }>; actions: ChatActions }) {
  const { event, question, usage } = block;
  const at = event.reply_delivered_at;
  const asker = question.payload.from_session_id;
  return (
    <Relay
      rx={reactable(actions, event.seq)}
      dir="out"
      label="Reply to"
      peer={<PeerLink target={asker} label={question.payload.from} actions={actions} />}
      when={at && `delivered ${formatTime(at)}`}
      text={event.payload.text}
    >
      {({ meta }) => (
        <>
          <Markdown class="text" text={event.payload.text} marks={ownMarks(actions, event.seq)} rxText={event.seq} />
          {block.sends.map((s) => (
            <JoinedSend key={s.call.seq} asker={asker} call={s.call} result={s.result} actions={actions} />
          ))}
          {block.files.length > 0 && (
            <div class="relay-files">
              {block.files.map((f) => (
                <AttachmentView
                  key={f.seq}
                  id={f.payload.artifact_id}
                  kind={f.payload.kind}
                  name={f.payload.name}
                  caption={f.payload.caption}
                  seq={f.seq}
                  actions={actions}
                />
              ))}
            </div>
          )}
          {/* The reply's own last line is the time and the usage: the buttons stand at its end. */}
          <div class="meta">
            {/* The time and the usage in one inline box: a long usage wraps after the time,
                not into a flex item of its own under it. */}
            <span>
              {formatTime(event.ts)}
              {usage && (
                <>
                  {' · '}
                  <UsageParts usage={usage} />
                </>
              )}
            </span>
            {meta}
          </div>
        </>
      )}
    </Relay>
  );
}

/** A send to the asker that went with the reply: its text after the separator, its files as
 *  they arrived in the asker. */
function JoinedSend({
  asker,
  call,
  result,
  actions,
}: {
  asker: string;
  call: EventOf<'tool.call'>;
  result?: EventOf<'tool.result'>;
  actions: ChatActions;
}) {
  const args = peerArgs(call.payload.args_preview);
  const msg = usePeerMessage(actions, actions.findSession?.(asker)?.id, sendResult(result)?.message_seq);
  const text = msg?.payload.text || args.text;
  return (
    <>
      <Separator />
      {/* Its own holder, inside the reply's: the reactions to it are on the call. */}
      <Markdown
        class="text"
        text={text}
        marks={ownMarks(actions, call.seq)}
        rxText={call.seq}
        rxHolder={takesReactions(actions, call.seq)}
      />
      {msg ? <Files ids={msg.payload.artifact_ids} seq={call.seq} actions={actions} /> : <FileNames names={args.files} />}
    </>
  );
}

const SEND_STATES: Record<string, string> = {
  queued: 'queued',
  buffered: 'waits for its next turn',
  with_reply: 'goes with the reply',
};

/** "↗ Sent to X · delivered <time>": this session's `hqc_send` / `hqc_ask`. */
export function SentBlock({ block, actions }: { block: Extract<Block, { kind: 'sent' }>; actions: ChatActions }) {
  const { call, result } = block;
  const ask = hqcTool(call.payload.tool) === 'ask';
  const args = peerArgs(call.payload.args_preview);
  const failed = result?.payload.error;
  const send = ask ? undefined : sendResult(result);
  const answer = ask && result && !failed ? askResult(result) : undefined;
  const address = (ask ? answer?.from : send?.to) || args.session;
  const target = address ? actions.findSession?.(address) : undefined;
  const msg = usePeerMessage(actions, target?.id, (answer ?? send)?.message_seq);
  // The delivered message has the whole text; `args_preview` is cut at 4 KB (SPEC §4).
  const text = msg?.payload.text || args.text;
  let when: string | undefined;
  if (msg?.delivered_at) when = `delivered ${formatTime(msg.delivered_at)}`;
  else if (ask && !result) when = 'waiting for a reply';
  else if (send?.delivery) when = SEND_STATES[send.delivery];
  return (
    <Relay
      rx={reactable(actions, call.seq)}
      dir="out"
      label="Sent to"
      peer={<PeerLink target={address} actions={actions} />}
      when={when}
      text={text}
    >
      {({ tail }) => (
        <>
          <Markdown class="text" text={text} tail={tail} marks={ownMarks(actions, call.seq)} rxText={call.seq} />
          {msg ? <Files ids={msg.payload.artifact_ids} seq={call.seq} actions={actions} /> : <FileNames names={args.files} />}
          {/* An ask fails also after its question was delivered (a timeout, a lost turn), so
              its error says no reply came, which is as true of one refused before it left. */}
          {failed && (
            <div class="relay-error">
              {ask ? 'No reply' : 'Not sent'}: {result.payload.error_text || result.payload.result_preview}
            </div>
          )}
        </>
      )}
    </Relay>
  );
}

/** "↙ Reply from X": the result of this session's `hqc_ask`, the sends that went with the reply
 *  after their separators, the files with their copies in this session's folder. */
export function ReplyFromBlock({ block, actions }: { block: Extract<Block, { kind: 'reply-from' }>; actions: ChatActions }) {
  const res = askResult(block.result);
  const [main, ...joined] = splitReply(res.reply);
  const seq = block.result.seq;
  // The reply and the sends that went with it are texts of one event.
  const marks = splitMarks(ownMarks(actions, seq), [{ text: main, md: true }, ...joined.map((text) => ({ text, md: true }))]);
  return (
    <Relay
      rx={reactable(actions, seq)}
      dir="in"
      label="Reply from"
      peer={<PeerLink target={res.from || peerArgs(block.call.payload.args_preview).session} actions={actions} />}
      when={formatTime(block.result.ts)}
      text={[main, ...joined].join('\n\n')}
    >
      {({ tail }) => (
        <>
          <Markdown class="text" text={main} tail={joined.length ? undefined : tail} marks={marks[0]} rxText={seq} />
          {joined.map((t, i) => (
            <Fragment key={i}>
              <Separator />
              <Markdown class="text" text={t} tail={i === joined.length - 1 ? tail : undefined} marks={marks[i + 1]} rxText={seq} />
            </Fragment>
          ))}
          {res.files.length > 0 && (
            <div class="relay-files">
              {res.files.map((f, i) => (
                <ReplyFileView key={i} file={f} seq={seq} actions={actions} />
              ))}
            </div>
          )}
        </>
      )}
    </Relay>
  );
}

function ReplyFileView({ file: f, seq, actions }: { file: ReplyFile; seq?: number; actions: ChatActions }) {
  if (f.artifact_id && !f.error)
    return <AttachmentView id={f.artifact_id} kind={kindOf(f.kind)} name={f.name} caption={f.path} seq={seq} actions={actions} />;
  return (
    <div class="relay-file">
      <span class="mono">{f.name}</span>
      <span class={f.error ? 'relay-error' : 'muted mono'}>{f.error ?? f.path}</span>
    </div>
  );
}
