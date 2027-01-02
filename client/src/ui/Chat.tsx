import type { ComponentChildren } from 'preact';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError, type SecretFields, type SecretGiven, type SessionPatch, type VaultEntry, type WorkerLimits } from '../api';
import type { AppState } from '../app';
import { appArtifacts, formatSize } from '../artifacts';
import { copyText } from '../clipboard';
import { homeScreenApp, saveLink, shareFile } from '../download';
import { HEIC_NAME, dataUrl, heicToJpeg } from '../heic';
import { keyMatches, onMac, withKey, type Key } from '../keys';
import { onBack } from '../nav';
import { PERMISSION_MODES, type AgentOption, type EventOf, type HqcEvent, type ModelProvider, type PermissionMode, type SessionInfo, type SessionState, type SlashCommand, type VoiceInput } from '../proto';
import { sideQuestionOf, type OutgoingFile } from '../session';
import { CANVAS_MAX } from '../sketch';
import { duringText, type Timeline } from '../timeline';
import { holdReload } from '../version';
import { Dictation, STOP_PHRASE_SETTLE_MS, canDictate, cutStopPhrase, findStopPhrase, insertSaid, stopPhraseClosed, type VoiceState } from '../voice';
import { ModelName, isTypedModel, type ModelChoice, modelMenuItems } from './agentSettings';
import { ArtifactViewer, type ViewedArtifact } from './attachments';
import { DrawView } from './DrawView';
import { OpenDiagram } from './Mermaid';
import { LimitBar, Limits } from './limits';
import { ActivityLine, FeedBlocks, activityShown, StreamingMessage, blockSeq, drawingBlock, firstNew, onlyRequests, type ChatActions, type News } from './cards';
import { peerMessages } from './relay';
import { buildFeed, isSlashCommand, type Block } from './feed';
import { useKeptOpen, useNow, useReached, useSubscription } from './hooks';
import { ApproverPicker, type ApproverCandidate } from './ApproverPicker';
import { ContextMenu, type MenuEntry } from './ContextMenu';
import { homeOf, vscodeHref } from './vscode';
import { KeyControl, KeyTabs, useKeyMode } from './secrets';
import {
  IconArchive,
  IconAttach,
  IconMic,
  IconBolt,
  IconCompact,
  IconChevronDown,
  IconCopy,
  IconKey,
  IconBack,
  IconCode,
  IconLock,
  IconMap,
  IconMore,
  IconPanel,
  IconPause,
  IconPlay,
  IconQuote,
  IconRename,
  IconSearch,
  IconSend,
  IconStop,
} from './icons';
import { APPROVER_MINUTES, AUTO_NEEDS_ANTHROPIC, MODE_LABELS, MODE_TEXTS, ROOM_MODE_LABELS, approverConfirm, approverForLabel, approverName, STATE_LABELS, agentsLabel, formatTime, formatTimer, formatTokens, homePath, modeConfirm, modeRuntime, modelName, shownModel, spendLabel } from './labels';
import { LiveCardsBlock, cardActions } from './LiveCard';
import { hasOpenTasks, LiveSubagents } from './LiveSubagents';
import { Loading } from './Loading';
import { CopyButton, PathHome, markdownText } from './Markdown';
import { fileBusy, findQuote, findQuoteAfter, openFold, quoteClick, quoteKey as quoteKeyOf, showQuote, type QuoteClick, type QuoteKeys } from './quotejump';
import { OwnMessages } from './OwnMessages';
import { ReactionPanel } from './ReactionPanel';
import { listenForSwipeQuote } from './swipequote';
import { toEnd } from './scrollend';
import { feedSelectionText, firstSentences, selectedText, useQuoteSelection, withoutQuoteLines, type QuoteSelection } from './selection';
import { OPEN_POPUP, PermissionBlock, SECRET_GIVEN } from './permission';
import { MoveSession } from './ProjectSettings';
import { WaitedRequests } from './requests';
import { SchedulesList } from './Schedules';
import { archivedLabel, atWorkAfterTurn, canPause, pausingAfterTurn, restartableSession, shownSubagents } from './sessions';

const STOPPABLE = new Set(['running', 'waiting', 'queued']);
/** Blocks of the feed rendered on open; scrolling to the top adds `SHOWN` more. */
const SHOWN = 60;
/** How far back from the newest event the header's `usage` is looked for in the older history. */
const USAGE_DEPTH = 1000;
/** How long the user's own scroll counts as still going after its last input, or after the last
 *  scroll event that came while it went: a trackpad's momentum sends wheel events to its end, a
 *  finger's fling and a bounce at an edge move the feed with scroll events only. */
const SCROLL_SETTLE_MS = 400;
/** What came while the owner was away is at most this much, in events and in blocks of the feed, for
 *  the chat to go to the line above it: it loads and draws all of it, and again with each piece of an
 *  answer being written. */
const NEWS_DEPTH = 5000;
const NEWS_BLOCKS = 500;
/** Where an opened block's head, or the line "New", stops below the top of the feed's window. */
const HEAD_GAP = 8;
/** Keys that scroll the feed when the focus is not in a field. */
const SCROLL_KEYS = new Set(['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' ']);
/** Of them, the ones that scroll up (and Shift with the space). */
const UP_KEYS = new Set(['ArrowUp', 'PageUp', 'Home']);
/** WebKit as in Safari, the macOS app and every browser on an iPhone applies the steps of the
 *  user's scroll (a wheel gesture, a finger and its fling) to the position the feed had and
 *  drops one the page set in between; Chromium applies them to the new one. */
const losesScrollInGesture = () => {
  const ua = navigator.userAgent;
  return /AppleWebKit/.test(ua) && !/Chrome\/|Chromium\/|Edg\//.test(ua);
};

/** `focusSeq`: scroll to that event once it is loaded and mark it (a search hit, SPEC §15).
 *  `sessions`: a window 900–1079 px wide, "Sessions" at the left of the header. */
export function Chat({
  app,
  sessionId,
  phone = false,
  focusSeq,
  sessions,
}: {
  app: AppState;
  sessionId: string;
  phone?: boolean;
  focusSeq?: number;
  sessions?: SessionsToggle;
}) {
  const chat = useMemo(() => app.chat(sessionId), [app, sessionId]);
  const [notice, setNotice] = useState<string | null>(null);
  // Downloads in a home-screen web app, one line each by attachment id: loading (no file yet), or
  // loaded when the share sheet could not open (too late after the press, or another file's sheet
  // on screen), whose Save button is then the press that opens it.
  const [saving, setSaving] = useState<{ id: string; name: string; file?: File }[]>([]);
  const putSaving = (s: { id: string; name: string; file?: File }) =>
    setSaving((all) => [...all.filter((x) => x.id !== s.id), s]);
  const dropSaving = (id: string) => setSaving((all) => all.filter((x) => x.id !== id));
  // Such a download lives in the page's memory only, loading or waiting for its Save: a reload
  // for a new client would drop it.
  const downloading = saving.length > 0;
  useEffect(() => (downloading ? holdReload() : undefined), [downloading]);
  const [requestsOnly, setRequestsOnly] = useState(false);
  const [schedules, setSchedules] = useState(false);
  // The map of the owner's messages (SPEC 0.389): not on a phone, nor in the service session,
  // which has none.
  const [mapOpen, toggleMap] = useKeptOpen('hqc.ownMessagesOpen');
  const [moving, setMoving] = useState(false);
  const artifacts = useMemo(() => appArtifacts(app), [app]);
  // The image or Markdown text shown in the viewer over the chat.
  const [viewing, setViewing] = useState<ViewedArtifact | null>(null);
  const openDiagram = useCallback((src: string) => setViewing({ src, name: 'Diagram', kind: 'image' }), []);
  const peerMessage = useMemo(() => peerMessages(app.api), [app]);
  // A new session's window that just became this chat hands over, once, the files attached
  // there and not sent, and whether its input held the caret.
  const [handed] = useState(() => app.takeHandover(sessionId));
  const [files, setFiles] = useState<OutgoingFile[]>(handed?.files ?? []);
  // The attached image being drawn over. The overlay is the chat's: the input goes away on a
  // phone when a permission request comes.
  const [marking, setMarking] = useState<OutgoingFile | null>(null);
  // Files picked and not read yet: a HEIC libheif decodes takes a second or more, and a message
  // sent meanwhile would go without it.
  const [reading, setReading] = useState(0);
  // Attached files are kept nowhere: a reload for a new client would drop them.
  const filesAttached = files.length > 0 || reading > 0;
  useEffect(() => (filesAttached ? holdReload() : undefined), [filesAttached]);
  // The caret goes to the input once, as the chat opens: on a computer, as in the VS Code tab,
  // unless a request waits for an answer; on a phone only from a new session's window whose
  // input still held it (the keyboard would cover the chat; Send there takes it away). An input
  // shown later (after a sheet, a lock) leaves the focus where it is.
  const caret = useRef(!phone || !!handed?.caret);
  const [dragging, setDragging] = useState(false);
  const addFiles = (list: FileList | File[] | null | undefined) => {
    const picked = [...(list ?? [])];
    if (!picked.length) return;
    setReading((n) => n + picked.length);
    // One at a time: each is read into memory, and a HEIC decoded into a JPEG; each shows
    // as soon as it is read.
    void (async () => {
      for (const p of picked) {
        const f = await toOutgoing(p);
        setFiles((cur) => [...cur, f]);
        setReading((n) => n - 1);
      }
    })();
  };
  // The feed shows once the newest page is in (or the copy of it the device keeps), in the first
  // frame for a chat kept in memory or loaded ahead; the older history loads when asked for.
  const [loaded, setLoaded] = useState(chat.loaded);
  // The feed renders from the block that starts at `from.current` (a `seq`): the last `SHOWN`
  // blocks on open, more as the user scrolls up. Set once, so blocks that come in at either
  // end do not shift what is on screen.
  const from = useRef<number | undefined>(undefined);
  const [, grow] = useState(0);
  useEffect(() => {
    setLoaded(chat.loaded);
    from.current = undefined;
    setQuoteJump(null);
    void chat.open().then(() => setLoaded(true));
    return () => chat.close();
  }, [chat]);
  useSubscription((fn) => chat.timeline.onChange(fn), [chat]);
  useSubscription((fn) => app.onChange(fn), [app]);

  const info = app.sessions.get(sessionId);
  const project = info && app.project(info.project_id);
  const state = info?.state ?? 'unknown';
  // The worker's service session (SPEC §10.2): requests and log lines, no input.
  const system = info?.system ?? false;
  const t = chat.timeline;
  // The session's live cards (SPEC 0.313) and what their pages need: the theme of this chat.
  const liveCards = system ? [] : app.cards.of(sessionId);
  const cardHost = cardActions(app, artifacts, project, info);
  // How the feed draws the agent's thinking (SPEC §3 User): the user's setting.
  const thinking = app.thinkingName();
  // The state comes over the socket, late after an answer of this client: the request is
  // closed already, and the agent is not waiting for it.
  const answeredState = state === 'waiting' && t.answeredLocally() && t.openRequests().length === 0 ? 'running' : state;
  // A turn runs, also while it waits for an answer of the user.
  const turnRuns = answeredState === 'running' || answeredState === 'waiting';
  // A room's agents: their chats stay open while the room's is, for the running command each one's
  // activity line names.
  const room = info?.room_mode;
  // A message can be sent for after the turn (Ctrl+Enter); a room's goes to its agents as posts.
  const holdsAfterTurn = !room && app.holdsAfterTurn(info?.worker_id);
  // It has no pills of its own: its mode stands in the meta row after the folder (on a phone,
  // after the state), and its agents' sessions go under the line.
  const members = room ? app.roomMembers(sessionId) : [];
  const memberIds = members.map((m) => m.id).join(' ');
  const memberChats = useMemo(() => (memberIds ? memberIds.split(' ').map((id) => app.chat(id)) : []), [app, memberIds]);
  useEffect(() => {
    for (const c of memberChats) void c.open();
    return () => memberChats.forEach((c) => c.close());
  }, [memberChats]);
  useSubscription((fn) => {
    const offs = memberChats.map((c) => c.timeline.onChange(fn));
    return () => offs.forEach((off) => off());
  }, [memberChats]);

  // The folder of the session, for the header, the requests' "outside the working folder" and the
  // links of `#123`. The hub does not say that a folder changed, so the project's list is read anew
  // for each chat and when the session gets another folder; and it is read when it is not there,
  // never loaded or dropped since (any move into the project drops it).
  const folders = info && !system ? app.workspaces.get(info.project_id) : undefined;
  useEffect(() => {
    if (info && folders) app.loadWorkspaces(info.project_id).catch(() => {});
  }, [app, sessionId, info?.project_id, info?.workspace_id, system]);
  useEffect(() => {
    if (info && !system && !folders) app.loadWorkspaces(info.project_id).catch(() => {});
  }, [app, info?.project_id, system, !folders]);
  // Where the agent works: the folder it moved to (a `cd`, a worktree it entered, SPEC 0.267),
  // else the session's own, a worktree workspace's own path included.
  const path = info && !system ? (info.agent_cwd ?? app.sessionPath(info)) : undefined;
  // The rules of the session's folder (T48).
  const workspace = folders?.find((w) => w.id === info?.workspace_id);
  const rulesHref = workspace && `#/p/${workspace.project_id}/rules/${workspace.id}?session=${encodeURIComponent(sessionId)}`;

  // The runtime's slash commands come with the session object (T27), which the summary does
  // not refresh, and with what the runtime says of each only in the hub's answer about this
  // one session, not in its lists: fetch it when an idle session has no list yet (after its
  // first process) or came from a list.
  const fetchCommands = !system && info !== undefined && info.command_info === undefined && state === 'idle';
  useEffect(() => {
    if (fetchCommands) void app.refreshSession(sessionId);
  }, [app, sessionId, fetchCommands]);
  const worker = app.workerName(info?.worker_id);
  // The usage limits of the session's worker account (SPEC §6), for the bar above the input
  // and the model pill's menu; a Codex session's are its Codex account's.
  const codex = info?.runtime === 'codex';
  const loadLimits = async () => {
    const w = (await app.api.workers()).find((w) => w.id === info?.worker_id);
    return (codex ? w?.codex_limits : w?.limits) ?? undefined;
  };
  // From which share of a window the bar shows: the hub's setting, 70 % from a hub before it and
  // until /api/me is in.
  const limitPercent = app.me?.limit_notice_percent ?? 70;

  // A message taken back (SPEC 0.219) returns to the input: its text after what is typed there
  // (the draft when the input is not shown, under a request's sheet), its files read again from
  // the device when it holds them, else from the hub, and not kept on the device. Sending waits
  // while they are read.
  const putBack = (e: EventOf<'user.message'>) => {
    const text = e.payload.text;
    if (text) {
      if (insertText.current) insertText.current(text);
      else app.setDraft(sessionId, withText(app.draft(sessionId), text));
    }
    const ids = e.payload.artifact_ids;
    if (!ids.length) return;
    setReading((n) => n + ids.length);
    void (async () => {
      let lost = 0;
      for (const id of ids) {
        try {
          const [meta, blob] = await Promise.all([artifacts.meta(id), artifacts.blob(id, false)]);
          const f = await toOutgoing(new File([blob], meta.name, { type: meta.mime }));
          setFiles((cur) => [...cur, f]);
        } catch {
          lost++;
        }
        setReading((n) => n - 1);
      }
      if (lost) setNotice(`${lost} attached file${lost > 1 ? 's' : ''} could not be put back in the input`);
    })();
  };
  const open = t.openRequests();
  const firstApproval = open.find((r) => r.type === 'approval.request');
  const sheetRequest = phone && !requestsOnly ? firstApproval?.payload.request_id : undefined;
  const actions: ChatActions = {
    timeline: t,
    answerDrafts: app,
    thinking,
    // Long answers folded (SPEC 0.392): the device's setting.
    collapse: app.device.foldAnswers ? { newest: newestAnswer(t) } : undefined,
    // Answered here: the Requests list drops it now, as when answered there (`App.closing`).
    approve: async (r, o, m) => {
      if (m) clearNews();
      await chat.approve(r, o, m);
      app.dropRequest({ session_id: sessionId, request_id: r });
    },
    answer: async (r, a, x) => {
      await chat.answer(r, a, x);
      app.dropRequest({ session_id: sessionId, request_id: r });
    },
    // Only where the input is: the hub refuses one of an archived session or one VS Code holds.
    send:
      !system && !info?.archived && state !== 'locked_vscode'
        ? (text) => {
            clearNews();
            chat.send(text);
          }
        : undefined,
    // Not where the hub refuses it: a room, the service session, an archived one, and one VS
    // Code holds.
    reconnectMcp:
      !system && !room && !info?.archived && state !== 'locked_vscode'
        ? (server) => app.api.mcpReconnect(sessionId, server)
        : undefined,
    resend: (op) => {
      clearNews();
      chat.resend(op);
    },
    discard: (op) => chat.discard(op),
    artifacts,
    cardHost,
    workspaceRoot: path,
    repository: workspace?.repository,
    system,
    folder: rulesHref && workspace
      ? {
          path: homePath(workspace.path),
          rulesHref,
          save: async (rules) => {
            await app.api.addWorkspaceRules(workspace.id, rules);
            void app.loadWorkspaces(workspace.project_id).catch(() => {});
          },
        }
      : undefined,
    hotkeyRequest: firstApproval?.payload.request_id,
    sheetRequest,
    findSession: (ref) => app.findSession(ref),
    roomAgent: room
      ? (id) => {
          const i = members.findIndex((m) => m.id === id);
          return i < 0 ? undefined : { index: i, name: members[i].title || undefined, model: members[i].model };
        }
      : undefined,
    peerMessage,
    giveSecret: !system && app.takesSecrets(info?.worker_id)
      ? async (requestId, f) => {
          await app.api.giveSecret(sessionId, f, requestId);
          t.markAnswered(requestId, { request_id: requestId, option_id: SECRET_GIVEN });
          app.dropRequest({ session_id: sessionId, request_id: requestId });
        }
      : undefined,
    sharedSecret: !system ? (secretId) => app.api.sharedSecretValue(sessionId, secretId) : undefined,
    fork: !system && info?.workspace_id && (!info.runtime || info.runtime === 'claude_code')
      ? (e) =>
          void app.forkSession(sessionId, e.event_id, e.payload.text).then(
            (s) => {
              if (s) location.hash = `#/s/${s.id}`;
            },
            (err: Error) => setNotice(`Not forked: ${err.message}`),
          )
      : undefined,
    forking: (eventId) => app.forking(eventId),
    // Quote only where the input is (as `send`, and not under a request's sheet, which takes its place).
    quote:
      !system && !info?.archived && state !== 'locked_vscode' && !sheetRequest
        ? (text) => insertQuote.current?.(text)
        : undefined,
    // Where the input is (as `send`; a room's messages are not queued for an agent of the room's own).
    withdraw:
      !system && !room && !info?.archived && state !== 'locked_vscode'
        ? async (e) => {
            try {
              await chat.withdraw(e);
            } catch (err) {
              // Taken back already (another device, or an earlier try whose answer was lost):
              // its text comes back as on success.
              if (err instanceof ApiError && err.code === 'withdrawn') {
                putBack(e);
                return;
              }
              setNotice(
                err instanceof ApiError && err.code === 'already_taken'
                  ? 'The agent already took this message'
                  : `Not taken back: ${(err as Error).message}`,
              );
              return;
            }
            putBack(e);
          }
        : undefined,
    // Where the input is, as the Quote button over it; not in a room, whose agents the owner's
    // messages go to as posts of the room, which a reaction to one agent's text is not.
    react:
      !system && !room && !info?.archived && state !== 'locked_vscode' && !sheetRequest
        ? (r) => chat.send(`${withQuote('', r.quote)}${r.emoji} — ${r.meaning}`, [], r)
        : undefined,
    reactionJump: (r) => {
      const full = quoteKeyOf(r.quote);
      if (full) setQuoteJump({ seq: r.seq, quote: { full, piece: { at: r.at, len: r.len }, file: r.artifact_id } });
    },
    fileReady: () => {
      if (opening.current && !loads(opening.current)) {
        if (stick.current && scroller.current) follow(scroller.current);
        opening.current = undefined;
      }
      if (awaitsFile.current) grow((n) => n + 1);
    },
    turnRuns,
    // Only while a turn runs: with none there is nothing to take the message into.
    sendNow:
      !system && !room && !info?.archived && state !== 'locked_vscode' && answeredState === 'running'
        ? async (e) => {
            try {
              if (!(await chat.sendNow(e.event_id))) setNotice('Not sent now: the agent took it already, or it goes next');
            } catch (err) {
              setNotice(
                err instanceof ApiError && err.code === 'not_now'
                  ? 'The agent cannot take this message into its turn now'
                  : `Not sent now: ${(err as Error).message}`,
              );
            }
          }
        : undefined,
    // As the composer's list: not in the service session, which has no composer.
    quickMessages: project && !system
      ? {
          has: (text) => app.quickMessages(project).includes(text),
          add: (text) => app.addQuickMessage(project.id, text).catch((err: Error) => setNotice(`Not added to quick messages: ${err.message}`)),
        }
      : undefined,
    // Where the header has the model pill (SPEC 0.168; a room has none), and not while VS Code
    // holds the session: its message cannot be sent again from here.
    modelSwitch:
      !system && !room && info && !info.archived && state !== 'locked_vscode'
        ? {
            model: info.model,
            provider: info.provider?.id,
            providers: app.providersFor(info.worker_id),
            models: app.me?.models ?? [],
            to: (c) => setAgent(agentPatch(info, c)),
          }
        : undefined,
    openArtifact: (id, download) => {
      if (download && homeScreenApp()) {
        // A Download is not kept on the device (SPEC §12). While it loads, a line says so: the
        // press shows nothing else until the share sheet.
        const meta = artifacts.meta(id);
        meta.then((m) => putSaving({ id, name: m.name }), () => undefined);
        Promise.all([meta, artifacts.blob(id, false)])
          .then(async ([m, blob]) => {
            const file = new File([blob], m.name, { type: m.mime || blob.type });
            if ((await shareFile(file)) === 'late') putSaving({ id, name: m.name, file });
            else dropSaving(id);
          })
          .catch((e: Error) => {
            dropSaving(id);
            setNotice(`Attachment unavailable: ${e.message}`);
          });
        return;
      }
      if (download) {
        // Saved from this page: a window opened for it would stay blank.
        artifacts
          .downloadUrl(id)
          .then((url) => saveLink(url))
          .catch((e: Error) => setNotice(`Attachment unavailable: ${e.message}`));
        return;
      }
      // Open the window synchronously, or mobile browsers block it as a popup.
      const w = window.open('about:blank', '_blank');
      artifacts
        .url(id)
        .then((url) => (w ? (w.location.href = url) : window.open(url, '_blank')))
        .catch((e: Error) => {
          w?.close();
          setNotice(`Attachment unavailable: ${e.message}`);
        });
    },
    viewArtifact: setViewing,
  };

  // A diagram is no artifact: its Download saves the SVG its `data:` URL holds.
  const downloadDiagram = (src: string) => {
    const name = 'diagram.svg';
    if (!homeScreenApp()) return saveLink(src, name);
    const file = new File([decodeURIComponent(src.slice(src.indexOf(',') + 1))], name, { type: 'image/svg+xml' });
    shareFile(file)
      .then((shared) => (shared === 'late' ? putSaving({ id: src, name, file }) : dropSaving(src)))
      .catch((e: Error) => setNotice(`Diagram not saved: ${e.message}`));
  };

  const act = (fn: () => Promise<void>, failed: string) =>
    fn().catch((e: Error) => setNotice(`${failed}: ${e.message}`));

  const showRetry = !system && (state === 'error' || t.hasFailedDelivery());
  const feedItems = () => (requestsOnly ? onlyRequests(t.items()) : t.items());
  // The feed is rebuilt only when what it is built from changed (`Timeline.revision`, which the
  // answer's text and the live lists do not move): a render caused by a summary, a request list
  // or the text being written leaves it as it was. `blocks` below is spliced, so it is a copy of
  // the memoized array.
  const built = useMemo(() => {
    const items = loaded ? feedItems() : [];
    return { items, blocks: buildFeed(items, t, thinking) };
  }, [t, t.revision, loaded, requestsOnly, thinking]);
  const items = built.items;
  // What ArrowUp in the empty field brings back: what the owner typed in this session, newest first.
  const recall = useMemo(() => ownMessages(t), [t, t.revision]);
  const blocks = [...built.blocks];
  // While the agent's text is being written, the inputs that came meanwhile and the messages
  // not stored yet stand under it (SPEC §6), and so does the thinking being written.
  const under = t.streaming ? blocks.splice(underText(blocks, t)) : [];
  const locked = state === 'locked_vscode';
  // SPEC §9.3: read-only while VS Code has it. Open there right now (`held_by`): it has to be
  // closed there first, the hub refuses takeover (`409 vscode_open`). Written from there
  // recently but not held (or a worker without the registry): "Take over here", which the hub
  // may refuse until 30 s of silence (`409 vscode_active`).
  const held = locked && info?.held_by !== undefined;
  // Where it is open, said once: in the header's pill.
  const holder = info?.held_by && info.held_by.entrypoint !== 'claude-vscode' ? 'Claude Code' : 'VS Code';
  const takeover = () =>
    app.api.takeover(sessionId).then(
      () => {
        setNotice(null);
        return app.reloadSessions();
      },
      (e: unknown) => {
        if (e instanceof ApiError && e.code === 'vscode_open') {
          setNotice(e.message);
          return app.reloadSessions();
        }
        setNotice(
          e instanceof ApiError && e.code === 'vscode_active'
            ? 'VS Code is still writing to this session; you can take it over after 30 s of quiet.'
            : `Not taken over: ${(e as Error).message}`,
        );
      },
    );
  const scroller = useRef<HTMLDivElement>(null);
  // The block above the feed that keeps its end at the window's end (`toEnd`).
  const trim = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  // The jumps to an event (the effect that makes them is below), and the ones made.
  const [quoteJump, setQuoteJump] = useState<{ seq: number; quote?: QuoteKeys } | null>(null);
  const focusJump = useMemo(() => (focusSeq === undefined ? undefined : { seq: focusSeq, quote: undefined }), [focusSeq]);
  const jumped = useRef(new WeakSet<object>());
  const nextJump = () => [quoteJump, focusJump].find((j) => j && !jumped.current.has(j));
  // The line "New" stands above the first thing that came while the owner was away (`news`): while
  // the chat was closed, the page hidden or the connection down. They had read up to what this
  // chat has shown them as it came (`seenTo`), or further on another device (the hub's
  // `last_read_seq`). `absent`: something may have come without them since `seenTo` moved.
  const seenTo = useRef(0);
  const absent = useRef(true);
  const news = useRef<News | undefined>(undefined);
  // The chat stands at the line, which is at the top of the window, until the owner scrolls: the
  // images and the older blocks that come in above it move it down, and WebKit has no scroll
  // anchoring to take that back. Where there is less after the line than the window holds, the feed
  // is at its bottom with the line lower. `placed`: the scroll position, the scroll range and the
  // window's height the chat left the feed with; none yet while the line's place loads.
  const atLine = useRef<{ placed?: { top: number; range: number; height: number } } | undefined>(undefined);
  /** Puts the line above what came after the owner's last read event, if something did while they
   *  were away; whether it did. The cursor moves only after it, and not while the chat catches up,
   *  so each part of a long backfill finds the line where the first one put it. */
  const takeNews = (feed: () => Block[]): boolean => {
    const hidden = document.visibilityState !== 'visible';
    if (hidden || !chat.live) absent.current = true;
    // What was read on another device meanwhile is not new here: not before the hub has said it.
    if (hidden || !absent.current || !app.upToDate || chat.rechecking) return false;
    const after = Math.max(seenTo.current, app.sessions.get(sessionId)?.last_read_seq ?? 0);
    // A chat never read has no line: all of it is new.
    if (!after || t.lastSeq <= after || news.current?.after === after) return false;
    const next = { after, upTo: Infinity };
    // What is not loaded yet may have something to show.
    if (t.olderFrom <= after && firstNew(feed(), next, t) === undefined) return false;
    news.current = next;
    // The place stays in a feed scrolled up, and a jump to an event goes before the line.
    atLine.current = stick.current && !nextJump() && t.lastSeq - after <= NEWS_DEPTH ? {} : undefined;
    return true;
  };
  const clearNews = () => {
    news.current = undefined;
    atLine.current = undefined;
  };
  // What the feed says, the text being written included, when the owner was back (`metWith`): once
  // it says more, something came live.
  const saying = () => `${t.lastSeq} ${t.streaming.length} ${t.thinking?.payload.text.length ?? 0}`;
  const metWith = useRef('');
  // The read cursor: what comes while the page is visible counts as read, and so does what came
  // before, once the chat has caught up. `back`: the page is shown again.
  const see = useRef((_back?: boolean) => {});
  see.current = (back) => {
    // What came may not be all in, nor what was read on another device: the line and the cursor wait.
    if (back && document.visibilityState === 'visible') chat.recheck();
    // Built anew: what came last is in the timeline before it is rendered.
    if (takeNews(() => buildFeed(feedItems(), t, thinking))) grow((n) => n + 1);
    if (document.visibilityState !== 'visible') {
      // A feed at its bottom follows it while hidden, past the line too: what comes now gets a line
      // of its own.
      if (stick.current && atLine.current?.placed) atLine.current = undefined;
      return;
    }
    if (!chat.live) return;
    if (absent.current) {
      absent.current = false;
      if (news.current?.upTo === Infinity) news.current.upTo = t.lastSeq;
      metWith.current = saying();
    }
    seenTo.current = t.lastSeq;
    chat.markRead();
    app.markRead(sessionId, t.lastSeq);
  };
  useEffect(() => see.current(), [chat, t.lastSeq]);
  useEffect(() => {
    const look = () => see.current(true);
    chat.onCaughtUp = () => {
      // The whole of it may have come since the last render.
      absent.current = true;
      see.current();
    };
    document.addEventListener('visibilitychange', look);
    return () => {
      chat.onCaughtUp = undefined;
      document.removeEventListener('visibilitychange', look);
    };
  }, [chat]);
  takeNews(() => built.blocks);
  // Drawn once the history is loaded down to it: above the oldest block loaded it would be false.
  const lineAt = news.current && t.olderFrom <= news.current.after ? firstNew(built.blocks, news.current, t, sheetRequest) : undefined;
  const newFrom = lineAt === undefined ? undefined : built.blocks[lineAt];
  if (lineAt !== undefined && built.blocks.length - lineAt > NEWS_BLOCKS) atLine.current = undefined;
  // One taken from the device's copy, which was dropped since for a hub far ahead of it, is older than
  // all that is loaded: the whole feed would be drawn from it.
  if (from.current && from.current < t.olderFrom) from.current = undefined;
  if (from.current === undefined && blocks.length) from.current = blockSeq(blocks[Math.max(0, blocks.length - SHOWN)]) ?? 0;
  // A chat that goes to its line draws it, and above it what a scroll to the top would add.
  if (atLine.current && lineAt !== undefined && lineAt < firstShown(blocks, from.current ?? 0))
    from.current = blockSeq(blocks[Math.max(0, lineAt - SHOWN)]) ?? blockSeq(blocks[lineAt]);
  const start = firstShown(blocks, from.current ?? 0);
  // The button to the bottom: shown while the feed does not follow its bottom (a scroll up or a
  // jump to an event let go of it) and the bottom is more than two screens down; a press goes to
  // the bottom and follows it again. Its state is the button's own (ToBottom): shown or hidden, it
  // does not render the chat again, whose feed with 500 blocks drawn took WebKit 0.2–0.3 s.
  const setAway = useRef<(away: boolean) => void>(() => {});
  const awayNow = () => {
    const el = scroller.current;
    return !!el && !stick.current && el.scrollHeight - el.scrollTop - el.clientHeight > 2 * el.clientHeight;
  };
  // The last scroll position: only a move up lets go of the bottom. A scroll event can come
  // after the feed grew (an image loaded) and before it is followed: far from the bottom then,
  // but the user did not leave it.
  const lastTop = useRef(0);
  // The feed's scroll range (`scrollHeight - clientHeight`) at that position: a move up that is
  // not the user's own scroll counts only if the range stayed. A feed that got shorter (the
  // names of images giving way to the images not loaded yet) moves the position up by itself,
  // and WebKit delivers that scroll after the images loaded and the feed grew again, far from
  // the bottom.
  const lastRange = useRef(0);
  // The user's own scroll: a wheel or trackpad, a finger on the feed (`touching`) or a pointer
  // pressed on the feed's own element, its scrollbar (`barHeld`), while they are down, a key,
  // and the momentum and bounce after them, for as long as scroll events follow within
  // SCROLL_SETTLE_MS. A move up in it lets go of the bottom whatever the range did when the
  // user scrolls up (`upward`, the direction of its last input): an answer being written grows the
  // feed under it. A scroll down keeps the range rule, so a move the browser makes as images load
  // does not let go of the bottom under it.
  const userAt = useRef(-Infinity);
  const touching = useRef(false);
  const barHeld = useRef<number | undefined>(undefined);
  const upward = useRef(false);
  const userScrolling = () =>
    touching.current || barHeld.current !== undefined || performance.now() - userAt.current < SCROLL_SETTLE_MS;
  // While it goes on, the chat does not follow the bottom: Chromium drops the rest of a smooth
  // wheel scroll the page set a position in, so an answer being written took each scroll up back
  // down before its scroll event came. In WebKit the chat sets no position at all (a press of the
  // button to the bottom, `toBottom`, and of a block's head, `follow`, aside): WebKit
  // applies the scroll's next step to the position it had, so a position set in between is lost.
  // The older blocks rendered above a feed scrolled near its top then landed with their height
  // lost, thousands of pixels above where the user was. What the scroll held up (`more`; a
  // render or resize that would have followed the bottom, `heldBack`) is done once it settles,
  // on the render the settle asks for.
  const holding = () => losesScrollInGesture() && userScrolling();
  const more = useRef(false);
  const heldBack = useRef(false);
  // The scroll to the top asked for an older page that has not been shown yet: its blocks show as
  // `showMore`'s do once it is in, if the feed is still near its top.
  const asked = useRef(false);
  const settle = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  /** `goesUp`: the input's direction; a scroll event without an input keeps the last one. */
  const userScrolled = (goesUp?: boolean) => {
    if (goesUp !== undefined) {
      upward.current = goesUp;
      atLine.current = undefined;
    }
    // An input up is a scroll of its own, not the rest of the one the button to the bottom was
    // pressed in (a touch that only stops a fling gives no direction).
    if (goesUp) goingDown.current = false;
    userAt.current = performance.now();
    clearTimeout(settle.current);
    // The timer is the end of the scroll (a later input or scroll event would have reset it),
    // even if it fires a fraction of a millisecond before `performance.now()` says so.
    settle.current = setTimeout(() => {
      // Still down: the release starts the timer again.
      if (touching.current || barHeld.current !== undefined) return;
      userAt.current = -Infinity;
      // The next scroll gives its own direction with its first input.
      upward.current = false;
      // The button to the bottom was pressed in this scroll and no input up came after it: the
      // scroll may have dropped the position the press set; set it again, with no render.
      const el = scroller.current;
      if (goingDown.current && stick.current && el) toEnd(el, trim.current);
      goingDown.current = false;
      // A render with nothing held would pull a feed scrolled a little up, still counted at
      // its bottom, back down.
      if (!heldBack.current && !more.current) return;
      heldBack.current = false;
      grow((n) => n + 1);
    }, SCROLL_SETTLE_MS);
  };
  // The button to the bottom pressed while the user's scroll still goes on (a fling coasting
  // under it): the rest of that scroll does not let go of the bottom, and the feed goes there
  // again once it settles. It goes there at once too, in WebKit as well: on an iPhone the position
  // set stops a fling coasting under the button (held back to the fling's end, a press took 3 s),
  // and only a gesture still going that drops it (a trackpad's, 0.136) needs the second jump.
  const goingDown = useRef(false);
  const toBottom = () => {
    const el = scroller.current;
    if (!el) return;
    stick.current = true;
    atLine.current = undefined;
    setAway.current(false);
    if (userScrolling()) goingDown.current = true;
    toEnd(el, trim.current);
  };
  // A block opened while the feed follows its bottom (a thinking, a group of calls or one call, a
  // subagent's card, the fold of a line, a request's details, a diagram or its source) keeps its
  // head on screen: where following the bottom would take the head above the top of the window, to
  // the end of what it opened, the feed stops with the head at the top and lets go of the bottom.
  // `opening` is the pressed head, for the first time the feed would follow its bottom after the
  // press, in the frame that lays the opened block out; a file's card has its height only once its
  // text has come, so its head is kept until then (`fileReady`).
  const opening = useRef<Element | undefined>(undefined);
  const loads = (head: Element) => head.closest('[data-file]')?.getAttribute('aria-busy') === 'true';
  const pressOpens = (e: MouseEvent) => {
    if (!stick.current) return;
    const target = e.target as Element;
    // A folded answer (SPEC 0.392) opens on a tap on its text or on "Show more" below it: the head
    // kept is the answer's start, not what was pressed.
    const answer = target.closest?.('.msg-agent.is-folded');
    const link = target.closest?.('button, a, summary');
    if (answer && (!link || link.classList.contains('msg-more'))) {
      if (!link && !target.closest('.text')) return;
      return keepHead(answer);
    }
    // A button in a summary (a message's own buttons) neither folds nor unfolds it.
    const head = link;
    if (!head) return;
    const opens =
      head.tagName === 'SUMMARY'
        ? (head.parentElement as HTMLDetailsElement | null)?.open === false
        : // A diagram and its source: either may be the taller one.
          head.getAttribute('aria-expanded') === 'false' || head.classList.contains('md-diagram-switch');
    if (opens) keepHead(head);
  };
  const keepHead = (head: Element) => {
    opening.current = head;
    atLine.current = undefined;
    // A block that did not grow leaves nothing to follow: the press is forgotten after that frame.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (opening.current && !loads(opening.current)) opening.current = undefined;
      }),
    );
  };
  /** Follows the bottom of a feed that holds it, leaves it for the user's scroll to settle, or,
   *  where a block a press opened would leave the top, stops with its head at the top. */
  const follow = (el: HTMLDivElement) => {
    const head = opening.current;
    if (head && !loads(head)) opening.current = undefined;
    if (head?.isConnected) {
      const top = head.getBoundingClientRect().top - el.getBoundingClientRect().top;
      // Following the bottom moves everything up by what is below the window. The press sets the
      // position even in the user's scroll (`holding`): a tap counts as one, but ends it.
      if (top - (el.scrollHeight - el.clientHeight - el.scrollTop) < HEAD_GAP) {
        el.scrollTop += Math.max(0, top - HEAD_GAP);
        stick.current = false;
        setAway.current(awayNow());
        return;
      }
    }
    if (userScrolling()) heldBack.current = true;
    else toEnd(el, trim.current);
  };
  /** Keeps the line "New" at the top of the window, or a feed with little after the line at its
   *  bottom, while the chat stands there (`atLine`); whether it does. */
  const toLine = (el: HTMLDivElement): boolean => {
    const line = atLine.current && el.querySelector('.feed-new');
    if (!atLine.current || !line) return false;
    if (userScrolling()) {
      heldBack.current = true;
      return true;
    }
    const was = atLine.current.placed;
    // At the bottom the images still loading after the line may take it past the window, and the
    // line then stays at the top; what comes live, and the keyboard or the composer growing over the
    // feed, are followed as in any feed at its bottom.
    if (was && stick.current && !absent.current && (saying() !== metWith.current || el.clientHeight !== was.height)) {
      atLine.current = undefined;
      return false;
    }
    const over = line.getBoundingClientRect().top - el.getBoundingClientRect().top - HEAD_GAP;
    // Less than a pixel is the browser's rounding of the scroll position.
    stick.current = over > el.scrollHeight - el.clientHeight - el.scrollTop - 1;
    if (stick.current) toEnd(el, trim.current);
    else {
      if (Math.abs(over) >= 1) el.scrollTop += over;
      // The line near the top of what is drawn asks for more above it as a scroll there does: at
      // the very top no scroll event would.
      if (el.scrollTop < 400) asked.current = true;
    }
    setAway.current(awayNow());
    atLine.current.placed = { top: el.scrollTop, range: el.scrollHeight - el.clientHeight, height: el.clientHeight };
    return true;
  };
  /** Puts a feed that changed where it stands: at the line, or at the bottom it follows. */
  const stand = (el: HTMLDivElement) => {
    if (!toLine(el) && stick.current) follow(el);
  };
  // Blocks added above keep what is on screen in place: the distance to the bottom stays.
  const keep = useRef<number | undefined>(undefined);
  const showMore = (seq: number | undefined) => {
    const el = scroller.current;
    if (!el || seq === undefined) return;
    keep.current = el.scrollHeight - el.scrollTop;
    from.current = seq;
    grow((n) => n + 1);
  };
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    // Set by a `showMore` of this same task, before any input could come in between.
    if (keep.current !== undefined) {
      el.scrollTop = el.scrollHeight - keep.current;
      keep.current = undefined;
    }
    if (holding()) {
      heldBack.current = true;
      return;
    }
    stand(el);
    const wanted = more.current;
    more.current = false;
    // A feed shorter than its window cannot be scrolled to the top, so the scroll below never
    // asks for the older blocks: render them, and load the older history behind them, until it
    // fills the window or none is left.
    if (start > 0 && (el.scrollHeight <= el.clientHeight || ((wanted || asked.current) && el.scrollTop < 400))) {
      showMore(blockSeq(blocks[Math.max(0, start - SHOWN)]));
    } else if (loaded && start === 0 && t.olderFrom > 0 && el.scrollHeight <= el.clientHeight) {
      // `loaded`: the newest page is in the timeline a render before it is drawn, and the feed,
      // still empty then, is no shorter than its window.
      void chat.loadOlder(undefined, true);
    }
    // The page the scroll to the top asked for may add no block (its events all joined the top
    // group of calls, so `start` stays 0); the user then sits at the top with no further scroll
    // event to ask again: ask for the next page.
    if (asked.current && start === 0 && !chat.loadingOlder && t.olderFrom > 0 && el.scrollTop < 400) {
      void chat.loadOlder(undefined, true);
    } else if (start > 0 || !chat.loadingOlder) asked.current = false;
  });
  // Behind the newest page, the header's cost and model come from a `usage` event and the cards
  // of the session's open requests from their events: older pages load, one after another, until
  // they are in. A turn ends with a `usage`, so it is looked for only `USAGE_DEPTH` events back
  // (a session with none, as a worker's service session, would load its whole history).
  const needsUsage =
    loaded &&
    t.olderFrom > 0 &&
    !system &&
    !room &&
    t.olderFrom > t.lastSeq - USAGE_DEPTH &&
    !t.events().some((e) => e.type === 'usage');
  // Whatever its kind (`publish`, `move`, `worker_approval`…), the request's own event stands
  // in the session, and its card comes from there: the pages go down to the oldest of them.
  const neededSeqs = loaded
    ? app.requests
        .filter((r) => r.session_id === sessionId && (r.event.seq ?? 0) < t.olderFrom)
        .map((r) => r.event.seq ?? 0)
    : [];
  // A chat that goes to the line "New" needs all that came after the last read event.
  if (atLine.current && news.current && news.current.after < t.olderFrom) neededSeqs.push(news.current.after);
  const downTo = neededSeqs.length ? Math.min(...neededSeqs) : undefined;
  useEffect(() => {
    // The page that was missing may have landed since the render.
    if ((needsUsage || downTo !== undefined) && t.olderFrom > 0) void chat.loadOlder(downTo, true);
  });
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => userScrolled(e.deltaY ? e.deltaY < 0 : undefined);
    // A finger: its touch events, not its pointer events, as a browser cancels the pointer once
    // the touch turns into a scroll. The end is taken on the window, where it comes wherever the
    // finger was lifted; one that went to a node removed meanwhile is made up by the next touch.
    let fingerY: number | undefined;
    const touchStart = (e: TouchEvent) => {
      touching.current = true;
      fingerY = e.touches[0]?.clientY;
      userScrolled();
    };
    // The finger moving down scrolls the feed up.
    const touchMove = (e: TouchEvent) => {
      const y = e.touches[0]?.clientY;
      if (y !== undefined && fingerY !== undefined && y !== fingerY) userScrolled(y > fingerY);
      fingerY = y;
    };
    const touchEnd = (e: TouchEvent) => {
      if (!touching.current || e.touches.length) return;
      touching.current = false;
      userScrolled();
    };
    // The main button pressed on the feed's own element: its scrollbar (and its padding and the
    // margins beside the column, which scroll nothing). Its direction is not known: taken as up.
    const pointerDown = (e: PointerEvent) => {
      if (e.target !== el || e.pointerType === 'touch' || e.button !== 0 || e.ctrlKey) return;
      barHeld.current = e.pointerId;
      userScrolled(true);
    };
    const pointerUp = (e: PointerEvent) => {
      if (e.pointerId !== barHeld.current) return;
      barHeld.current = undefined;
      userScrolled();
    };
    const key = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (!SCROLL_KEYS.has(e.key) || t?.closest('input, textarea, select, [contenteditable]')) return;
      userScrolled(UP_KEYS.has(e.key) || (e.key === ' ' && e.shiftKey));
    };
    // Passive: a wheel or touch listener that may cancel would take the scroll off the
    // browser's scrolling thread.
    el.addEventListener('wheel', wheel, { passive: true });
    el.addEventListener('touchstart', touchStart, { passive: true });
    el.addEventListener('touchmove', touchMove, { passive: true });
    window.addEventListener('touchend', touchEnd, true);
    window.addEventListener('touchcancel', touchEnd, true);
    el.addEventListener('pointerdown', pointerDown);
    window.addEventListener('pointerup', pointerUp);
    window.addEventListener('pointercancel', pointerUp);
    window.addEventListener('keydown', key);
    return () => {
      clearTimeout(settle.current);
      el.removeEventListener('wheel', wheel);
      el.removeEventListener('touchstart', touchStart);
      el.removeEventListener('touchmove', touchMove);
      window.removeEventListener('touchend', touchEnd, true);
      window.removeEventListener('touchcancel', touchEnd, true);
      el.removeEventListener('pointerdown', pointerDown);
      window.removeEventListener('pointerup', pointerUp);
      window.removeEventListener('pointercancel', pointerUp);
      window.removeEventListener('keydown', key);
    };
  }, []);
  // Images and code blocks grow after the render, and the window over the feed shrinks when
  // the composer grows with its text or the keyboard opens: stay at the bottom while stuck to it.
  const feed = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = scroller.current;
    if (!el || !feed.current || typeof ResizeObserver === 'undefined') return;
    const o = new ResizeObserver(() => {
      // Grown while scrolled up, the feed may put its bottom past two screens: the button shows.
      setAway.current(awayNow());
      stand(el);
    });
    o.observe(feed.current);
    o.observe(el);
    return () => o.disconnect();
  }, []);
  // A message swiped to the left is quoted (swipequote.ts); `actions` is new on every render, the
  // listener reads the latest.
  const swiped = useRef((_seq: number) => {});
  swiped.current = (seq) => {
    const e = t.events().find((x) => x.seq === seq);
    const q = e && messageQuote(e);
    if (q && actions.quote) actions.quote(q);
  };
  useEffect(() => (feed.current ? listenForSwipeQuote(feed.current, (seq) => swiped.current(seq)) : undefined), []);
  // The Quote button over the composer takes the text selected in the feed or in a subagent's history (selection.ts).
  const section = useRef<HTMLElement>(null);
  const quoteSelection = useQuoteSelection(section, !!actions.quote);
  const pressed = useRef<Range | null>(null);
  // A press while the history down to the line "New" loads: the chat stays where it is then.
  const pressedSomething = () => {
    if (!atLine.current?.placed) atLine.current = undefined;
  };
  // A right click on selected text (a computer's; a phone has its own menu for it): Quote, Copy
  // and Search in one place.
  const [selectionMenu, setSelectionMenu] = useState<{ x: number; y: number; text: string } | null>(null);
  // The keys of the same for a selection that starts in the feed or in a subagent's history: the
  // quote key quotes it where there is an input, the search key searches it. Without such a
  // selection the key is the browser's. `actions` is new on every render: the press reads the
  // latest Quote.
  const quoteNow = useRef(actions.quote);
  quoteNow.current = actions.quote;
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented) return;
      const quote = keyMatches(app.keyFor('quote'), e) ? quoteNow.current : undefined;
      if (!quote && !keyMatches(app.keyFor('search'), e)) return;
      const text = feedSelectionText(section.current);
      if (!text) return;
      e.preventDefault();
      // A held key repeats: one search tab, not one per repeat.
      if (e.repeat) return;
      // As a pick in it: the menu of the selection goes (else it stays over a quoted selection
      // and its arrow keys take the focus from the input).
      setSelectionMenu(null);
      if (quote) {
        quote(text);
        document.getSelection()?.removeAllRanges();
      } else window.open(app.webSearch.url(text), '_blank', 'noopener');
    };
    addEventListener('keydown', key);
    return () => removeEventListener('keydown', key);
  }, [app]);
  const insertQuote = useRef<((text: string) => void) | null>(null);
  const insertText = useRef<((text: string) => void) | null>(null);
  // The jump waits for the file it goes into (`fileReady`).
  const awaitsFile = useRef(false);
  // The jump to an event: a search hit (`focusSeq`, SPEC §15) or the source of a quote the owner
  // clicked (`quoteJump`, SPEC §6), or a message picked in the map of the owner's (`quoteJump`
  // without a `quote`). The event is there once `lastSeq` reaches it and the older
  // history (`olderFrom`) is loaded down to it. The block that holds it is the one that draws it
  // (`drawingBlock`: an event may be drawn inside another's block), else the last one that
  // starts at or before it (a hidden event's neighbour; an answer may stand above an earlier
  // input, SPEC §6); the feed renders from there if it did not. A
  // jump is done once, by its identity: a new click on the same quote jumps again.
  useLayoutEffect(() => {
    awaitsFile.current = false;
    const el = scroller.current;
    const jump = nextJump();
    if (!el || !jump || t.lastSeq < jump.seq) return;
    if (t.olderFrom > jump.seq) {
      void chat.loadOlder(jump.seq, true);
      return;
    }
    // The page may be in the timeline before the feed is drawn from it: nothing to look for yet.
    if (!loaded || !blocks.length) return;
    // The block that draws the event, else the last that starts at or before it.
    const event = t.events().find((e) => e.seq === jump.seq);
    let at = drawingBlock(blocks, jump.seq, event?.type === 'side.answer' ? event.payload.question : undefined);
    if (at === undefined) {
      at = 0;
      blocks.forEach((b, i) => {
        if ((blockSeq(b) ?? Infinity) <= jump.seq) at = i;
      });
    }
    // A block with no `seq` (or none at all) has nothing to scroll to: the jump is done.
    const seq = blocks[at] && blockSeq(blocks[at]);
    if (seq === undefined) {
      jumped.current.add(jump);
      return;
    }
    // Before the first block shown: the feed renders from it, and the effect runs again.
    if (at < start) {
      from.current = seq;
      grow((n) => n + 1);
      return;
    }
    // Done once the block is looked for, found or not: no render comes round again for it.
    jumped.current.add(jump);
    const target = el.querySelector<HTMLElement>(`.feed-block[data-seq="${seq}"]`);
    if (!target) return;
    stick.current = false;
    atLine.current = undefined;
    // A quote in a folded answer: opened, the effect runs again for the jump.
    const more = jump.quote && target.querySelector<HTMLElement>('.msg-more[aria-expanded="false"]');
    if (more) {
      more.click();
      jumped.current.delete(jump);
      grow((n) => n + 1);
      return;
    }
    // The quoted text itself when it is in the DOM; else the block, as a search hit.
    if (jump.quote && showQuote(target, el, jump.quote, jump.seq)) return;
    // A piece in a closed run of calls, end card or file's card: opened, the effect runs again
    // for the jump.
    const file = jump.quote?.file;
    if ((jump.quote?.piece || file !== undefined) && openFold(target, file)) {
      jumped.current.delete(jump);
      grow((n) => n + 1);
      return;
    }
    if (file !== undefined && fileBusy(target, file)) {
      jumped.current.delete(jump);
      awaitsFile.current = true;
      return;
    }
    el.querySelector('.feed-block.is-found')?.classList.remove('is-found');
    target.classList.add('is-found');
    target.scrollIntoView?.({ block: 'center' });
  });
  // A click on a quote: its source is looked for in the loaded events before the quote and their
  // Markdown files, then in each older page as it comes in (each event once), then after the
  // quote; one search at a time.
  const quoting = useRef(false);
  const live = useRef<typeof chat | null>(null);
  useEffect(() => {
    live.current = chat;
    return () => {
      live.current = null;
    };
  }, [chat]);
  const followQuote = async ({ keys, before }: QuoteClick) => {
    if (quoting.current) return;
    quoting.current = true;
    try {
      let upTo = before;
      for (;;) {
        // Where the events of this pass start: an older page may come in while their files load.
        const olderFrom = t.olderFrom;
        const found = await findQuote(t.events(), t, keys, artifacts, upTo);
        if (live.current !== chat) return;
        if (found) return setQuoteJump({ seq: found.seq, quote: { ...keys, file: found.file } });
        if (olderFrom <= 0) break;
        // The next pass reads only what came in since this one began.
        upTo = olderFrom;
        // With `downTo` the older history comes in pages of 1000 events, not 200: one page here.
        if (t.olderFrom >= olderFrom) await chat.loadOlder(olderFrom - 1);
        if (live.current !== chat) return;
        if (t.olderFrom >= olderFrom) return setNotice('Older history did not load');
      }
      // A quote taken from an answer still being written: its message is stored once it is done,
      // after the message that quotes it.
      const after = before === undefined ? undefined : findQuoteAfter(t.events(), t, keys, before);
      if (after !== undefined) return setQuoteJump({ seq: after, quote: keys });
      setNotice('The quoted text is not in this chat');
    } finally {
      quoting.current = false;
    }
  };

  // A click in the map of the owner's messages: the jump above does it, once the history is loaded
  // down to the message. A click after an older page failed asks for it again; a later pick (or a
  // quote's jump) takes the place of one still loading.
  const wantedJump = useRef(quoteJump);
  wantedJump.current = quoteJump;
  const goToOwn = async (seq: number) => {
    const jump = { seq };
    wantedJump.current = jump;
    setQuoteJump(jump);
    while (t.olderFrom > seq) {
      const olderFrom = t.olderFrom;
      await chat.loadOlder(seq);
      if (live.current !== chat || wantedJump.current !== jump) return;
      if (t.olderFrom >= olderFrom) {
        setQuoteJump(null);
        return setNotice('Older history did not load');
      }
    }
  };
  const jumpLoads = quoteJump && !quoteJump.quote && t.olderFrom > quoteJump.seq ? quoteJump.seq : undefined;

  const stop = () => act(() => chat.stop(), 'Not stopped');
  // A goal is cleared by the slash command, which Claude Code takes between turns (SPEC 0.218):
  // while a turn runs, it is stopped first. Stop leaves the goal set.
  const clearGoal = () =>
    act(async () => {
      if (STOPPABLE.has(state)) await chat.stop();
      chat.send('/goal clear', []);
    }, 'Goal not cleared');
  const toBackground = (callId: string) => void act(() => chat.background(callId), 'Not moved to the background');
  const stopTask = (taskId: string) => act(() => chat.stopTask(taskId), 'Not stopped');
  const longRunNotes = (taskId: string, on: boolean) =>
    act(() => chat.longRunNotes(taskId, on), 'Reminder not changed');
  // The rows first in the live block (§17.1): the main agent's, or a room's agents at work; only
  // those that are drawn, so the block does not show empty for a row that would be nothing.
  const lead = room
    ? members.flatMap((m, i) =>
        activityShown(m.state, memberChats[i].timeline)
          ? [<ActivityLine key={m.id} state={m.state} timeline={memberChats[i].timeline} runtime={m.runtime} name={m.title || m.slug} />]
          : [],
      )
    : !system && activityShown(answeredState, t)
      ? [
          <ActivityLine
            key="main"
            state={answeredState}
            timeline={t}
            runtime={info?.runtime}
            root={path}
            foreground={info?.foreground_calls}
            activity={info?.activity}
            onBackground={toBackground}
            approverTitle={(id) => app.findSession(id)?.title}
          />,
        ]
      : [];
  // The subagents an open request names, with what their row says they wait for: the owner's
  // permission, or (SPEC 0.300) the approver that decides the request.
  const asking = new Map<string, string>();
  for (const r of [...open, ...t.requestsAtApprover()]) {
    if (r.type !== 'approval.request' || !r.payload.subagent) continue;
    const a = r.payload.approver && !t.handoverFor(r.payload.request_id) ? r.payload.approver : undefined;
    asking.set(r.payload.subagent.task_id, a ? `waiting for ${app.findSession(a.session_id)?.title || a.address}` : 'waiting for permission');
  }
  // Pause beside Stop (SPEC §17.3): a running turn is stopped now and the agent's process ends
  // with it; Resume in its place starts it again. Restart in "More" kills the process and
  // starts it on the same history.
  const pause = () => act(() => app.api.pauseSession(sessionId), 'Not paused');
  const resume = () => act(() => app.api.resumeSession(sessionId), 'Not resumed');
  const restart = () => act(() => app.api.restartSession(sessionId), 'Not restarted');
  const rename = (title: string) => act(() => app.renameSession(sessionId, title), 'Not renamed');
  // SPEC 0.300: the hub's refusal (`invalid_approver`) shows with its reason.
  const setApprover = (c: ApproverCandidate) => {
    if (!confirm(approverConfirm(c.title))) return;
    void act(() => app.setApprover(sessionId, c.id), 'Not switched');
  };
  // T38: Ask at once, Auto and Allow all after a one-line confirmation.
  const setMode = (mode: PermissionMode) => {
    const line = modeConfirm(mode, modeRuntime(info?.runtime));
    if (line && !confirm(line)) return;
    void act(() => app.setPermissionMode(sessionId, mode), 'Not switched');
  };
  // Resolves to whether the hub took the change.
  const setAgent = async (patch: AgentPatch): Promise<boolean> => {
    // Another provider restarts the agent (SPEC 0.144): asked once, as a switch to Auto is.
    if (patch.provider_id !== undefined && patch.provider_id !== (info?.provider?.id ?? null)) {
      const to = patch.provider_id ? app.providers.find((p) => p.id === patch.provider_id)?.label : "Claude Code's own endpoint";
      if (!confirm(`The agent restarts on ${to ?? 'the provider'}; its conversation is read again from the start of the context.`)) return false;
    }
    try {
      await app.setAgentSettings(sessionId, patch);
      return true;
    } catch (e) {
      setNotice(`Not changed: ${(e as Error).message}`);
      return false;
    }
  };
  // SPEC 0.148: the user's Chrome for the agent, on a worker that gives it; either way the
  // agent restarts, so it is asked once.
  const setBrowser = (on: boolean) => {
    const line = on
      ? `Give the agent your browser?\n\nThe agent restarts with your Chrome on ${worker ?? 'its worker'}: it opens its own tabs in your profile, signed in as you, and sees the tabs you drag into its tab group. It can click and type there; it cannot upload files. Watch what it does.`
      : 'The agent restarts without the browser.';
    if (!confirm(line)) return;
    void act(() => app.setBrowser(sessionId, on), on ? 'Browser not given' : 'Browser not taken away');
  };
  const usage = t.usageTotals();
  // A provider's model is what the provider names; the CLI prices it at a made-up rate.
  const model = info?.provider ? undefined : shownModel(info?.model, usage.model);
  // A room has no spending of its own: the sum over its agents', each on the Claude Code price
  // list (an agent on a provider has none, as a session on one shows none).
  let cost = info?.provider ? undefined : usage.cost;
  // The tokens are real on a provider too: only its cost is made up.
  let tokens = usage.tokens;
  if (room) {
    cost = undefined;
    tokens = undefined;
    members.forEach((m, i) => {
      const totals = memberChats[i].timeline.usageTotals();
      const spent = m.provider ? undefined : totals.cost;
      if (spent !== undefined) cost = (cost ?? 0) + spent;
      if (totals.tokens !== undefined) tokens = (tokens ?? 0) + totals.tokens;
    });
  }
  // Running, as in the list, while a background subagent or task works after the turn, unless all
  // of it has its long-run notes off (`atWorkAfterTurn`); a room,
  // as in the list, with its agents' state (and Stop stops them all).
  const shown = info?.room_mode ? app.shown(info).state : info && atWorkAfterTurn(info) ? 'running' : answeredState;
  const pill = <StatePill state={shown} timeline={t} where={locked ? `In ${holder}${worker ? ` on ${worker}` : ''}` : undefined} pausing={!!info && pausingAfterTurn(info)} />;
  // How full the main agent's context is against the auto-compaction (SPEC §6): not in a room,
  // which has none of its own, nor while VS Code holds the session, whose turns the worker does
  // not report, so that the numbers would stand still. The cache part only while the agent is
  // not working and on the runtime's own endpoint, which is the one that has this cache.
  const context = room || locked ? undefined : t.contextUse();
  const claude = !info?.runtime || info.runtime === 'claude_code';
  const cached = !info?.provider && shown !== 'running';
  // The cache end the header and the button both go by: one the date cannot hold (a worker's
  // absurd TTL) is left out.
  const cacheEnd = cached && context?.cacheEnd !== undefined && Number.isFinite(new Date(context.cacheEnd).getTime()) ? context.cacheEnd : undefined;
  // "Compact and send" (SPEC 0.316): the cache of an idle Claude Code session has run out, so a
  // plain message would write the whole context to it again, and `/compact` would only read it.
  // Only while idle: when the session is paused, waiting or queued, another input reaches the model
  // first (the resume note, a card's turn, the queue) and writes the cache anyway. The clock
  // re-renders the chat once the cache ends.
  const cacheExpired = useReached(cacheEnd);
  const compactSend = cacheExpired && shown === 'idle' && claude;
  const agents = agentsLabel(info && shownSubagents(info));
  // The session is the approver of others (SPEC 0.300).
  const approverFor = info?.approver_for ? approverForLabel(info.approver_for) : undefined;
  const conn = app.offline && <span class="conn-lost">offline</span>;
  // In the meta row on a computer; on a phone after the pills, on their line.
  const spawned = info?.spawned_by && (
    <span class="chat-spawned">
      started by{' '}
      <a class="mono" href={`#/s/${info.spawned_by.session_id}`} title={info.spawned_by.address}>
        {info.spawned_by.address}
      </a>
    </span>
  );

  // T50: archived — read-only, no input; restore and delete are on the archive's rows.
  const archived = info?.archived ?? false;
  const disabled = archived || locked;
  const sheet = sheetRequest && firstApproval?.type === 'approval.request' ? firstApproval : undefined;
  const inputShown = !system && !disabled && !sheet;
  const goal = system ? null : t.goal();
  // From a new session's window at once; otherwise with the newest page in, so that an open
  // request keeps Enter and Esc for its card (they are a field's while it has the focus). A chat
  // kept in memory may not have the request that came while it was closed: the session's
  // state, live from the hub, says it waits.
  const focusInput = caret.current && (!!handed || (loaded && !firstApproval && state !== 'waiting'));
  useEffect(() => {
    if (loaded) caret.current = false;
  }, [loaded]);
  // A phone's "‹": the session's project.
  const up = info ? `#/p/${info.project_id}` : '#/';
  // The permission mode and the model, each a pill with its menu; an archived session's are marks
  // without one. A room has neither of its own (its agents have them): its mode stands in the
  // meta row. On a computer they stand in the row after the state, on a phone on a line of their
  // own under it, "started by" after them.
  // SPEC §8.2: an ACP agent's session has no Claude model, provider, browser, copy or side
  // question.
  const pills = !system && !room && info && (
    <>
      <ModePill
        info={info}
        phone={phone}
        frozen={archived}
        onMode={setMode}
        onApprover={claude ? setApprover : undefined}
        approvers={() => app.approverCandidates(sessionId)}
        onBrowser={claude && app.givesBrowser(info.worker_id) ? setBrowser : undefined}
      />
      {info.runtime === 'codex' ? (
        // SPEC §8.6: Codex and the model it runs.
        <span class="btn-model-pill" title={`Codex on the worker${info.model ? `, ${info.model}` : ''}`}>
          <span class="pill-text">{info.model ? `Codex · ${info.model}` : 'Codex'}</span>
        </span>
      ) : !claude ? (
        // SPEC §8.2, 0.281: an ACP agent's name, with the menus of its models and thinking levels.
        <AcpAgentPill
          info={info}
          phone={phone}
          frozen={archived}
          config={app.acpAgentsFor(info.worker_id).find((a) => a.name === info.acp_agent)?.config}
          onAgent={setAgent}
        />
      ) : (
      <ModelPill
        info={info}
        model={model}
        phone={phone}
        frozen={archived}
        providers={app.providersFor(info.worker_id)}
        models={app.me?.models ?? []}
        loadLimits={loadLimits}
        onAgent={setAgent}
      />
      )}
    </>
  );
  const title = (
    <ChatTitle
      title={info?.title || 'Session'}
      name={info?.title ?? ''}
      phone={phone}
      // An archived session is read-only; the worker's service session has no title of its own
      // to give.
      onRename={info && !archived && !system ? rename : undefined}
      // No hub tool takes the service session's address: §7 answers `not_found` for it.
      address={system ? undefined : app.findSession(sessionId)?.address}
    />
  );
  // The session's or the room's spending, in the meta row; on a phone short, "$2.25 · 3.4M".
  const spend = (cost !== undefined || tokens !== undefined) && (
    <span
      class="chat-cost"
      title={
        tokens !== undefined
          ? `${tokens.toLocaleString('en-US')} tokens: input, output, cache reads and cache writes, as the agent counts them for the cost`
          : undefined
      }
    >
      {spendLabel(cost, tokens, phone ? 'short' : room ? 'room' : 'session')}
    </span>
  );
  const meta = (
    <div class="chat-meta">
      {pill}
      {/* Next to the state: the row is one line, and its end is what a narrow window cuts. */}
      {conn}
      {agents && (
        <span class="chat-agents" title="Subagents the agent runs now">
          {agents}
        </span>
      )}
      {approverFor && (
        <span class="chat-agents chat-approver-for" title="Sessions that give their permission requests to this one">
          {approverFor}
        </span>
      )}
      {!phone && pills}
      {system && <span class="chat-system-note">the worker's service session</span>}
      {!phone && spawned}
      {phone ? (
        // On a phone the row is the state, its subagents, a room's mode, the spending and the
        // context; the worker and the folder are in "More".
        <>
          {room && <span class="chat-room">Room · {ROOM_MODE_LABELS[room]}</span>}
          {spend}
          {context && <ContextMeta key={String(cached)} context={context} cacheEnd={cacheEnd} phone />}
        </>
      ) : (
        <>
          {/* "on": after "started by <address>" the machine reads as where it runs. */}
          {worker && !system && !locked && <span class="chat-worker">on {worker}</span>}
          {path && (
            <>
              {/* Held elsewhere, the worker is in the pill: nothing to part the path from. */}
              {!locked && <span class="sep">/</span>}
              <span class="chat-path">
                <span class="mono" title={homePath(path)}>
                  {homePath(path)}
                </span>
                <CopyButton text={path} label="Copy path" />
                <a class="btn-copy btn-copy-idle btn-vscode" href={vscodeHref(path)} title="Open in VS Code" aria-label="Open in VS Code">
                  <IconCode size={13} />
                </a>
              </span>
            </>
          )}
          {!room && info?.browser && (
            <>
              <span class="sep">/</span>
              <span class="chat-browser" title={`The agent has your Chrome on ${worker ?? 'its worker'}`}>
                Browser
              </span>
            </>
          )}
          {room && (
            <>
              {(worker || path) && <span class="sep">/</span>}
              <span class="chat-room">Room · {ROOM_MODE_LABELS[room]}</span>
            </>
          )}
          {spend && (
            <>
              <span class="sep">/</span>
              {spend}
            </>
          )}
          {context && <ContextMeta key={String(cached)} context={context} cacheEnd={cacheEnd} phone={false} />}
        </>
      )}
    </div>
  );
  const roomAgents = members.length > 0 && (
    <div class="chat-room-agents">
      {members.map((m) => (
        <a key={m.id} class="chat-room-agent" href={`#/s/${m.id}`}>
          {/* The name gives way on the room's one line; the state keeps its words. */}
          <span class="chat-room-agent-name" title={m.title || m.slug}>
            {m.title || m.slug}
          </span>
          <span class="chat-room-agent-state"> · {STATE_LABELS[atWorkAfterTurn(m) ? 'running' : m.state]}</span>
        </a>
      ))}
    </div>
  );
  const buttons = (
    <>
      {system && (
        <button
          type="button"
          class={`btn btn-small btn-outline btn-filter ${requestsOnly ? 'is-on' : ''}`}
          aria-pressed={requestsOnly}
          onClick={() => {
            // The other view has blocks of its own: its window starts again at its newest ones.
            from.current = undefined;
            stick.current = true;
            atLine.current = undefined;
            setRequestsOnly(!requestsOnly);
          }}
        >
          Requests only
        </button>
      )}
      {showRetry && !phone && (
        <button type="button" class="btn btn-small btn-primary btn-retry" onClick={() => act(() => chat.retry(), 'Retry failed')}>
          Retry
        </button>
      )}
      {/* Pause only while the agent works (SPEC §17.3), right before Stop; a paused session has
          Resume in its place, and Stop still while the turn it cut short ends. After the turn,
          with only a background subagent or task at work, Pause stands alone: Stop stops a turn
          and spares those (§8.1), while a pause ends them with the agent's process. */}
      {info && canPause(info) &&
        (phone ? (
          <button type="button" class="icon-btn icon-btn-round btn-pause" aria-label="Pause session" onClick={pause}>
            <IconPause size={14} />
          </button>
        ) : (
          <button type="button" class="btn btn-small btn-outline btn-pause" title="The agent stops now; messages wait for Resume" onClick={pause}>
            <IconPause size={12} />
            Pause
          </button>
        ))}
      {!!info?.paused_at && !archived &&
        (phone ? (
          <button type="button" class="icon-btn icon-btn-round btn-resume" aria-label="Resume" onClick={resume}>
            <IconPlay size={14} />
          </button>
        ) : (
          <button type="button" class="btn btn-small btn-outline btn-resume" onClick={resume}>
            <IconPlay size={12} />
            Resume
          </button>
        ))}
      {!system && STOPPABLE.has(room ? shown : state) &&
        (phone ? (
          <button type="button" class="icon-btn icon-btn-round btn-stop" aria-label="Stop the agent" onClick={stop}>
            <IconStop size={14} />
          </button>
        ) : (
          <button type="button" class="btn btn-small btn-outline btn-stop" onClick={stop}>
            <IconStop />
            Stop
          </button>
        ))}
      {!system && !phone && (
        <button
          type="button"
          class={`icon-btn btn-own-map ${mapOpen ? 'is-on' : ''}`}
          aria-label="My messages"
          title="My messages"
          aria-pressed={mapOpen}
          onClick={toggleMap}
        >
          <IconMap />
        </button>
      )}
      {!system && info && (
        <MoreMenu
          info={info}
          phone={phone}
          // Held elsewhere, the machine is in the state pill already.
          worker={locked ? undefined : worker}
          path={path}
          onRetry={showRetry && phone ? () => void act(() => chat.retry(), 'Retry failed') : undefined}
          onSchedules={() => setSchedules(true)}
          onMove={() => setMoving(true)}
          // A room has no folder of its own, whatever workspace it was made in.
          rules={!room && rulesHref && workspace ? { href: rulesHref, path: homePath(workspace.path) } : undefined}
          onRestart={restartableSession(info) ? () => void restart() : undefined}
          files={room ? undefined : `#/search?files=1&session=${encodeURIComponent(sessionId)}`}
        />
      )}
    </>
  );
  return (
    // `~/…` paths in its messages open in VS Code with its home (SPEC 0.281).
    <PathHome.Provider value={homeOf(path ?? workspace?.path)}>
    <OpenDiagram.Provider value={openDiagram}>
    <section
      ref={section}
      // On a Mac a right click outside the selection selects the word or link under the pointer
      // before `contextmenu`: the selection as it was at the press tells whether the click is on
      // selected text.
      onPointerDownCapture={() => {
        pressedSomething();
        const sel = document.getSelection();
        pressed.current = sel && !sel.isCollapsed && sel.rangeCount ? sel.getRangeAt(0).cloneRange() : null;
      }}
      onKeyDownCapture={pressedSomething}
      onContextMenu={(e) => {
        // Our menu is the feed's and a subagent's history's, on a click on text selected before
        // it (still selected, or cleared by the press and selected again); elsewhere (the head,
        // the composer and its buttons, the rows above it), with nothing selected and on a click
        // outside the selection the browser's menu stays.
        const was = pressed.current;
        const sel = document.getSelection();
        if (phone || !was || !sel || !(e.target as Element).closest('.feed')) return;
        // A click outside the selection: on an image or a margin, or on any text where the
        // browser does not select the word under the pointer (not a Mac).
        const at = document.caretRangeFromPoint?.(e.clientX, e.clientY);
        if (at && !was.isPointInRange(at.startContainer, at.startOffset)) return;
        const now = sel.rangeCount ? sel.getRangeAt(0) : null;
        if (!now || now.collapsed) {
          // WebKit off a Mac clears the selection on the press: a click inside it gets it back.
          // Where the point cannot be found (Firefox), inside cannot be told.
          if (!at) return;
          sel.removeAllRanges();
          sel.addRange(was);
        } else if (was.compareBoundaryPoints(Range.START_TO_START, now) !== 0 || was.compareBoundaryPoints(Range.END_TO_END, now) !== 0) return;
        const text = selectedText(section.current);
        if (!text) return;
        e.preventDefault();
        setSelectionMenu({ x: e.clientX, y: e.clientY, text });
      }}
      class={`chat ${dragging ? 'chat-dragging' : ''} ${phone ? 'chat-phone' : ''} ${archived ? 'chat-archived' : ''}`}
      onDragOver={(e) => {
        if (disabled || !e.dataTransfer?.types.includes('Files')) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setDragging(false);
      }}
      onDrop={(e) => {
        setDragging(false);
        if (disabled || !e.dataTransfer?.files.length) return;
        e.preventDefault();
        addFiles(e.dataTransfer.files);
      }}
    >
      <header class="chat-head">
        {phone ? (
          <>
            {/* Line 1: "‹", the title up to the first button, and the buttons; the lines under
                it are as wide as the header past "‹". */}
            <div class="chat-head-top">
              <a class="icon-btn icon-btn-round back" href={up} aria-label="Back to sessions" onClick={(e) => onBack(e, up)}>
                <IconBack />
              </a>
              {title}
              {buttons}
            </div>
            {meta}
            {/* A room's agents stay right under its state, as on a computer. */}
            {roomAgents}
            {/* Each pill at its full text, then "started by" (alone where there are no pills),
                whose address gives way first. */}
            {(pills || spawned) && (
              <div class="chat-pills">
                {pills}
                {spawned}
              </div>
            )}
          </>
        ) : (
          <>
            {sessions && <SessionsButton sessions={sessions} />}
            <div class="chat-head-main">
              {title}
              {meta}
              {roomAgents}
            </div>
            {buttons}
          </>
        )}
      </header>
      {archived && info && (
        <div class="archived-band stripes">
          <IconArchive />
          <span>
            {archivedLabel(info, Date.now())} · read-only. Restore or delete it from {phone ? 'the archive' : 'the list on the left'}.
          </span>
        </div>
      )}
      {moving && info && <MoveSession app={app} session={info} onDone={() => setMoving(false)} />}
      <div class="chat-body">
        <div class="chat-column">
          {/* The button to the bottom stands in the middle of the feed's bottom edge, outside its scroll. */}
          <div class="timeline-wrap">
            <div
              class="timeline"
              ref={scroller}
              onScroll={(e) => {
                const el = e.currentTarget as HTMLDivElement;
                // A scroll event while the user's scroll goes on is its momentum or its bounce.
                const user = userScrolling();
                if (user) userScrolled();
                const near = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
                const range = el.scrollHeight - el.clientHeight;
                // At the line, where the chat put the feed, the bottom is not followed however near
                // it is. A scroll away from there that no input told of (the browser's search in
                // the page) is the owner's too, unless the feed changed under it.
                const placed = atLine.current?.placed;
                const ours = !!placed && Math.abs(el.scrollTop - placed.top) < 1;
                if (placed && !ours && range === placed.range) atLine.current = undefined;
                if (!goingDown.current && !ours && (near || (el.scrollTop < lastTop.current && ((user && upward.current) || range === lastRange.current))))
                  stick.current = near;
                setAway.current(awayNow());
                lastTop.current = el.scrollTop;
                lastRange.current = range;
                if (el.scrollTop < 400 && start > 0) {
                  if (holding()) more.current = true;
                  else showMore(blockSeq(blocks[Math.max(0, start - SHOWN)]));
                } else if (loaded && el.scrollTop < 400 && t.olderFrom > 0) {
                  asked.current = true;
                  void chat.loadOlder();
                }
              }}
            >
              <div ref={trim} aria-hidden="true" />
              <div
                class="feed"
                ref={feed}
                onClickCapture={pressOpens}
                onClick={(e) => {
                  const quote = quoteClick(e, e.currentTarget);
                  if (quote) void followQuote(quote);
                }}
              >
                {/* The empty feed's note in its middle: the first page on its way, or no requests
                    once it is in (before, the feed has no items either). */}
                {!loaded && (
                  <div class="feed-note">
                    <Loading center />
                  </div>
                )}
                {chat.loadingOlder && start === 0 && (
                  <div class="feed-older">
                    <Loading />
                  </div>
                )}
                <FeedBlocks blocks={start ? blocks.slice(start) : blocks} actions={actions} swipe newFrom={newFrom} />
                {requestsOnly && loaded && items.length === 0 && <div class="feed-note">No requests</div>}
                {t.streaming && <StreamingMessage text={t.streaming} />}
                <FeedBlocks blocks={under} actions={actions} swipe newFrom={newFrom} />
                {!system && <WaitedRequests app={app} sessionId={sessionId} />}
              </div>
            </div>
            <ToBottom show={setAway} onPress={toBottom} />
          </div>
          {notice && (
            <div class="notice" role="alert" onClick={() => setNotice(null)}>
              {notice}
            </div>
          )}
          {saving.map((s) => (
            <div key={s.id} class="notice notice-ready" role="status" onClick={() => dropSaving(s.id)}>
              {!s.file ? (
                `Downloading ${s.name}…`
              ) : (
                <>
                  {s.name} is downloaded{' '}
                  <button
                    type="button"
                    class="btn btn-small notice-action"
                    onClick={(e) => {
                      e.stopPropagation();
                      const file = s.file!;
                      dropSaving(s.id);
                      // The share sheet is on screen until this settles: its touches never reach the
                      // page, so only this keeps a reload from coming under it.
                      const release = holdReload();
                      shareFile(file)
                        .then((r) => r === 'late' && putSaving({ id: s.id, name: s.name, file }))
                        .catch((err: Error) => setNotice(`Attachment unavailable: ${err.message}`))
                        .finally(release);
                    }}
                  >
                    Save
                  </button>
                </>
              )}
            </div>
          ))}
          {/* A session on a provider does not run on the subscription the limits are of; a hub with
              HQC_LIMIT_NOTICE_PERCENT=0 shows no bar. */}
          {/* The worker's Claude or Codex account: not for a provider or an ACP agent, which run on
              other accounts. A dismissal is kept per account. */}
          {!system && info?.worker_id && !info.provider && (!info.runtime || info.runtime === 'claude_code' || codex) && limitPercent > 0 && (
            <LimitBar
              load={loadLimits}
              refresh={`${info.worker_id} ${state}`}
              percent={limitPercent}
              worker={codex ? `${info.worker_id}:codex` : info.worker_id}
            />
          )}
          {/* The list also holds the agent's background commands, which only background_tasks counts. */}
          {/* The wakeups and cron jobs of the agent and the session's schedules wait while it is idle. */}
          {/* The task list while a task is not done. */}
          {/* A session armed with a trigger says so while it waits for its wake (SPEC §16). */}
          {(liveCards.length > 0 ||
            goal !== null ||
            lead.length > 0 ||
            hasOpenTasks(t.tasks) ||
            (info?.subagents ?? 0) > 0 ||
            (info?.background_tasks ?? 0) > 0 ||
            t.liveAgents.some((a) => a.kind === 'wakeup' || a.kind === 'cron') ||
            t.liveSchedules.length > 0 ||
            info?.trigger !== undefined ||
            schedules) && (
            <LiveSubagents
              cards={
                liveCards.length > 0 ? (
                  <LiveCardsBlock
                    cards={liveCards}
                    actions={cardHost}
                  />
                ) : undefined
              }
              goal={goal ? { ...goal, running: STOPPABLE.has(state), onClear: inputShown ? clearGoal : undefined } : undefined}
              tasks={t.tasks}
              lead={lead}
              agents={t.liveAgents}
              receivedAt={t.liveAgentsAt}
              schedules={t.liveSchedules}
              schedulesAt={t.liveSchedulesAt}
              trigger={info?.trigger}
              triggerActions={{
                newUrl: () => app.api.newTriggerUrl(sessionId),
                disarm: () => app.api.disarmTrigger(sessionId),
              }}
              onSchedules={() => setSchedules((o) => !o)}
              schedulesList={
                schedules ? <SchedulesList api={app.api} sessionId={sessionId} refresh={t.liveSchedulesAt} /> : undefined
              }
              onStop={stopTask}
              onLongRunNotes={longRunNotes}
              asking={asking}
              // A subagent's history is read from its Claude Code transcript; a Codex subagent has none.
              history={
                codex
                  ? undefined
                  : {
                      load: (taskId, after) => app.api.subagentHistory(sessionId, taskId, after),
                      actions,
                    }
              }
            />
          )}
          {locked && (
            <div class="composer-wrap">
              {/* In place of the composer it says only what to do; where it is open, the pill. */}
              <div class={`lockbar ${held ? 'lockbar-held' : ''}`}>
                <IconLock />
                <span class="lockbar-text">
                  {held ? `Close the session in ${holder} to write from here.` : `${holder} was the last to run this session.`}
                </span>
                {!held && (
                  <button type="button" class="btn btn-small btn-primary btn-takeover" onClick={() => void takeover()}>
                    Take over here
                  </button>
                )}
              </div>
            </div>
          )}
          {sheet && (
            <div class="sheet-wrap">
              {/* One card per request: the next request's card starts from its own kept reply, not
                  from the state of the one answered before it. */}
              <PermissionBlock
                key={sheet.payload.request_id}
                event={sheet}
                call={approvalCall(built.blocks, sheet.payload.request_id)}
                actions={actions}
                sheet
              />
            </div>
          )}
          {inputShown && (
            <Composer
              initial={app.draft(sessionId)}
              onDraft={(text) => app.setDraft(sessionId, text)}
              draftKept
              recall={recall}
              autoFocus={focusInput}
              insertQuote={insertQuote}
              insertText={insertText}
              quoteSelection={actions.quote ? quoteSelection : undefined}
              quoteKey={app.keyFor('quote')}
              phone={phone}
              commands={info?.commands}
              commandInfo={info?.command_info}
              files={files}
              // An open drawing is a file still to come: a dictation's stop phrase sends nothing.
              reading={reading + (marking ? 1 : 0)}
              onFiles={addFiles}
              onRemove={(i) => setFiles((cur) => cur.filter((_, j) => j !== i))}
              onDraw={setMarking}
              placeholder={
                holdsAfterTurn && turnRuns && !phone && !coarse
                  ? `Message · Enter to send, ${onMac() ? '⌘' : 'Ctrl'}+Enter to send after this turn`
                  : undefined
              }
              onSend={(text, afterTurn) => {
                stick.current = true;
                clearNews();
                // Files cannot go with a side question: such a text goes as any message.
                const side = files.length === 0 && (!info?.runtime || info.runtime === 'claude_code') ? sideQuestionOf(text) : undefined;
                if (side !== undefined) {
                  // Refused: the notice says why, and the Composer puts the text back.
                  return chat.sideQuestion(side).catch((e: Error) => {
                    setNotice(`Not asked: ${e.message}`);
                    throw e;
                  });
                }
                if (afterTurn && holdsAfterTurn) chat.send(text, files, undefined, true);
                else chat.send(text, files);
                setFiles([]);
              }}
              onCompactSend={
                compactSend
                  ? (text) => {
                      stick.current = true;
                      clearNews();
                      chat.sendAfterCompact(text, files);
                      setFiles([]);
                    }
                  : undefined
              }
              giveSecret={!system && app.takesSecrets(info?.worker_id) ? (f) => app.api.giveSecret(sessionId, f) : undefined}
              vaultEntries={!system && app.readsVault(info?.worker_id) ? () => app.api.vaultEntries(sessionId) : undefined}
              voice={app.me?.voice_input}
              dictationStopPhrase={app.me?.dictation_stop_phrase}
              onNotice={setNotice}
              quick={
                project && {
                  messages: app.quickMessages(project),
                  refresh: () => void Promise.all([app.refreshUserQuickMessages(), app.refreshProject(project.id)]).catch(() => {}),
                  send: (text) => {
                    stick.current = true;
                    clearNews();
                    chat.send(text, []);
                  },
                  settingsHref: '#/settings/messages',
                  projectSettingsHref: `#/p/${project.id}/settings`,
                }
              }
            />
          )}
        </div>
        {mapOpen && !system && !phone && (
          <OwnMessages api={app.api} chat={chat} feed={scroller} target={jumpLoads} onJump={(seq) => void goToOwn(seq)} />
        )}
      </div>
      {viewing && (
        <ArtifactViewer
          {...viewing}
          store={artifacts}
          phone={phone}
          onClose={() => setViewing(null)}
          onDownload={() => (viewing.src !== undefined ? downloadDiagram(viewing.src) : actions.openArtifact(viewing.id, true))}
          onTurn={(id) => setViewing({ id, kind: 'image', gallery: viewing.gallery })}
          onDrawn={
            // Only where the input is.
            actions.send
              ? (file) => {
                  addFiles([file]);
                  setViewing(null);
                  // On a phone the keyboard would cover the chat.
                  if (!phone) section.current?.querySelector<HTMLTextAreaElement>('.composer-input')?.focus();
                }
              : undefined
          }
        />
      )}
      {marking?.preview && (
        <DrawView
          src={marking.preview}
          name={marking.name}
          phone={phone}
          done="Done"
          onDone={async (file) => {
            const next = await toOutgoing(file);
            setFiles((cur) => cur.map((f) => (f === marking ? next : f)));
            setMarking(null);
          }}
          onClose={() => setMarking(null)}
        />
      )}
      <ReactionPanel
        scope={section}
        phone={phone}
        options={app.me?.reactions ?? []}
        refresh={() => void app.refreshUserReactions().catch(() => {})}
        react={actions.react}
      />
      {selectionMenu && (
        <ContextMenu
          x={selectionMenu.x}
          y={selectionMenu.y}
          label="Selected text"
          items={[
            ...(actions.quote
              ? [
                  {
                    label: 'Quote',
                    icon: <IconQuote />,
                    title: withKey('Quote into the message', app.keyFor('quote')),
                    cls: 'menu-quote',
                    onSelect: () => {
                      actions.quote!(selectionMenu.text);
                      document.getSelection()?.removeAllRanges();
                    },
                  },
                ]
              : []),
            { label: 'Copy', icon: <IconCopy size={16} />, cls: 'btn-copy-selection', onSelect: () => void copyText(selectionMenu.text).catch(() => {}) },
            {
              label: `Search in ${app.webSearch.label}`,
              icon: <IconSearch size={16} />,
              title: withKey('Search the selected text', app.keyFor('search')),
              cls: 'menu-web-search',
              onSelect: () => void window.open(app.webSearch.url(selectionMenu.text), '_blank', 'noopener'),
            },
          ]}
          onClose={() => setSelectionMenu(null)}
        />
      )}
    </section>
    </OpenDiagram.Provider>
    </PathHome.Provider>
  );
}

/** The session column of a window 900–1079 px wide (App): out over the chat or not, what
 *  slides it out or back, and how many of the project's sessions wait for the user. */
export interface SessionsToggle {
  open: boolean;
  waiting: number;
  toggle: () => void;
}

/** The button to the bottom of the chat. The chat shows and hides it through `show`, which this
 *  component points at its own state: the chat is not rendered again for it. */
function ToBottom({ show, onPress }: { show: { current: (away: boolean) => void }; onPress: () => void }) {
  const [away, setAway] = useState(false);
  show.current = setAway;
  if (!away) return null;
  return (
    <button
      type="button"
      class="icon-btn btn-to-bottom"
      aria-label="To the bottom of the chat"
      title="To the bottom"
      // A press does not take the focus from the input (on a phone, the keyboard stays). On the
      // mousedown, not the pointerdown: a cancelled pointerdown takes from iOS the mousedown that
      // presses a tap whose end iOS keeps (taps.ts).
      onMouseDown={(e) => e.preventDefault()}
      onClick={onPress}
    >
      <IconChevronDown size={16} />
    </button>
  );
}

/** "Sessions" at the left of a header in a window 900–1079 px wide: slides the session column
 *  out over the chat, pressed while it is out; the amber count is the rail badge's. */
export function SessionsButton({ sessions }: { sessions: SessionsToggle }) {
  return (
    <button
      type="button"
      class={`btn btn-small btn-sessions ${sessions.open ? 'is-on' : ''}`}
      aria-expanded={sessions.open}
      onClick={sessions.toggle}
    >
      <IconPanel />
      Sessions
      {sessions.waiting > 0 && <span class="sessions-waiting">{sessions.waiting}</span>}
    </button>
  );
}

/** The draft with `quote` after it as `> ` lines (a blank line between them when the draft
 *  has text) and a blank line after, where the reply goes. */
export function withQuote(draft: string, quote: string): string {
  const lines = quote
    .split(/\r?\n/)
    .map((l) => (l.trim() ? `> ${l}` : '>'))
    .join('\n');
  const head = draft.trimEnd();
  return `${head ? `${head}\n\n` : ''}${lines}\n\n`;
}

/** What a swipe to the left quotes of the message `e`: the first two sentences of its text, the
 *  owner's own without its quote lines (`QUOTE_LINE`); empty for an event that is no message. */
export function messageQuote(e: HqcEvent): string {
  switch (e.type) {
    case 'agent.message':
    case 'peer.message':
      return firstSentences(markdownText(e.payload.text));
    case 'user.message':
      return firstSentences(withoutQuoteLines(e.payload.text));
    default:
      return '';
  }
}

/** The draft with `text` after it, a blank line between them when the draft has text. */
export function withText(draft: string, text: string): string {
  const head = draft.trimEnd();
  return head ? `${head}\n\n${text}` : text;
}

/** The `tool.call` an approval card shows (feed.ts), for the sheet. */
function approvalCall(blocks: ReturnType<typeof buildFeed>, requestId: string) {
  const b = blocks.find((x) => x.kind === 'approval' && x.event.payload.request_id === requestId);
  return b?.kind === 'approval' ? b.call : undefined;
}

/** The context and cache item of the header's meta row. It keeps its own clock: the countdown
 *  ticks only while there is time left, and a tick re-renders this item and not the chat. The
 *  caller keys it by `cached`, so that a clock that was off starts from the present. */
function ContextMeta({ context, cacheEnd: end, phone }: { context: { tokens: number; limit?: number }; cacheEnd?: number; phone: boolean }) {
  const now = useNow(1000, end !== undefined && end > Date.now());
  const percent = context.limit ? Math.round((context.tokens / context.limit) * 100) : undefined;
  const parts: string[] = [];
  if (percent !== undefined) parts.push(phone ? `${percent}%` : `${percent}% context`);
  if (end !== undefined) parts.push(end > now ? `cache ${formatTimer(end - now)}` : 'cache expired');
  if (parts.length === 0) return null;
  const title = [
    context.limit && `${formatTokens(context.tokens)} of ${formatTokens(context.limit)} tokens before auto-compaction`,
    end !== undefined && `The model's cache of this session ends at ${formatTime(new Date(end).toISOString())}; a message after that reads the whole context again`,
  ]
    .filter(Boolean)
    .join('\n');
  return (
    <>
      {!phone && <span class="sep">/</span>}
      <span class="chat-context" title={title}>
        {parts.join(' · ')}
      </span>
    </>
  );
}

/** The state in the header: a pill, pulsing while the session works (a turn, or a background
 *  subagent after it). `where`: a session VS Code has ("In VS Code on <machine>"), marked `</>`.
 *  `pausing`: paused while the turn the pause stopped still runs, "Pausing". */
function StatePill({ state, timeline, where, pausing }: { state: SessionState; timeline: Timeline; where?: string; pausing?: boolean }) {
  let label = where ?? STATE_LABELS[state];
  if (state === 'waiting') {
    const r = timeline.openRequests()[0];
    label = r?.type === 'approval.request' ? 'Waiting for permission' : 'Waiting for reply';
  }
  if (pausing) label = 'Pausing';
  return (
    <span class={`state pill state-${state}`}>
      {where ? <IconCode size={12} /> : <span class={`pill-dot ${state === 'running' ? 'pulse' : ''}`} aria-hidden="true" />}
      {label}
    </span>
  );
}

/** Each mode's mark: Auto and Allow all stand out, Ask is plain text. */
const MODE_CLASSES: Record<PermissionMode, string> = { ask: 'perm-ask', auto: 'perm-auto', allow_all: 'perm-allow-all' };

/** What the mode pill says (T38): its look, tooltip and words, and the words as plain text for
 *  its name. What the worker reports the agent runs in, else what hqc asked for; asked for a
 *  higher mode than the worker runs, both. With neither known yet the session runs its worker's default (`known` false), which
 *  the client does not know. */
function modeFace(info: SessionInfo): { cls: string; title: string; text: ComponentChildren; label: string; known: boolean } {
  const runs = info.effective_permission_mode;
  const asked = info.permission_mode;
  // Claude Code asks about every call (Ask); the hub gives the requests to the approver (SPEC 0.300).
  if (info.approver) {
    const name = approverName(info.approver);
    const text = `Approver: ${name}`;
    return {
      cls: 'perm-approver',
      title: info.approver.address
        ? `${name} (${info.approver.address}) answers this session's permission requests instead of you; what it does not decide in ${APPROVER_MINUTES} minutes, or hands back, comes to you`
        : "The session that answered this session's permission requests was deleted: they all come to you until you change the mode",
      text,
      label: text,
      known: true,
    };
  }
  if (asked && runs && PERMISSION_MODES.indexOf(asked) > PERMISSION_MODES.indexOf(runs)) {
    // Asked for a higher mode than the worker runs: not restarted yet, a process that cannot
    // switch, or a worker that does not allow it.
    const text = `${MODE_LABELS[runs]} (${MODE_LABELS[asked]} asked)`;
    return {
      cls: MODE_CLASSES[runs],
      title:
        asked === 'auto' && info.provider
          ? AUTO_NEEDS_ANTHROPIC
          : `The worker runs this session in ${MODE_LABELS[runs]}: until the agent next runs, or for good if the worker does not allow ${MODE_LABELS[asked]}`,
      text,
      label: text,
      known: true,
    };
  }
  const shown = runs ?? asked;
  if (!shown) {
    return { cls: 'perm-default', title: "The worker's default mode, which it has not reported yet", text: 'Default', label: 'Default', known: false };
  }
  return { cls: MODE_CLASSES[shown], title: MODE_TEXTS[modeRuntime(info.runtime)][shown].mark, text: MODE_LABELS[shown], label: MODE_LABELS[shown], known: true };
}

/** Where a pill's menu opens: under its left end. */
function underPill(el: HTMLElement | null): { x: number; y: number } {
  const r = el?.getBoundingClientRect();
  return { x: r?.left ?? 0, y: (r?.bottom ?? 0) + 4 };
}

/** The chat's title, renamed in place: on a computer a pencil after it while the mouse is on
 *  it, on a phone a tap on the title itself, puts a field in its place, in its type. Enter or a
 *  press away saves the name, trimmed (an empty or unchanged one sends nothing); Esc keeps the
 *  old one. Without `onRename` (an archived or the service session) there is no pencil.
 *  `title` is what the header shows ("Session" for an untitled one), `name` the session's own
 *  title, which the field starts from. `address`, the session's `<project-slug>/<session-slug>`
 *  (§7), has a copy button: on a computer after the pencil, shown like it, on a phone after the
 *  title, always shown, and a tap on it does not rename. The address, not the title, is what
 *  names the session to another session's agent. */
function ChatTitle({
  title,
  name,
  phone,
  onRename,
  address,
}: {
  title: string;
  name: string;
  phone: boolean;
  onRename?: (title: string) => void;
  address?: string;
}) {
  // The text in the field while the title is edited.
  const [draft, setDraft] = useState<string | null>(null);
  // The title when the field opened: a title that changes meanwhile (the CLI or the agent names
  // the session) is not put back by a field left unchanged.
  const opened = useRef('');
  // The edit ended by Enter or Esc: the blur of the field going away does not end it again.
  const ended = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const editing = draft !== null;
  useLayoutEffect(() => {
    if (!editing) return;
    field.current?.focus();
    field.current?.select();
  }, [editing]);
  const start = () => {
    ended.current = false;
    opened.current = name;
    setDraft(name);
  };
  const end = (value: string | null) => {
    if (ended.current) return;
    ended.current = true;
    setDraft(null);
    const typed = value?.trim();
    if (typed && typed !== opened.current) onRename?.(typed);
  };
  if (editing && onRename) {
    return (
      <h1 class="chat-title is-editing">
        <input
          ref={field}
          class="chat-title-input"
          aria-label="Title"
          value={draft}
          onInput={(e) => setDraft((e.currentTarget as HTMLInputElement).value)}
          onKeyDown={(e) => {
            // Handled here: a request's card in the chat would take Enter and Esc as its answer.
            if (e.key === 'Enter' && !e.isComposing) {
              e.preventDefault();
              end((e.currentTarget as HTMLInputElement).value);
            } else if (e.key === 'Escape') {
              e.preventDefault();
              end(null);
            }
          }}
          onBlur={(e) => end((e.currentTarget as HTMLInputElement).value)}
        />
      </h1>
    );
  }
  return (
    <h1
      class={`chat-title ${phone && onRename ? 'is-renamable' : ''}`}
      // The copy button inside the title takes its own tap.
      onClick={phone && onRename ? (e) => !(e.target as Element).closest('button') && start() : undefined}
    >
      {/* One line, cut with an ellipsis: the whole title on hover. */}
      <span class="chat-title-text" title={title}>
        {title}
      </span>
      {!phone && onRename && (
        <button type="button" class="icon-btn btn-rename-title" aria-label="Rename" title="Rename" onClick={start}>
          <IconRename size={13} />
        </button>
      )}
      {address && <CopyButton text={address} label={`Copy the address ${address}`} icon />}
    </h1>
  );
}

/** The session's permission mode (T38) as a round pill beside the state. Pressed, it opens a
 *  switch Ask | Auto | Allow all over its items, the session's own mode pressed (Auto and Allow
 *  all keep their one-line confirmation), and on a worker that gives a browser (`onBrowser`,
 *  SPEC 0.148) the browser under it. `frozen` (archived): the mark alone, without a menu. */
function ModePill({
  info,
  phone,
  frozen,
  onMode,
  onApprover,
  approvers,
  onBrowser,
}: {
  info: SessionInfo;
  phone: boolean;
  frozen: boolean;
  onMode: (mode: PermissionMode) => void;
  /** Gives the permission requests to the session (SPEC 0.300); absent — no "Approver…": only a
   *  Claude Code session has one. */
  onApprover?: (c: ApproverCandidate) => void;
  /** The sessions "Approver…" lists, read when it opens. */
  approvers: () => ApproverCandidate[];
  onBrowser?: (on: boolean) => void;
}) {
  const btn = useRef<HTMLButtonElement>(null);
  // `picking`: the step of "Approver…" stands in place of the items.
  const [at, setAt] = useState<{ x: number; y: number; picking?: boolean } | null>(null);
  const face = modeFace(info);
  if (frozen) {
    return face.known ? (
      <span class={`btn-mode-pill ${face.cls}`} title={face.title}>
        <span class="pill-text">{face.text}</span>
      </span>
    ) : null;
  }
  // The mode a switch goes from: hqc's choice, else what the agent runs in; with an approver
  // (the mode is Ask then) none of the three.
  const own = info.approver ? undefined : info.permission_mode ?? info.effective_permission_mode;
  const items: MenuEntry[] = !onBrowser
    ? []
    : info.browser
      ? [{ label: 'Browser: on · Turn off', cls: 'btn-browser btn-browser-off', title: 'The agent restarts without your Chrome', onSelect: () => onBrowser(false) }]
      : [{ label: 'Browser: off · Give the browser', cls: 'btn-browser btn-browser-on', title: 'The agent restarts with your Chrome on its worker', onSelect: () => onBrowser(true) }];
  return (
    <>
      <button
        ref={btn}
        type="button"
        class={`btn-mode-pill ${face.cls}`}
        title={face.title}
        aria-label={`Permission mode: ${face.label}`}
        aria-haspopup="menu"
        aria-expanded={!!at}
        onClick={() => setAt(at ? null : underPill(btn.current))}
      >
        <span class="pill-text">{face.text}</span>
        <IconChevronDown size={10} />
      </button>
      {at?.picking && (
        <ContextMenu x={at.x} y={at.y} label="Approver" anchor={btn.current} backdrop={phone} onClose={() => setAt(null)}>
          <ApproverPicker
            candidates={approvers()}
            currentId={info.approver?.id}
            onPick={(c) => {
              setAt(null);
              if (c.id !== info.approver?.id) onApprover?.(c);
            }}
          />
        </ContextMenu>
      )}
      {at && !at.picking && (
        <ContextMenu
          x={at.x}
          y={at.y}
          label="Permission mode"
          anchor={btn.current}
          backdrop={phone}
          onClose={() => setAt(null)}
          top={
            <div class="mode-switch" role="group" aria-label="Permission mode">
              {PERMISSION_MODES.map((m) => (
                <button
                  key={m}
                  type="button"
                  class={`btn-mode-${m}`}
                  aria-pressed={m === own}
                  disabled={m === 'auto' && !!info.provider && m !== own}
                  title={m === 'auto' && info.provider ? AUTO_NEEDS_ANTHROPIC : MODE_TEXTS[modeRuntime(info.runtime)][m].pick}
                  data-focus={m === own ? '' : undefined}
                  onClick={() => {
                    setAt(null);
                    if (m !== own) onMode(m);
                  }}
                >
                  {MODE_LABELS[m]}
                </button>
              ))}
              {onApprover && (
                <button
                  type="button"
                  class="btn-mode-approver"
                  aria-pressed={!!info.approver}
                  aria-haspopup="menu"
                  title={`Another session of yours answers the permission requests; what it does not decide in ${APPROVER_MINUTES} minutes comes to you`}
                  data-focus={info.approver ? '' : undefined}
                  onClick={() => setAt({ ...at, picking: true })}
                >
                  Approver…
                </button>
              )}
            </div>
          }
          items={items}
        />
      )}
    </>
  );
}

/** The session's model as a pill beside the mode's: the provider it runs on, else the model
 *  the header names (`model`: the one switched to since the last turn, else the last turn's),
 *  else "Default". Pressed, it opens the model menu (`modelMenuItems`): a pick switches the
 *  session at once, the entry it has (an alias, a version in the submenu) only closes the menu,
 *  while a family checked for one of its versions switches to its alias; "Another model…" asks
 *  for the name and Enter switches to it; the usage limits of the worker's account stand under
 *  the items.
 *  `frozen` (archived): the name alone, without a menu. */
function ModelPill({
  info,
  model,
  phone,
  frozen,
  providers,
  models,
  loadLimits,
  onAgent,
}: {
  info: SessionInfo;
  model?: string;
  phone: boolean;
  frozen: boolean;
  /** The providers the session's worker allows (SPEC 0.144). */
  providers: ModelProvider[];
  /** The user's own model names, listed in the menu. */
  models: string[];
  /** The usage limits of the session's worker account, read when the menu opens. */
  loadLimits: () => Promise<WorkerLimits | undefined>;
  onAgent: (patch: AgentPatch) => Promise<boolean>;
}) {
  const btn = useRef<HTMLButtonElement>(null);
  const [at, setAt] = useState<{ x: number; y: number; typing?: boolean } | null>(null);
  const label = info.provider?.label ?? (model ? modelName(model) : 'Default');
  const title = info.provider?.label ?? model ?? "Claude Code's default model";
  if (frozen) {
    return (
      <span class="btn-model-pill" title={title}>
        <span class="pill-text">{label}</span>
      </span>
    );
  }
  const pick = (c: ModelChoice) => {
    if ('provider' in c ? c.provider === info.provider?.id : !info.provider && c.model === info.model) return;
    void onAgent(agentPatch(info, c));
  };
  let menu: ComponentChildren = null;
  if (at) {
    const common = { x: at.x, y: at.y, label: 'Model', anchor: btn.current, backdrop: phone, onClose: () => setAt(null) };
    menu = at.typing ? (
      <ContextMenu {...common}>
        <ModelName
          // A name typed before stands in the field.
          value={!info.provider && isTypedModel(info.model, models) ? info.model! : ''}
          onKeyDown={(e) => {
            if (e.key !== 'Enter' || e.isComposing) return;
            e.preventDefault();
            const m = (e.currentTarget as HTMLInputElement).value.trim();
            if (!m) return;
            setAt(null);
            pick({ model: m });
          }}
        />
      </ContextMenu>
    ) : (
      <ContextMenu
        {...common}
        items={modelMenuItems({
          model: info.model,
          provider: info.provider?.id,
          providers,
          models,
          onPick: pick,
          onAnother: () => setAt({ ...at, typing: true }),
        })}
        bottom={<Limits load={loadLimits} />}
      />
    );
  }
  return (
    <>
      <button
        ref={btn}
        type="button"
        class="btn-model-pill"
        title={title}
        aria-label={`Model: ${label}`}
        aria-haspopup="menu"
        aria-expanded={!!at}
        onClick={() => setAt(at ? null : underPill(btn.current))}
      >
        <span class="pill-text">{label}</span>
        <IconChevronDown size={10} />
      </button>
      {menu}
    </>
  );
}

type AgentPatch = Pick<SessionPatch, 'model' | 'provider_id' | 'agent_config'>;

/** An ACP agent's options of `category` (SPEC 0.281): what its process offers now, else what it
 *  offered in its last session on the worker (`config`) with the session's own choice current. */
export function acpOption(info: SessionInfo, config: AgentOption[] | undefined, category: string): AgentOption | undefined {
  const live = info.agent_options?.find((o) => o.category === category);
  if (live) return live;
  const kept = config?.find((o) => o.category === category);
  if (!kept) return undefined;
  const chosen = category === 'model' ? info.model : info.agent_config?.[category];
  return { ...kept, current: chosen };
}

/** The name an agent gives a value of option `o`, else the value. */
function valueName(o: AgentOption, value: string): string {
  return o.values.find((v) => v.value === value)?.name || value;
}

/** An ACP agent's session's pill (SPEC §8.2, 0.281): the agent's name and the model it runs.
 *  Pressed, a menu of the models the agent offers (the current one checked) and a "Thinking"
 *  item whose submenu has its thinking levels; a pick switches the session at once. An agent that
 *  offers neither, or an archived session: the pill alone. */
function AcpAgentPill({
  info,
  phone,
  frozen,
  config,
  onAgent,
}: {
  info: SessionInfo;
  phone: boolean;
  frozen: boolean;
  /** What the agent offered in its last session on the worker. */
  config?: AgentOption[];
  onAgent: (patch: AgentPatch) => Promise<boolean>;
}) {
  const btn = useRef<HTMLButtonElement>(null);
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  const name = info.acp_agent ?? 'ACP agent';
  const model = acpOption(info, config, 'model');
  const thought = acpOption(info, config, 'thought_level');
  const modelNow = model?.current ?? info.model;
  const label = modelNow ? `${name} · ${model ? valueName(model, modelNow) : modelNow}` : name;
  const title = `ACP agent ${name} of the worker${modelNow ? `, ${modelNow}` : ''}`;
  if (frozen || (!model && !thought)) {
    return (
      <span class="btn-model-pill" title={title}>
        <span class="pill-text">{label}</span>
      </span>
    );
  }
  const items: MenuEntry[] = [];
  if (model) {
    for (const v of model.values) {
      items.push({
        label: v.name || v.value,
        title: v.description,
        cls: 'btn-acp-model',
        checked: v.value === modelNow,
        onSelect: () => {
          if (v.value !== modelNow) void onAgent({ model: v.value });
        },
      });
    }
  }
  if (thought) {
    if (items.length) items.push('sep');
    const now = thought.current ?? info.agent_config?.thought_level;
    items.push({
      label: 'Thinking',
      cls: 'btn-acp-thinking',
      detail: now ? valueName(thought, now) : 'default',
      keepOpen: true,
      submenu: thought.values.map(
        (v): MenuEntry => ({
          label: v.name || v.value,
          title: v.description,
          cls: 'btn-acp-thought',
          checked: v.value === now,
          onSelect: () => {
            if (v.value !== now) void onAgent({ agent_config: { thought_level: v.value } });
          },
        }),
      ),
    });
  }
  return (
    <>
      <button
        ref={btn}
        type="button"
        class="btn-model-pill"
        title={title}
        aria-label={`Model: ${label}`}
        aria-haspopup="menu"
        aria-expanded={!!at}
        onClick={() => setAt(at ? null : underPill(btn.current))}
      >
        <span class="pill-text">{label}</span>
        <IconChevronDown size={10} />
      </button>
      {at && (
        <ContextMenu
          x={at.x}
          y={at.y}
          label="Model"
          anchor={btn.current}
          backdrop={phone}
          onClose={() => setAt(null)}
          items={items}
        />
      )}
    </>
  );
}

/** The `PATCH` of a model menu's choice: a Claude model leaves the provider the session runs on
 *  in the same `PATCH`. */
function agentPatch(info: SessionInfo, c: ModelChoice): AgentPatch {
  if ('provider' in c) return { provider_id: c.provider };
  return info.provider ? { provider_id: null, model: c.model ?? null } : { model: c.model ?? null };
}

export { vscodeHref } from './vscode';

/** The `seq` of the newest stored answer of the agent: it stays open when long answers fold. */
function newestAnswer(t: Timeline): number | undefined {
  const evs = t.events();
  for (let i = evs.length - 1; i >= 0; i--) {
    const e = evs[i];
    if (e.type === 'agent.message' && !e.payload.runtime) return e.seq;
  }
  return undefined;
}

/** "More": on a phone first where the session runs, "<worker> · <folder>" (the folder with its
 *  copy button; no worker while VS Code holds it, the state pill names it), then
 *  Retry; Schedules
 *  and Move to project… (neither for a room: it has no worker or folder; no move for an
 *  archived session), Folder rules (`rules`, T48) and Restart session. The title is renamed in
 *  place, the mode and the model are pills of the meta row, Pause stands by Stop; archiving is
 *  on the list's rows, restore and delete on the archive's (T50). Nothing to hold, no button. */
function MoreMenu({
  info,
  phone,
  worker,
  path,
  onRetry,
  onSchedules,
  onMove,
  rules,
  onRestart,
  files,
}: {
  info: SessionInfo;
  phone: boolean;
  /** On a phone, with the folder, where the session runs: the meta row has no room for them. */
  worker?: string;
  path?: string;
  /** On a phone "Retry" lives here, not in the crowded header. */
  onRetry?: () => void;
  onSchedules: () => void;
  /** "Move to project…": the session continues in another folder and project. */
  onMove: () => void;
  /** The rules screen of the session's folder and the folder, for the tooltip. */
  rules?: { href: string; path: string };
  /** "Restart session": the agent's process killed and started on the same history; absent
   *  where it may not be (`restartableSession`). */
  onRestart?: () => void;
  /** The search page's files of this session (SPEC 0.392); absent for a room. */
  files?: string;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const doc = box.current?.ownerDocument;
    if (!doc) return;
    const away = (e: Event) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false);
    doc.addEventListener('pointerdown', away);
    doc.addEventListener('keydown', esc);
    return () => {
      doc.removeEventListener('pointerdown', away);
      doc.removeEventListener('keydown', esc);
    };
  }, [open]);
  const facts = phone && (worker || path);
  const schedules = !info.room_mode;
  const move = !info.archived && !info.room_mode;
  if (!facts && !onRetry && !schedules && !move && !rules && !onRestart && !files) return null;
  const item = (cls: string, label: string, fn: () => void, title?: string) => (
    <button
      type="button"
      role="menuitem"
      class={`menu-item ${cls}`}
      title={title}
      onClick={() => {
        setOpen(false);
        fn();
      }}
    >
      {label}
    </button>
  );
  return (
    <div class="menu-box" ref={box}>
      <button
        type="button"
        class={`icon-btn ${phone ? 'icon-btn-round' : ''} btn-more`}
        aria-label="More"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <IconMore />
      </button>
      {open && (
        <div class="menu" role="menu">
          {facts && (
            <div class="menu-info">
              <div class="menu-info-row menu-place">
                <span class="mono">{[worker, path && homePath(path)].filter(Boolean).join(' · ')}</span>
                {path && <CopyButton text={path} label="Copy path" />}
              </div>
            </div>
          )}
          {onRetry && item('btn-retry', 'Retry', onRetry)}
          {schedules && item('btn-schedules', 'Schedules', onSchedules, 'Messages scheduled into this session')}
          {move && item('btn-move', 'Move to project…', onMove, 'Continue this session in another folder and project, on this machine or another')}
          {rules && (
            <a role="menuitem" class="menu-item btn-folder-rules" href={rules.href} title={`Rules for ${rules.path}`} onClick={() => setOpen(false)}>
              Folder rules
            </a>
          )}
          {onRestart && item('btn-restart', 'Restart session', onRestart, "The agent's process starts again on the same history")}
          {files && (
            <a role="menuitem" class="menu-item btn-session-files" href={files} title="Images, videos and files of this session" onClick={() => setOpen(false)}>
              Files in this session
            </a>
          )}
        </div>
      )}
    </div>
  );
}

/** The slash command being typed: the text is `/` and a name so far, nothing after it. */
export function commandQuery(text: string): string | undefined {
  return /^\/(\S*)$/.exec(text)?.[1];
}

/** The commands the popup offers for `text`: those starting with what is typed (ignoring
 *  case), or whose part after the first `:` does (`/bench` offers `hqc:bench`, a skill of the
 *  hub), in the runtime's order; none when the only one is typed in full already. */
export function matchCommands(commands: string[] | undefined, text: string): string[] {
  const q = commandQuery(text);
  if (q === undefined || !commands?.length) return [];
  const lq = q.toLowerCase();
  const out = commands.filter((c) => {
    const lc = c.toLowerCase();
    const colon = lc.indexOf(':');
    return lc.startsWith(lq) || (colon >= 0 && lc.slice(colon + 1).startsWith(lq));
  });
  return out.length === 1 && out[0] === q ? [] : out;
}

const coarse = typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches;

/** Images up to this size get a preview before sending. */
const PREVIEW_MAX = 10 * 1024 * 1024;

/** A file up to this size is read into memory before it is sent (see `toOutgoing`); a larger
 *  one is sent as it is, and the hub's own limit (`HQC_ARTIFACT_MAX_MB`) decides on it. */
const HELD_MAX = 100 * 1000 * 1000;

/** A pasted text of this many characters or lines, whichever comes first, becomes a file of the
 *  message instead of filling the field. */
const PASTE_FILE_CHARS = 4000;
const PASTE_FILE_LINES = 50;
const PASTED_NAME = 'pasted-text.txt';

/** The file a long pasted text goes as; null for one short enough for the field. */
export function pastedFile(text: string): File | null {
  if (text.length < PASTE_FILE_CHARS && text.split('\n').length < PASTE_FILE_LINES) return null;
  return new File([text], PASTED_NAME, { type: 'text/plain' });
}

/** A picked file, read into memory at once, with a `data:` preview for images (the CSP has
 *  no `blob:`). On an iPhone a HEIC file whose preview was read in full still went out cut
 *  off when the upload read it again ("incomplete multipart stream"), so the upload sends
 *  what was read here.
 *  A HEIC or HEIF image becomes a JPEG: the agent does not read HEIC. The browser draws it
 *  where it decodes it (Safari, any browser on an iPhone), libheif decodes it elsewhere. */
export async function toOutgoing(file: File): Promise<OutgoingFile> {
  let f: OutgoingFile = { file, name: file.name || 'file' };
  if (file.size <= HELD_MAX) {
    try {
      f.file = new Blob([await file.arrayBuffer()], { type: file.type });
    } catch {
      // Not readable: the upload fails and says so.
      return f;
    }
    if (/^image\/hei[cf]/i.test(file.type) || HEIC_NAME.test(f.name)) {
      const jpeg = (await toJpeg(f.file)) ?? (await heicToJpeg(f.file));
      if (jpeg) f = { file: jpeg, name: `${f.name.replace(HEIC_NAME, '')}.jpg` };
    }
  }
  // Also for one that comes back with a message taken back.
  if (f.name === PASTED_NAME) return { ...f, firstLine: (await f.file.text()).trim().split('\n')[0] };
  if (!f.file.type.startsWith('image/') || f.file.size > PREVIEW_MAX || typeof FileReader === 'undefined') return f;
  return { ...f, preview: await dataUrl(f.file) };
}

/** `b` drawn as a JPEG, or null where the browser does not decode it. */
async function toJpeg(b: Blob): Promise<Blob | null> {
  try {
    const src = await dataUrl(b);
    if (!src) return null;
    const img = new Image();
    img.src = src;
    await img.decode();
    const scale = Math.min(1, Math.sqrt(CANVAS_MAX / (img.naturalWidth * img.naturalHeight)));
    const c = document.createElement('canvas');
    c.width = Math.floor(img.naturalWidth * scale);
    c.height = Math.floor(img.naturalHeight * scale);
    c.getContext('2d')!.drawImage(img, 0, 0, c.width, c.height);
    const jpeg = await new Promise<Blob | null>((resolve) => c.toBlob(resolve, 'image/jpeg', 0.9));
    // iOS frees a canvas's memory only when it is collected.
    c.width = c.height = 0;
    return jpeg;
  } catch {
    return null;
  }
}

/** A line of the field's text on a phone, px: 14 px at a line height of 1.5 (`.composer-input`
 *  and `.composer-mirror` in styles.css). */
const PHONE_LINE = 21;

export function Composer({
  onSend,
  placeholder,
  phone = false,
  commands,
  commandInfo,
  files = [],
  reading = 0,
  onFiles = () => {},
  onRemove = () => {},
  onDraw,
  insertQuote,
  quoteSelection,
  quoteKey = null,
  insertText,
  initial = '',
  onDraft,
  draftKept = false,
  recall = [],
  autoFocus = false,
  wait,
  giveSecret,
  vaultEntries,
  quick,
  onCompactSend,
  voice,
  dictationStopPhrase = '',
  onNotice,
}: {
  /** What is sent. A promise it returns that is rejected puts the text back into the field (a
   *  side question the hub refused). `afterTurn`: sent with Ctrl+Enter or ⌘Enter, which asks
   *  for the message after the running turn. */
  onSend: (text: string, afterTurn?: boolean) => void | Promise<unknown>;
  placeholder?: string;
  phone?: boolean;
  /** The runtime's slash commands: `/` at the start of the text opens a list of them. */
  commands?: string[];
  /** What the runtime says of each command, shown beside it in the list. */
  commandInfo?: SlashCommand[];
  files?: OutgoingFile[];
  /** Files picked and still being read: nothing is sent until they are in `files`. */
  reading?: number;
  onFiles?: (files: FileList | File[]) => void;
  onRemove?: (index: number) => void;
  /** An attached image was pressed, to draw over it. */
  onDraw?: (file: OutgoingFile) => void;
  /** Set here to a function that puts a quote of the feed into the message (`withQuote`),
   *  focused, the caret at its end. */
  insertQuote?: { current: ((text: string) => void) | null };
  /** The chat's selection: with it set, "Quote" shows over the field's right end while the chat
   *  holds a selection to quote, and a press puts the text in as `insertQuote` does. */
  quoteSelection?: QuoteSelection;
  /** The key of Quote, named in its tooltip. */
  quoteKey?: Key | null;
  /** Set here to a function that adds a text to the message (`withText`), focused, the caret at
   *  its end: a message the user took back. */
  insertText?: { current: ((text: string) => void) | null };
  /** The text not sent last time (a draft), and where every change of it goes. */
  initial?: string;
  onDraft?: (text: string) => void;
  /** The draft is stored where a reload leaves it (the chat's, in `app.setDraft`): the page's
   *  reload does not wait for this field's text (`data-kept`, `unsavedInput`). */
  draftKept?: boolean;
  /** The owner's own messages of the session, newest first: ArrowUp in the empty field puts them
   *  in one by one (as a shell's history), ArrowDown goes back to newer ones and to the empty
   *  field. Not on a phone. */
  recall?: string[];
  /** The caret in the field when it is shown with this set, or when this turns on. */
  autoFocus?: boolean;
  /** Sending waits for this (a new session being created): send is disabled with it as its
   *  title, Enter sends nothing, the text stays. */
  wait?: string;
  /** The key beside attach (SPEC 0.147), which turns the composer into the key mode: only where
   *  the session's worker takes secrets. The answer's `note` goes after the text, in the message
   *  sent with it; the value goes nowhere else. */
  giveSecret?: (f: SecretFields) => Promise<SecretGiven>;
  /** The entries of the worker's Vaultwarden: with it the key mode has a Vaultwarden tab. */
  vaultEntries?: () => Promise<VaultEntry[]>;
  /** The quick messages (the user's own, then the project's): a button beside the field opens
   *  them, one press of a message sends it (`send`) and leaves the field's text and files as they
   *  are. `settingsHref` is where the user's own list is edited, `projectSettingsHref` the
   *  project's. */
  quick?: {
    messages: string[];
    send: (text: string) => void;
    refresh: () => void;
    settingsHref: string;
    projectSettingsHref: string;
  };
  /** "Compact and send" before Send (SPEC 0.316), set while the session's prompt cache has run
   *  out: the conversation is compacted, then the text goes. Not for a text that starts with
   *  `/`, which is a command and not a message. */
  onCompactSend?: (text: string) => void;
  /** Voice input (SPEC 0.318): the hub's (`Me.voice_input`), with it a microphone button beside
   *  attach, where the browser can capture one. What is said goes into the text at the caret
   *  where the dictation began, and the text is read-only meanwhile. */
  voice?: VoiceInput;
  /** The phrase that ends a dictation when it is said (`Me.dictation_stop_phrase`); empty: off.
   *  The dictation stops and what was said before the phrase is sent. */
  dictationStopPhrase?: string;
  /** Why a dictation failed, for the chat's notice. */
  onNotice?: (message: string) => void;
}) {
  const [text, setText] = useState(initial);
  // Where ArrowUp went in `recall`, while the field shows that message unchanged.
  const walk = useRef<number | null>(null);
  const typed = useRef(false);
  useEffect(() => {
    // Not the draft it opened with: that one is kept already. Nor a message recalled and not
    // edited: the draft stays the empty one the walk began at.
    if (typed.current && walk.current === null) onDraft?.(text);
    typed.current = true;
  }, [text]);
  const area = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (!autoFocus) return;
    // Not away from where the user went while the chat loaded: another field (the project
    // search), a menu, the session column slid out over the chat.
    const doc = area.current?.ownerDocument;
    const at = doc?.activeElement as HTMLElement | null | undefined;
    const field = at && at !== area.current && (at.tagName === 'INPUT' || at.tagName === 'TEXTAREA' || at.tagName === 'SELECT' || at.isContentEditable);
    if (field || doc?.querySelector('[role="menu"], .sidebar-slide')) return;
    area.current?.focus();
  }, [autoFocus]);
  const caretToEnd = useRef(false);
  // Shift is down with Ctrl or Cmd, so a paste now is the browser's "paste as plain text"
  // (Ctrl+Shift+V, Cmd+Shift+V, Safari's Cmd+Option+Shift+V), which goes into the text whatever
  // its size. Shift alone does not count: an iPhone's keyboard reports it down whenever it is
  // about to write a capital letter, and with Insert it is the ordinary paste.
  const pasteAsText = useRef(false);
  const noteKeys = (e: KeyboardEvent) => {
    pasteAsText.current = e.shiftKey && (e.ctrlKey || e.metaKey);
  };
  const putQuote = (q: string) => {
    caretToEnd.current = true;
    setText((cur) => withQuote(cur, q));
    area.current?.focus();
  };
  useEffect(() => {
    if (!insertQuote) return;
    insertQuote.current = putQuote;
    return () => {
      insertQuote.current = null;
    };
  }, [insertQuote]);
  useEffect(() => {
    if (!insertText) return;
    insertText.current = (t) => {
      caretToEnd.current = true;
      setText((cur) => withText(cur, t));
      area.current?.focus();
    };
    return () => {
      insertText.current = null;
    };
  }, [insertText]);
  const canVoice = voice && canDictate();
  const [voiceState, setVoiceState] = useState<VoiceState>('idle');
  const dictation = useRef<Dictation | null>(null);
  // Where the dictation began in the field, what was in the field then, and how long the words
  // put in so far are; and where the caret goes when the field is editable again. Only the
  // words' range is replaced by the next ones: text that reached the field meanwhile stays.
  const dictated = useRef({ base: '', start: 0, len: 0, end: null as number | null });
  // What was said so far, whole, and the phrase that ends the dictation, as they were when it
  // began.
  const said = useRef('');
  const stopPhrase = useRef('');
  // The dictation sends the field when it ends: with `done` after Send, at once after the stop
  // phrase. The ref is what the callbacks read; the state shows it on Send.
  const sendMark = useRef(false);
  const [sendWhenDone, setSendWhenDone] = useState(false);
  const markSend = (on: boolean) => {
    sendMark.current = on;
    setSendWhenDone(on);
  };
  // The dictation failed: its end sends nothing, whatever its words hold.
  const failed = useRef(false);
  // The wait for the words to stay as they are with the stop phrase at their end.
  const settle = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  /** The field's text with the dictation's words replaced by `words` at their range, as an
   *  update of the text, and records the words' new range in `dictated`. The spaces around the
   *  words are as the field was when the dictation began. */
  const putSaid = (words: string) => {
    const at = dictated.current;
    const r = insertSaid(at.base, at.start, words);
    const piece = r.text.slice(at.start, r.text.length - (at.base.length - at.start));
    const prev = at.len;
    at.len = piece.length;
    at.end = r.caret;
    return (cur: string) => cur.slice(0, at.start) + piece + cur.slice(at.start + prev);
  };
  const toggleDictation = () => {
    if (dictation.current) return dictation.current.stop();
    if (!voice) return;
    const el = area.current;
    walk.current = null;
    dictated.current = { base: text, start: el ? el.selectionStart : text.length, len: 0, end: null };
    said.current = '';
    stopPhrase.current = dictationStopPhrase.trim();
    failed.current = false;
    markSend(false);
    const d = (dictation.current = new Dictation({
      sampleRate: voice.sample_rate,
      onText: (words) => {
        said.current = words;
        setText(putSaid(words));
        // The phrase is looked for in the words only, not in the text that was in the field. A
        // phrase with a character after it counts at once; one at the very end of the words may
        // be the start of a longer word, and counts once the words have stayed as they are.
        clearTimeout(settle.current);
        if (!stopPhrase.current) return;
        // The phrase ends the dictation at once: the recognizer is not waited for, since what it
        // says after the phrase is cut anyway. The microphone and the socket are dropped, and the
        // idle effect cuts the words at the phrase and sends the field.
        const stopNow = () => {
          markSend(true);
          d.abort();
          if (dictation.current === d) dictation.current = null;
          setVoiceState('idle');
        };
        if (stopPhraseClosed(words, stopPhrase.current)) stopNow();
        else if (findStopPhrase(words, stopPhrase.current) >= 0) settle.current = setTimeout(stopNow, STOP_PHRASE_SETTLE_MS);
      },
      onState: (st) => {
        if (st === 'idle') clearTimeout(settle.current);
        if (st === 'idle' && dictation.current === d) dictation.current = null;
        setVoiceState(st);
      },
      onError: (reason) => {
        clearTimeout(settle.current);
        failed.current = true;
        markSend(false);
        onNotice?.(`Voice input failed: ${reason}`);
      },
    }));
    void d.start();
  };
  useEffect(
    () => () => {
      clearTimeout(settle.current);
      dictation.current?.abort();
    },
    [],
  );
  useEffect(() => {
    if (voiceState !== 'idle') return;
    const caret = dictated.current.end;
    dictated.current.end = null;
    // The stop phrase in the final words sends them also when the dictation was stopped by hand
    // before the phrase at their end had stayed for its second.
    if (!failed.current && stopPhrase.current && findStopPhrase(said.current, stopPhrase.current) >= 0) sendMark.current = true;
    if (sendMark.current) {
      // The dictation ended, with `done` or at the stop phrase: the words stop at the phrase, and
      // the field goes.
      markSend(false);
      const cut = stopPhrase.current ? cutStopPhrase(said.current, stopPhrase.current) : said.current;
      let final = text;
      if (caret !== null && cut !== said.current) {
        final = putSaid(cut)(text);
        dictated.current.end = null;
      }
      if (!wait && reading === 0 && (final.trim() !== '' || files.length > 0)) return deliver(final, true);
      // Nothing to send (the phrase was the first thing said) or a send that is held: the field
      // keeps what is left.
      caretToEnd.current = true;
      setText(final);
      area.current?.focus();
      return;
    }
    // The dictation ended: the field is editable, the caret after what was said.
    if (caret === null) return;
    area.current?.focus();
    area.current?.setSelectionRange(caret, caret);
  }, [voiceState]);
  const picker = useRef<HTMLInputElement>(null);
  const secret = useKeyMode({ give: giveSecret, vaultEntries });
  // The caret goes back to the field once the key mode is gone and the field shows again.
  const refocus = useRef(false);
  useEffect(() => {
    if (secret.open || !refocus.current) return;
    refocus.current = false;
    area.current?.focus();
  }, [secret.open]);
  const leaveKey = () => {
    // A give in flight is not taken back: the mode stays until it ends.
    if (secret.busy) return;
    refocus.current = true;
    secret.close();
  };
  // While the dictation runs Send is on with nothing in the field yet: the words that come count.
  const dictating = voiceState === 'recording' || voiceState === 'finishing';
  // In the key mode the secret decides: the message may be only the note.
  const canSend =
    !wait && reading === 0 && !sendWhenDone && (secret.open ? secret.ready && !secret.busy : text.trim() !== '' || files.length > 0 || dictating);
  // "Compact and send" shows for a message and not for a slash command. A boolean of its own, since
  // the layout effects below measure the column it stands in.
  const compactShown = !!onCompactSend && canSend && !secret.open && voiceState === 'idle' && !isSlashCommand(text);
  // The slash command popup (T27): the matches, the highlighted one, and the text Esc closed
  // it at (typing on reopens it).
  const [pick, setPick] = useState(0);
  const [closedAt, setClosedAt] = useState<string | null>(null);
  const matches = closedAt === text ? [] : matchCommands(commands, text);
  const about = useMemo(() => new Map((commandInfo ?? []).map((c) => [c.name, c])), [commandInfo]);
  // Not in the key mode: there the field is hidden, and the secret's own popups use the place.
  const popup = !secret.open && matches.length > 0;
  const active = Math.min(pick, matches.length - 1);
  const list = useRef<HTMLUListElement>(null);
  useLayoutEffect(() => {
    list.current?.children[active]?.scrollIntoView?.({ block: 'nearest' });
  }, [active, popup]);
  const [quickOpen, setQuickOpen] = useState(false);
  const quickList = useRef<HTMLUListElement>(null);
  const quickButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!quickOpen) return;
    const doc = area.current?.ownerDocument ?? document;
    const away = (e: PointerEvent) => {
      const t = e.target as Node;
      if (!quickList.current?.contains(t) && !quickButton.current?.contains(t)) setQuickOpen(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      // A message of the list had the focus: it goes with the list, back to the opener.
      if (quickList.current?.contains(doc.activeElement)) quickButton.current?.focus();
      setQuickOpen(false);
    };
    doc.addEventListener('pointerdown', away);
    doc.addEventListener('keydown', esc, true);
    return () => {
      doc.removeEventListener('pointerdown', away);
      doc.removeEventListener('keydown', esc, true);
    };
  }, [quickOpen]);
  // In the key mode Esc aimed at the composer or the page leaves the mode, unless the key is
  // already taken, the quick messages are open, or a menu or dialog stands above the chat (Esc is
  // theirs). Enter aimed at the page, where the focus sits when a control that was disabled lets
  // it go, is swallowed: a request card in the feed does not take it for Allow. Enter on a
  // control of the composer is left to it; the key mode's tabs and «Choose a key», which a
  // request card would take it from, handle it themselves.
  useEffect(() => {
    if (!secret.open) return;
    const doc = area.current?.ownerDocument ?? document;
    const key = (e: KeyboardEvent) => {
      if ((e.key !== 'Escape' && e.key !== 'Enter') || e.defaultPrevented || e.isComposing) return;
      const at = e.target as Node;
      const onPage = at === doc.body || at === doc.documentElement;
      if (e.key === 'Enter') {
        if (onPage) e.preventDefault();
        return;
      }
      const form = area.current?.closest('form');
      if (!(onPage || form?.contains(at))) return;
      if (quickOpen || [...doc.querySelectorAll(OPEN_POPUP)].some((m) => !form?.contains(m))) return;
      e.preventDefault();
      e.stopPropagation();
      leaveKey();
    };
    doc.addEventListener('keydown', key, true);
    return () => doc.removeEventListener('keydown', key, true);
  }, [secret.open, secret.busy, quickOpen]);
  const edit = (t: string) => {
    // Typing makes a recalled message an ordinary draft.
    walk.current = null;
    // In the same update as the text: a key right after typing moves from the first match.
    setPick(0);
    setText(t);
    // Typing is for the slash popup now: the two are never open together.
    setQuickOpen(false);
  };
  const toggleQuick = () => {
    // Opening hides the slash popup until the text changes.
    setClosedAt(text);
    // The list on show is the one kept here; what another device changed comes with the answer.
    if (!quickOpen) quick?.refresh();
    setQuickOpen(!quickOpen);
  };
  const insert = (c: string) => {
    edit(`/${c} `);
    setClosedAt(null);
    area.current?.focus();
  };
  /** `pressed`: sent by the Send button, not by Enter. `compact`: by Compact and send.
   *  `afterTurn`: by Ctrl+Enter or ⌘Enter. */
  const submit = (pressed = false, compact = false, afterTurn = false) => {
    if (!canSend) return;
    if (secret.open) {
      void sendSecret(pressed, afterTurn);
      return;
    }
    const d = dictation.current;
    if (d) {
      // Send during a dictation: it stops, and the field goes when it ends with `done`. Before
      // the microphone's first sound nothing was heard, and the stop is a cancel: the field goes
      // as it is.
      if (voiceState === 'recording' || voiceState === 'finishing') {
        markSend(true);
        if (voiceState === 'recording') d.stop();
        return;
      }
      d.stop();
    }
    deliver(text, pressed, compact, afterTurn);
  };
  /** Gives the secret, then sends the text with the note of it after: the note stands where the
   *  text ends, on its line. A refused secret stays in the key mode, with its error. */
  const sendSecret = async (pressed: boolean, afterTurn: boolean) => {
    refocus.current = !(phone && pressed);
    const note = await secret.give();
    if (note === null) {
      refocus.current = false;
      return;
    }
    deliver(`${text.trimEnd()}${text.trim() ? ' ' : ''}${note}`, pressed, false, afterTurn);
  };
  /** Sends `all`, the field's text. */
  const deliver = (all: string, pressed = false, compact = false, afterTurn = false) => {
    const sent = all.trim();
    walk.current = null;
    const refused = compact ? onCompactSend?.(sent) : afterTurn ? onSend(sent, true) : onSend(sent);
    setText('');
    // A phone's Send takes the focus from the field, and the keyboard goes down to show the
    // chat; Enter, and Send on a computer, leave the caret for the next message.
    if (phone && pressed) area.current?.blur();
    else area.current?.focus();
    refused?.catch(() => {
      // What was typed since stays, after the text that came back.
      caretToEnd.current = true;
      setText((cur) => (cur.trim() ? `${sent}\n${cur}` : sent));
      area.current?.focus();
    });
  };
  // A phone's composer is a row while the text is short and a column (attach, the microphone,
  // and with four lines the key, Compact when shown, stand over send) once it takes two lines.
  // The shape comes from a hidden mirror of the field, measured always at the column's width:
  // measuring the field itself would flip the shape back as soon as the column made the text
  // shorter.
  const [shape, setShape] = useState<'row' | 'col' | 'col-key'>('row');
  const rowEl = useRef<HTMLDivElement>(null);
  const mirror = useRef<HTMLTextAreaElement>(null);
  const stackEl = useRef<HTMLDivElement>(null);
  // The row's width: a turned phone measures the lines again (a height change of the row, as the
  // text grows, keeps the same width and renders nothing).
  const [rowWidth, setRowWidth] = useState(0);
  useEffect(() => {
    const r = rowEl.current;
    if (!phone || !r || typeof ResizeObserver === 'undefined') return;
    const o = new ResizeObserver(() => setRowWidth(r.clientWidth));
    o.observe(r);
    return () => o.disconnect();
  }, [phone]);
  useLayoutEffect(() => {
    const m = mirror.current;
    const r = rowEl.current;
    if (!phone || !m || !r) return setShape('row');
    let n = 0;
    m.value = text;
    if (text !== '') {
      // The column's field: the row less the stack (send's 40 px) and its gap (4 px).
      m.style.width = `${r.clientWidth - 44}px`;
      n = Math.max(1, Math.round(m.scrollHeight / PHONE_LINE));
    }
    setShape(n >= 4 && giveSecret ? 'col-key' : n >= 2 ? 'col' : 'row');
  }, [text, phone, !!giveSecret, rowWidth]);
  useLayoutEffect(() => {
    const el = area.current;
    // Hidden in the key mode: there is nothing to measure.
    if (!el || secret.open) return;
    // The form keeps its height while the field is measured at one line: a composer shorter
    // for that moment let the feed above clamp its scroll, and the feed's bottom went under the
    // composer on every key. It is held a pixel above its height, from the computed height and
    // not `offsetHeight`, which is rounded (by more than a pixel at a page zoom of 0.7 in
    // WebKit): held at `offsetHeight`, a form of 153.21 px (a page zoom of 0.9) is 0.21 px
    // shorter for that moment, and WebKit clamps the feed's scroll by a pixel on the keys where
    // that crosses a pixel of the feed's height. The computed height set back as a min-height can
    // come out a fraction of a pixel short at a page zoom (0.7), hence the pixel over it. A
    // taller form only shortens the feed, which clamps nothing.
    const form = el.form;
    if (form) form.style.minHeight = `${parseFloat(getComputedStyle(form).height) + 1}px`;
    // One line keeps the stylesheet's height, which follows the look (applied after this first
    // runs); more lines set it.
    el.style.height = '';
    el.style.paddingTop = el.style.paddingBottom = '';
    const stack = stackEl.current;
    if (stack) {
      // A text shorter than the stack beside it (two lines; four with the key in it) sits in the
      // middle of it.
      const css = getComputedStyle(el);
      const pad = parseFloat(css.paddingTop) + parseFloat(css.paddingBottom);
      const content = el.scrollHeight - pad;
      if (content + pad < stack.offsetHeight) el.style.paddingTop = el.style.paddingBottom = `${(stack.offsetHeight - content) / 2}px`;
    }
    if (el.scrollHeight > el.clientHeight) el.style.height = `${Math.min(el.scrollHeight, 200)}px`;
    if (form) form.style.minHeight = '';
    if (caretToEnd.current) {
      caretToEnd.current = false;
      el.setSelectionRange(el.value.length, el.value.length);
      el.scrollTop = el.scrollHeight;
    }
    if (dictation.current && dictated.current.end !== null) {
      // The words being said stay in sight as they come: the field scrolls so that their end is
      // its last line, also when they go in before other text. A value set by script (Preact puts
      // each new text in) does not scroll the field to the caret the way typing does, so a field
      // at its full height would stay where it was while the words go on below it. Where their
      // end's line is: the field's own scroll height with only the text up to it in it, for that
      // moment. The caret goes to the end of the text with it, as it does with each value Preact
      // sets; the field is read-only until the dictation ends (`done`, an error, a cancel), which
      // puts the caret after the words.
      const value = el.value;
      const end = Math.min(dictated.current.end, value.length);
      if (end < value.length) el.value = value.slice(0, end);
      const bottom = el.scrollHeight;
      if (end < value.length) el.value = value;
      el.scrollTop = bottom - el.clientHeight;
    }
  }, [text, shape, rowWidth, compactShown, secret.open]);
  const attach = (
    <button
      key="attach"
      type="button"
      class="icon-btn btn-attach"
      aria-label="Attach files"
      title="Attach files"
      onClick={() => picker.current?.click()}
    >
      <IconAttach />
    </button>
  );
  const micButton = canVoice && (
    <button
      key="mic"
      type="button"
      class={`icon-btn btn-mic ${voiceState === 'starting' ? 'is-starting' : ''} ${voiceState === 'recording' ? 'is-recording' : ''} ${voiceState === 'finishing' ? 'is-finishing' : ''}`}
      aria-label={voiceState === 'recording' ? 'Stop dictation' : voiceState === 'starting' ? 'Cancel dictation' : voiceState === 'finishing' ? 'Finishing dictation' : 'Dictate'}
      title={voiceState === 'recording' ? 'Stop dictation' : voiceState === 'starting' ? 'Cancel dictation' : voiceState === 'finishing' ? 'Finishing dictation…' : 'Dictate the message'}
      aria-pressed={voiceState === 'recording'}
      aria-busy={voiceState === 'starting' || voiceState === 'finishing'}
      disabled={voiceState === 'finishing' || secret.open}
      onClick={toggleDictation}
    >
      {voiceState === 'recording' ? <span class="mic-dot" aria-hidden="true" /> : <IconMic />}
    </button>
  );
  const secretButton = giveSecret && (
    <button
      key="secret"
      type="button"
      class={`icon-btn btn-secret ${secret.open ? 'is-on' : ''}`}
      aria-label="Secret for the agent"
      title="Give the agent a password or an ssh key"
      aria-pressed={secret.open}
      disabled={secret.busy || (!secret.open && voiceState !== 'idle')}
      onClick={() => (secret.open ? leaveKey() : secret.enter())}
    >
      <IconKey />
    </button>
  );
  const quickButtonEl = quick && (
    <button
      key="bolt"
      ref={quickButton}
      type="button"
      class={`icon-btn btn-quick ${quickOpen ? 'is-on' : ''}`}
      aria-label="Quick messages"
      title="Quick messages"
      aria-expanded={quickOpen}
      aria-controls={quickOpen ? 'composer-quick' : undefined}
      onClick={toggleQuick}
    >
      <IconBolt />
    </button>
  );
  const compactButton = compactShown && (
    <button
      key="compact"
      type="button"
      class="icon-btn btn-compact"
      aria-label="Compact and send"
      title="Compact the conversation, then send: the prompt cache has expired, and a plain message would write the whole context to it again"
      onClick={() => submit(true, true)}
    >
      <IconCompact />
    </button>
  );
  const send = (
    <button
      key="send"
      type="submit"
      class="btn-send"
      aria-label="Send"
      aria-busy={sendWhenDone}
      title={sendWhenDone ? 'Sending when dictation ends…' : (wait ?? 'Send')}
      disabled={!canSend}
    >
      <IconSend />
    </button>
  );
  const textarea = (
    <textarea
      key="area"
      ref={area}
      class="composer-input"
      aria-label="Message"
      aria-autocomplete={commands?.length ? 'list' : undefined}
      aria-expanded={commands?.length ? popup : undefined}
      aria-controls={popup ? 'composer-commands' : undefined}
      aria-activedescendant={popup ? `composer-command-${active}` : undefined}
      data-kept={draftKept ? '' : undefined}
      rows={1}
      placeholder={placeholder ?? (phone ? 'Message' : 'Message · Enter to send, Shift+Enter for a new line')}
      value={text}
      readOnly={voiceState !== 'idle'}
      hidden={secret.open}
      onInput={(e) => edit((e.currentTarget as HTMLTextAreaElement).value)}
      onPaste={(e) => {
        const pasted = [...(e.clipboardData?.files ?? [])];
        // While dictating the field takes no text.
        if (pasted.length === 0 && !pasteAsText.current && voiceState === 'idle') {
          const long = pastedFile(e.clipboardData?.getData('text/plain') ?? '');
          if (long) pasted.push(long);
        }
        if (pasted.length === 0) return;
        e.preventDefault();
        onFiles(pasted);
      }}
      // The keys may come up in another tab (Ctrl+Shift+Tab).
      onBlur={() => (pasteAsText.current = false)}
      onKeyUp={noteKeys}
      onKeyDown={(e) => {
        noteKeys(e);
        // While dictating the field is the dictation's: readOnly stops typing, and no key may
        // recall a message, take a command from the list or send in its place.
        if (voiceState !== 'idle') return;
        if (popup) {
          const n = matches.length;
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            setPick((active + (e.key === 'ArrowDown' ? 1 : n - 1)) % n);
            return;
          }
          if ((e.key === 'Tab' || e.key === 'Enter') && !e.shiftKey && !e.isComposing) {
            e.preventDefault();
            insert(matches[active]);
            return;
          }
          if (e.key === 'Escape') {
            e.preventDefault();
            e.stopPropagation();
            setClosedAt(text);
            return;
          }
        }
        if (
          (e.key === 'ArrowUp' || e.key === 'ArrowDown') &&
          !coarse &&
          !quickOpen &&
          !e.isComposing &&
          !(e.shiftKey || e.altKey || e.ctrlKey || e.metaKey)
        ) {
          const el = e.currentTarget as HTMLTextAreaElement;
          const at = walk.current;
          const up = e.key === 'ArrowUp';
          // A recalled message of several lines: the keys move the caret through its lines, and
          // walk on from its first line up or its last line down.
          const edge = up ? !text.slice(0, el.selectionStart).includes('\n') : !text.slice(el.selectionEnd).includes('\n');
          const next = at === null ? (up && text === '' && files.length === 0 && reading === 0 ? 0 : null) : edge ? at + (up ? 1 : -1) : null;
          if (next !== null && next < recall.length) {
            e.preventDefault();
            walk.current = next < 0 ? null : next;
            caretToEnd.current = true;
            const t = next < 0 ? '' : recall[next];
            // A recalled `/command` does not open the commands' list: the keys keep walking.
            setClosedAt(t);
            setText(t);
            return;
          }
        }
        // On a phone Enter is a newline; on desktop Enter sends, Shift+Enter is a newline, and
        // Ctrl+Enter or ⌘Enter sends for after the turn.
        if (e.key === 'Enter' && !e.shiftKey && !coarse && !e.isComposing) {
          e.preventDefault();
          submit(false, false, e.ctrlKey || e.metaKey);
        }
      }}
    />
  );
  // On a phone the bolt stands in the row only while there is nothing to send: a quick message
  // makes sense for an empty field.
  const nothingToSend = text.trim() === '' && files.length === 0 && reading === 0;
  const quote = quoteSelection?.shown && (
    <button
      key="quote"
      type="button"
      class="btn-quote"
      title={withKey('Quote the selected text into the message', quoteKey)}
      // The press takes the text before it clears the selection; the form's mousedown keeps the
      // field's focus and the selection. The pointerdown is not cancelled: that would take from iOS
      // the mousedown that presses a tap whose end iOS keeps (taps.ts).
      onPointerDown={() => quoteSelection.press()}
      onClick={() => {
        const q = quoteSelection.text();
        if (q) putQuote(q);
        document.getSelection()?.removeAllRanges();
        quoteSelection.release();
      }}
    >
      Quote
    </button>
  );
  const keyTabs = secret.open && <KeyTabs key="tabs" mode={secret} vault={!!vaultEntries} />;
  // The draft as it is, with what the secret needs right after it, in place of the field.
  const keyBox = secret.open && (
    <div key="draft" class="composer-draft">
      {text && <span class="composer-draft-text">{text}</span>}
      <KeyControl mode={secret} onEnter={(afterTurn) => submit(false, false, afterTurn)} />
    </div>
  );
  return (
    <div class="composer-wrap">
      <form
        class={`composer ${phone ? 'composer-phone' : ''}`}
        // A press on a button of the composer (send, attach, remove a file) leaves the focus in
        // the field: on a phone the field losing it drops the keyboard and the composer grows by
        // the home indicator's room at once, and the tap's click then lands under the button.
        // Send on a phone takes the focus itself, once the message is sent (`submit`).
        onMouseDown={(e) => {
          if ((e.target as Element).closest('button')) e.preventDefault();
        }}
        onSubmit={(e) => {
          e.preventDefault();
          submit(true);
        }}
      >
        {/* On a phone the tabs are a row of their own; on a computer they stand in the row. */}
        {phone && keyTabs}
        {popup && (
          <ul class="cmd-popup" id="composer-commands" role="listbox" aria-label="Commands" ref={list}>
            {matches.map((c, i) => (
              <li
                key={c}
                id={`composer-command-${i}`}
                role="option"
                aria-selected={i === active}
                class={`cmd-item ${i === active ? 'is-active' : ''}`}
                // Keep the focus (and a phone's keyboard) in the field.
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => insert(c)}
              >
                <span class="cmd-slash">/</span>
                {c}
                {about.get(c)?.argument_hint && <span class="cmd-args">{about.get(c)?.argument_hint}</span>}
                {about.get(c)?.description && <span class="cmd-desc">{about.get(c)?.description}</span>}
              </li>
            ))}
          </ul>
        )}
        {secret.open && <div class="secret-popups" ref={secret.setHost} />}
        {quick && quickOpen && (
          <ul class="cmd-popup quick-popup" id="composer-quick" aria-label="Quick messages" ref={quickList}>
            {quick.messages.map((m, i) => (
              <li key={i}>
                <button
                  type="button"
                  class="cmd-item quick-item"
                  title={m}
                  onClick={() => {
                    quick.send(m);
                    setQuickOpen(false);
                  }}
                >
                  {m.trim().split('\n')[0]}
                </button>
              </li>
            ))}
            <li class="quick-edit">
              {quick.messages.length === 0 ? (
                <>
                  No quick messages yet — add them in <a href={quick.settingsHref}>Settings</a> or in{' '}
                  <a href={quick.projectSettingsHref}>project settings</a>
                </>
              ) : (
                <>
                  Edit quick messages: <a href={quick.settingsHref}>all projects</a> ·{' '}
                  <a href={quick.projectSettingsHref}>this project</a>
                </>
              )}
            </li>
          </ul>
        )}
        {(files.length > 0 || reading > 0) && (
          <div class="composer-files">
            {reading > 0 && (
              <span class="attachment-chip muted">
                reading {reading} {reading === 1 ? 'file' : 'files'}…
              </span>
            )}
            {files.map((f, i) => (
              <span key={i} class="composer-file">
                {f.preview ? (
                  <button type="button" class="composer-file-draw" aria-label={`Draw on ${f.name}`} onClick={() => onDraw?.(f)}>
                    <img class="attachment-thumb" src={f.preview} alt={f.name} title={f.name} />
                  </button>
                ) : (
                  <span class="attachment-chip" title={f.firstLine}>
                    {f.firstLine ? <span class="attachment-first-line">{f.firstLine}</span> : f.name}{' '}
                    <span class="muted">{formatSize(f.file.size)}</span>
                  </span>
                )}
                <button type="button" class="composer-file-remove" aria-label={`Remove ${f.name}`} onClick={() => onRemove(i)}>
                  ×
                </button>
              </span>
            ))}
          </div>
        )}
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            const el = e.currentTarget as HTMLInputElement;
            if (el.files) onFiles(el.files);
            el.value = '';
          }}
        />
        {/* One row: attach, the field (growing with its lines), send; on a phone a column of
            buttons beside a text of two lines and more. */}
        <div class={`composer-row${compactShown && !(phone && shape !== 'row') ? ' has-compact' : ''}`} ref={rowEl}>
          {phone && shape !== 'row' ? (
            <>
              {shape === 'col' && secretButton}
              {textarea}
              {keyBox}
              {quote}
              <div key="stack" class="composer-stack" ref={stackEl}>
                {shape === 'col-key' && secretButton}
                {attach}
                {micButton}
                {compactButton}
                {send}
              </div>
            </>
          ) : (
            <>
              {attach}
              {micButton}
              {secretButton}
              {(!phone || nothingToSend) && quickButtonEl}
              {!phone && keyTabs}
              {textarea}
              {keyBox}
              {quote}
              {compactButton}
              {send}
            </>
          )}
          {phone && (
            <textarea key="mirror" ref={mirror} class="composer-mirror" aria-hidden="true" tabIndex={-1} readOnly rows={1} />
          )}
        </div>
        {secret.open && secret.error && <div class="error-text composer-key-error">{secret.error}</div>}
      </form>
    </div>
  );
}

/** The texts the owner typed in the session (`human`, SPEC §4), stored or not yet, newest first;
 *  not their reactions (SPEC 0.303). */
function ownMessages(t: Timeline): string[] {
  const out: string[] = [];
  for (const e of t.events()) if (e.type === 'user.message' && e.payload.human && !e.payload.reaction && e.payload.text.trim()) out.push(e.payload.text);
  for (const it of t.items()) if (it.kind === 'pending' && !it.pending.reaction && it.pending.text.trim()) out.push(it.pending.text);
  return out.reverse();
}

/** Index of the first block to render: the first that starts at or after `from`. Blocks
 *  without a `seq` (messages not stored yet) come last and always render. */
function firstShown(blocks: ReturnType<typeof buildFeed>, from: number): number {
  const i = blocks.findIndex((b) => (blockSeq(b) ?? Infinity) >= from);
  // No block starts at `from` any more: an older page joined the block that did to the events
  // before it (a group of calls the page's edge cut), and the block before holds it now.
  if (i > 0 && (blockSeq(blocks[i]) ?? from) > from) return i - 1;
  return i < 0 ? blocks.length : i;
}

/** Index of the first of the last blocks that are inputs come while the text being written now
 *  was (`during_text`, stored after the last event that ended a text or a thinking), inputs
 *  waiting for a turn of their own (`queued`, still `pending`) or messages not stored yet, and
 *  the thinking being written above them. An input the agent took after some of its work
 *  (`joined_after`) is not among them: it stands where the agent took it, before the text began. */
function underText(blocks: ReturnType<typeof buildFeed>, t: Timeline): number {
  const evs = t.events();
  let ended = 0;
  for (let i = evs.length - 1; i >= 0; i--) {
    const e = evs[i];
    if (e.type === 'agent.message' || e.type === 'agent.thinking' || (e.type === 'status' && e.payload.state !== 'running')) {
      ended = e.seq!;
      break;
    }
  }
  let i = blocks.length;
  while (i > 0) {
    const b = blocks[i - 1];
    if (b.kind !== 'item') break;
    const it = b.item;
    const queued = it.kind === 'event' && it.queued && it.event.delivery === 'pending';
    if (!(it.kind === 'pending' || queued || (it.kind === 'event' && duringText(it) && it.event.seq! > ended))) break;
    i--;
  }
  // The thinking being written, which the timeline puts right above those inputs: a block of its
  // own (separate) or a group of this one thinking, which a text being written opened (folded).
  // A text shown as being written while a thinking is written came before that thinking: the
  // worker holds a text until the next block of the response is stored. So the thinking goes
  // under it.
  const prev = blocks[i - 1];
  const live =
    prev?.kind === 'item'
      ? prev.item.kind === 'event' && prev.item.event.type === 'agent.delta'
      : prev?.kind === 'tools' && prev.rows.length === 1 && prev.rows[0].kind === 'thinking' && prev.rows[0].event.type === 'agent.delta';
  if (live) i--;
  return i;
}
