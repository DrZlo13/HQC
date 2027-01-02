// Attachments in the chat (SPEC §4 `attachment`, `user.message.artifact_ids`, §12): an
// image inline, a diff as a diff, HTML in a sandboxed iframe when artifacts have their own
// domain (a link otherwise), a published `site` with its public link (SPEC 0.209), anything
// else a card with name, size and "download". Links are signed and short-lived: asked for
// when shown or clicked, renewed on 403/410. An image is shown from its bytes kept on this
// device (`ArtifactStore`), not from a link. An image and a Markdown text open in a viewer
// over the chat; the images of a run of tool calls are also line-high thumbnails, and the viewer
// turns through them. A Markdown file's card also unfolds: its text stands in the feed and takes
// reactions. An audio file plays in its card from its signed link (SPEC 0.322).

import type { ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { formatSize, MAX_INLINE_TEXT, MAX_OPEN_TEXT, type ArtifactStore } from '../artifacts';
import { HEIC_NAME } from '../heic';
import type { Artifact, ArtifactKind } from '../proto';
import type { PendingAttachment } from '../timeline';
import { DrawView } from './DrawView';
import { IconChevron, IconCross, IconDownload, IconPencil } from './icons';
import { Loading } from './Loading';
import { listenForImageGestures, listenForTrackpadPinch } from './viewergesture';
import { CodeBlock, Markdown } from './Markdown';
import { OpenDiagram } from './Mermaid';
import { ownMarks, takesReactions } from './reactions';
import type { ChatActions } from './cards';

/** What the viewer over the chat shows: an artifact, an image or a text rendered as Markdown; or
 *  an image that is no artifact, by its `data:` URL (a diagram of a message). */
export type ViewedArtifact =
  | {
      id: string;
      /** Absent: the viewer takes it from the artifact's metadata. */
      name?: string;
      kind: 'image' | 'markdown';
      /** The images the viewer turns through, in order, this one among them. */
      gallery?: string[];
      src?: undefined;
    }
  | { src: string; name: string; kind: 'image'; id?: undefined; gallery?: undefined };

export interface AttachmentActions {
  /** Absent: the card shows only what the event says and an "open" button. */
  artifacts?: ArtifactStore;
  openArtifact(id: string, download?: boolean): void;
  /** Shows the artifact in the viewer over the chat; absent: it opens as `openArtifact`. */
  viewArtifact?(a: ViewedArtifact): void;
}

const KIND_LABELS: Record<ArtifactKind, string> = {
  file: 'file',
  image: 'image',
  diff: 'diff',
  html: 'HTML',
  text: 'text',
  site: 'publication',
  unknown: 'attachment',
};

/** The largest output file of a background task, in bytes, that is drawn as its raw text. */
export const MAX_RAW_OUTPUT = 4 * 1024;

export function AttachmentView({
  id,
  kind,
  name,
  caption,
  rawUpTo,
  gallery,
  seq,
  actions,
}: {
  id: string;
  kind?: ArtifactKind;
  name?: string;
  caption?: string;
  /** A text file of up to this many bytes is drawn as its raw text in a code block titled
   *  "Output", not as a card (the output file of a background task, SPEC §8.1). */
  rawUpTo?: number;
  /** An image: what the viewer it opens in turns through (`ViewedArtifact.gallery`). */
  gallery?: string[];
  /** The event the file belongs to, whose reactions the text of an unfolded Markdown file takes;
   *  absent where it takes none (a room's post). */
  seq?: number;
  actions: ChatActions;
}) {
  const store = actions.artifacts;
  const [meta, setMeta] = useState<Artifact | null>(null);
  const [metaFailed, setMetaFailed] = useState(false);
  const again = useRetry(store, metaFailed);
  useEffect(() => {
    if (!store) return;
    let live = true;
    store.meta(id).then(
      (m) => {
        if (!live) return;
        setMetaFailed(false);
        if (!kind || m.kind === kind) return setMeta(m);
        // The event names another kind: the file was attached again with it and the record
        // took it (SPEC 0.128), so the cached one is stale. Asked once; the cached one only
        // when that fails, until the hub is back.
        store.meta(id, true).then(
          (f) => live && setMeta(f),
          () => {
            if (!live) return;
            setMeta(m);
            setMetaFailed(true);
          },
        );
      },
      () => live && setMetaFailed(true),
    );
    return () => {
      live = false;
    };
  }, [store, id, again]);
  const k = meta?.kind ?? kind ?? 'unknown';
  const n = meta?.name ?? name ?? 'attachment';
  const [open, setOpen] = useState(false);
  const doc = useOpenText(store, id, open);
  // The record, or the text of the unfolded card, is on its way: a jump into the file waits.
  const busy = !!store && ((!meta && !metaFailed) || (open && doc.text === null && doc.error === null));
  const wasBusy = useRef(busy);
  useLayoutEffect(() => {
    if (wasBusy.current && !busy) actions.fileReady?.();
    wasBusy.current = busy;
  }, [busy]);
  let fold: CardFold | undefined;
  if (store && meta && unfolds(meta)) {
    fold = {
      open,
      toggle: () => setOpen(!open),
      body: open && (
        <OpenText
          doc={doc}
          class="attachment-text"
          marks={ownMarks(actions, seq, id)}
          rxText={seq}
          rxHolder={takesReactions(actions, seq)}
          file={id}
        />
      ),
    };
  }
  let body;
  if (store && k === 'image') body = <ImageView id={id} name={n} gallery={gallery} store={store} actions={actions} />;
  // The body of a diff is loaded only once its size is known (T22).
  else if (store && k === 'diff' && !meta && !metaFailed) body = <FileLoading name={n} />;
  else if (store && k === 'diff' && meta && meta.size <= MAX_INLINE_TEXT)
    body = <DiffView id={id} name={n} store={store} actions={actions} />;
  else if (store && k === 'text' && rawUpTo !== undefined && !meta && !metaFailed) body = <FileLoading name={n} />;
  else if (store && k === 'text' && rawUpTo !== undefined && meta && meta.size <= rawUpTo)
    body = <TextBlock id={id} store={store} lang="text" title="Output" label="Output" />;
  else if (store && k === 'html') body = <HtmlView id={id} name={n} meta={meta} store={store} actions={actions} />;
  else if (store && isAudio(k, n, meta))
    body = <FileCard id={id} name={n} kind={k} meta={meta} actions={actions} audio={store} />;
  else if (k === 'site') body = <SiteCard id={id} name={n} meta={meta} store={store} onMeta={setMeta} />;
  else body = <FileCard id={id} name={n} kind={k} meta={meta} actions={actions} fold={fold} />;
  return (
    <div class={`attachment attachment-kind-${k}`} data-file={id} aria-busy={busy || undefined}>
      {body}
      {caption && <div class="attachment-caption">{caption}</div>}
    </div>
  );
}

/** A card that unfolds: whether it is open, and what it shows then. */
interface CardFold {
  open: boolean;
  toggle(): void;
  body: ComponentChildren;
}

function FileCard({
  id,
  name,
  kind,
  meta,
  actions,
  audio,
  fold,
}: {
  id: string;
  name: string;
  kind: ArtifactKind;
  meta: Artifact | null;
  actions: AttachmentActions;
  /** An audio file: the card has a player, from this store's links. */
  audio?: ArtifactStore;
  /** The card unfolds by its title row. */
  fold?: CardFold;
}) {
  // Large text and diffs are only downloaded: a browser tab would hold all of it (T22). A file
  // opens only when it is Markdown and the viewer is there: a new tab would download it.
  const openable =
    kind === 'file'
      ? !!actions.viewArtifact && !!meta && meta.size <= MAX_OPEN_TEXT && isMarkdown(kind, name, meta)
      : !((kind === 'text' || kind === 'diff') && meta && meta.size > MAX_OPEN_TEXT);
  // HTML here is on the hub's own domain and an unknown kind is application/octet-stream: the hub
  // serves both as attachments, so their "Open" is a download (in a home-screen web app the share
  // sheet, SPEC §12).
  const asAttachment = kind === 'html' || kind === 'unknown';
  const open = () =>
    // Only with its size known: the 2 MB cap of "Open" holds before the text is read.
    actions.viewArtifact && meta && isMarkdown(kind, name, meta)
      ? actions.viewArtifact({ id, name, kind: 'markdown' })
      : actions.openArtifact(id, asAttachment);
  const download = (
    <button type="button" class="btn btn-small" onClick={() => actions.openArtifact(id, true)}>
      Download
    </button>
  );
  const title = (
    <>
      <span class="attachment-name">{name}</span>{' '}
      <span class="muted attachment-meta">
        {audio ? 'audio' : KIND_LABELS[kind]}
        {meta ? ` · ${formatSize(meta.size)}` : ''}
      </span>
    </>
  );
  return (
    <div class={`card card-attachment${audio ? ' card-audio' : ''}${fold?.open ? ' is-open' : ''}`}>
      {fold ? (
        <button type="button" class="card-title attachment-head" aria-expanded={fold.open} onClick={fold.toggle}>
          <span>{title}</span>
          <span class="chevron">
            <IconChevron />
          </span>
        </button>
      ) : (
        <div class="card-title">{title}</div>
      )}
      {audio ? (
        <div class="attachment-audio-row attachment-buttons">
          <AudioPlayer id={id} store={audio} />
          {download}
        </div>
      ) : (
        <div class="actions attachment-buttons">
          {openable && (
            <button type="button" class="btn btn-small" onClick={open}>
              Open
            </button>
          )}
          {download}
        </div>
      )}
      {fold?.body}
    </div>
  );
}

/** Names the browsers play (WAV, MP3, Ogg/Opus, AAC/M4A, FLAC, WebM audio). */
const AUDIO_NAME = /\.(wav|mp3|ogg|oga|opus|m4a|aac|flac|weba)$/i;

/** A file the card plays: named as audio or typed `audio/*`. */
export function isAudio(kind: ArtifactKind, name: string, meta: Artifact | null): boolean {
  return kind === 'file' && (AUDIO_NAME.test(name) || (meta?.mime ?? '').startsWith('audio/'));
}

const PLAYER = 'audio.attachment-audio';

/** The player after `el` in the same run of attachments: in the same container, or in the next
 *  block of the feed. Null: the run ends here. */
function nextPlayer(el: HTMLAudioElement): HTMLAudioElement | null {
  const all = Array.from(document.querySelectorAll<HTMLAudioElement>(PLAYER));
  const next = all[all.indexOf(el) + 1];
  if (!next) return null;
  const block = el.closest('.feed-block');
  const nextBlock = next.closest('.feed-block');
  if (block && nextBlock && block !== nextBlock) {
    const after = block.nextElementSibling;
    // The line "New" between two blocks does not part them.
    return (after?.matches('.feed-new') ? after.nextElementSibling : after) === nextBlock ? next : null;
  }
  return el.closest('.attachment')?.parentElement === next.closest('.attachment')?.parentElement ? next : null;
}

/** The native player of an audio file, by its signed link: the hub serves byte ranges, which
 *  Safari needs to play and seek. The link is asked for when the card comes near the viewport;
 *  one that expired (10 minutes) is renewed before a play and once on a load error, at the same
 *  position. Starting one player pauses the others; one that ends starts the next of its run. */
function AudioPlayer({ id, store }: { id: string; store: ArtifactStore }) {
  const audio = useRef<HTMLAudioElement>(null);
  const near = useNearViewport(audio, true, !!store.cachedUrl(id));
  const [src, setSrc] = useState<string | null>(() => store.cachedUrl(id) ?? null);
  const [failed, setFailed] = useState(false);
  const retried = useRef(false);
  const wantPlay = useRef(false);
  const restore = useRef<{ time: number; play: boolean } | null>(null);
  const again = useRetry(store, failed);
  useEffect(() => {
    if (!near || (src && !failed)) return;
    let live = true;
    store.url(id).then(
      (u) => {
        if (!live) return;
        // A player that failed comes back at its position and does not start by itself.
        if (restore.current) restore.current.play = false;
        retried.current = wantPlay.current = false;
        setSrc(u);
        setFailed(false);
      },
      () => live && setFailed(true),
    );
    return () => {
      live = false;
    };
  }, [near, store, id, again]);
  const renew = (play: boolean) => {
    const el = audio.current;
    restore.current = { time: el?.currentTime ?? 0, play };
    store.url(id, true).then(setSrc, () => setFailed(true));
  };
  const onPlay = () => {
    const el = audio.current!;
    wantPlay.current = true;
    for (const other of Array.from(document.querySelectorAll<HTMLAudioElement>(PLAYER)))
      if (other !== el) other.pause();
    if (src && !store.cachedUrl(id)) renew(true);
  };
  const onLoaded = () => {
    retried.current = false;
    const el = audio.current;
    const r = restore.current;
    restore.current = null;
    if (!el || !r) return;
    if (r.time) el.currentTime = r.time;
    if (r.play) void el.play().catch(() => {});
  };
  const onError = () => {
    if (!src) return;
    if (retried.current) return setFailed(true);
    retried.current = true;
    renew(wantPlay.current);
  };
  const onEnded = () => {
    wantPlay.current = false;
    const next = audio.current && nextPlayer(audio.current);
    if (next) void next.play().catch(() => {});
  };
  if (failed) return <span class="error-text attachment-audio-error">The audio failed to load</span>;
  return (
    <audio
      ref={audio}
      class="attachment-audio"
      controls
      preload="metadata"
      src={src ?? undefined}
      onPlay={onPlay}
      onPause={() => (wantPlay.current = false)}
      onEnded={onEnded}
      onLoadedMetadata={onLoaded}
      onError={onError}
    />
  );
}

/** A publication (`hqc_publish`, SPEC 0.209): its public link opens in a new tab, and its owner
 *  unpublishes it here. `GET /api/artifacts/{id}` answers the owner only: anyone else sees the
 *  name alone. */
function SiteCard({
  id,
  name,
  meta,
  store,
  onMeta,
}: {
  id: string;
  name: string;
  meta: Artifact | null;
  store?: ArtifactStore;
  onMeta(m: Artifact): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const link = meta?.public_url;
  const unpublish = () => {
    if (!store) return;
    setBusy(true);
    setError(null);
    store
      .unpublish(id)
      .then(() => store.meta(id))
      .then(onMeta, (e: Error) => setError(`Not unpublished: ${e.message}`))
      .finally(() => setBusy(false));
  };
  return (
    <div class="card card-attachment">
      <div class="card-title">
        <span class="attachment-name">{name}</span>{' '}
        <span class="muted attachment-meta">
          {KIND_LABELS.site}
          {meta && !link ? ' · not published' : ''}
        </span>
      </div>
      {link && (
        <div class="actions attachment-buttons">
          <a class="btn btn-small" href={link} target="_blank" rel="noopener noreferrer">
            Open
          </a>
          <button type="button" class="btn btn-small" disabled={busy} onClick={unpublish}>
            Unpublish
          </button>
        </div>
      )}
      {error && <div class="error-text">{error}</div>}
    </div>
  );
}

/** A text or a file the viewer and its card render as Markdown: named `.md` or `.markdown`, or
 *  typed `text/markdown`. */
function isMarkdown(kind: ArtifactKind, name: string, meta: Artifact | null): boolean {
  return (
    (kind === 'text' || kind === 'file') &&
    (/\.(md|markdown)$/i.test(name) || (meta?.mime ?? '').startsWith('text/markdown'))
  );
}

/** Whether the card of the file unfolds to its text: a Markdown file the feed may hold (a larger one
 *  only opens in the viewer). */
export const unfolds = (meta: Artifact): boolean => meta.size <= MAX_INLINE_TEXT && isMarkdown(meta.kind, meta.name, meta);

/** Grows when the hub's socket opens while `failed`. In the deps of a load it asks again for what
 *  did not load while the hub restarted or the network was gone. */
function useRetry(store: ArtifactStore | undefined, failed: boolean): number {
  const [again, setAgain] = useState(0);
  useEffect(() => (failed ? store?.onHubOpen(() => setAgain((n) => n + 1)) : undefined), [store, failed]);
  return again;
}

/** A signed link for `id`, for an `<iframe>`. */
export function useArtifactUrl(store: ArtifactStore, id: string) {
  const [url, setUrl] = useState<string | null>(() => store.cachedUrl(id) ?? null);
  const [failed, setFailed] = useState(false);
  const again = useRetry(store, failed);
  useEffect(() => {
    let live = true;
    const cached = store.cachedUrl(id);
    if (cached) {
      setUrl(cached);
      return setFailed(false);
    }
    store.url(id).then(
      (u) => {
        if (!live) return;
        setUrl(u);
        setFailed(false);
      },
      () => live && setFailed(true),
    );
    return () => {
      live = false;
    };
  }, [store, id, again]);
  return url;
}

/** The nearest ancestor that scrolls: the feed. Null: the page itself. */
function scrollParent(el: Element): Element | null {
  for (let p = el.parentElement; p; p = p.parentElement) {
    const y = getComputedStyle(p).overflowY;
    if (y === 'auto' || y === 'scroll') return p;
  }
  return null;
}

/** True once `ref` is within about one screen of its scroller's edge, and from then on. True
 *  at once where there is no IntersectionObserver or `lazy` is off. */
export function useNearViewport(ref: { current: Element | null }, lazy: boolean, already: boolean): boolean {
  const [near, setNear] = useState(!lazy || already || typeof IntersectionObserver === 'undefined');
  useEffect(() => {
    const el = ref.current;
    if (near || !el) return;
    const io = new IntersectionObserver(
      (entries) => entries.some((e) => e.isIntersecting) && setNear(true),
      { root: scrollParent(el), rootMargin: '100% 0px' },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [near]);
  return near;
}

/** The source of an image: a `data:` URL of its bytes, downloaded once per device. A feed image
 *  (`ref`) waits until it is near the viewport; the viewer loads at once. A HEIC the browser
 *  does not show (Chrome, Firefox, Brave on a computer) fails to draw: it is decoded into a JPEG
 *  `data:` URL then. Safari shows HEIC itself, and decoding it there would cost an iPhone
 *  seconds and hundreds of megabytes per photo. */
function useImageSrc(store: ArtifactStore, id: string, name: string, ref?: { current: Element | null }) {
  const [src, setSrc] = useState<string | null>(() => store.decodedHeic(id) ?? store.cachedImage(id) ?? null);
  const [failed, setFailed] = useState(false);
  const near = useNearViewport(ref ?? { current: null }, !!ref, src !== null);
  const again = useRetry(store, failed);
  useEffect(() => {
    // One that failed with its bytes here is drawn once more: a HEIC's decoder is a file of the hub.
    if (!near || (src && !failed)) return;
    let live = true;
    store.imageUrl(id).then(
      (u) => {
        if (!live) return;
        setSrc(u);
        setFailed(false);
      },
      () => live && setFailed(true),
    );
    return () => {
      live = false;
    };
  }, [store, id, near, again]);
  const onError = () => {
    if (!HEIC_NAME.test(name)) return setFailed(true);
    void store.heicImage(id).then((u) => (u ? setSrc(u) : setFailed(true)));
  };
  return { src, failed, onError };
}

function ImageView({
  id,
  name,
  gallery,
  store,
  actions,
}: {
  id: string;
  name: string;
  gallery?: string[];
  store: ArtifactStore;
  actions: AttachmentActions;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const { src, failed, onError } = useImageSrc(store, id, name, button);
  if (failed) return <FileCard id={id} name={name} kind="image" meta={null} actions={actions} />;
  return (
    <button
      ref={button}
      type="button"
      class="attachment-image"
      title={name}
      onClick={() => (actions.viewArtifact ? actions.viewArtifact({ id, name, kind: 'image', gallery }) : actions.openArtifact(id))}
    >
      {src ? <img src={src} alt={name} onError={onError} /> : <span class="muted">{name}</span>}
    </button>
  );
}

/** Images as thumbnails one line high; each opens in the viewer, which turns through `gallery`.
 *  Only those that fit the width show (styles.css). Nothing without a store: there is no image to
 *  draw. */
export function ImageThumbs({ ids, gallery, actions }: { ids: string[]; gallery: string[]; actions: AttachmentActions }) {
  const store = actions.artifacts;
  if (!ids.length || !store) return null;
  return (
    // `--n`: how many there are, for the room a run's head leaves them.
    <span class="image-thumbs" style={{ '--n': ids.length }}>
      {ids.map((id, i) => (
        // One result can hold an image twice, which is one artifact: the id alone is no key.
        <ImageThumb key={`${i} ${id}`} id={id} gallery={gallery} store={store} actions={actions} />
      ))}
    </span>
  );
}

/** An image of the search page's files (SPEC 0.392): drawn once near the viewport, nothing
 *  until then or when it fails. */
export function FileThumb({ id, name, store }: { id: string; name: string; store: ArtifactStore }) {
  const box = useRef<HTMLSpanElement>(null);
  const { src, failed, onError } = useImageSrc(store, id, name, box);
  return <span ref={box} class="sp-thumb">{src && !failed && <img src={src} alt="" onError={onError} />}</span>;
}

/** One thumbnail, an empty box until its image is in. It asks for no metadata: a feed has many. */
function ImageThumb({ id, gallery, store, actions }: { id: string; gallery: string[]; store: ArtifactStore; actions: AttachmentActions }) {
  const button = useRef<HTMLButtonElement>(null);
  const { src, failed, onError } = useImageSrc(store, id, '', button);
  return (
    <button
      ref={button}
      type="button"
      class="image-thumb"
      aria-label="Open image"
      onClick={(e) => {
        // In a call's row the button stands in the `<summary>`: the click is the thumbnail's
        // alone, not the row's toggle.
        e.preventDefault();
        if (actions.viewArtifact) actions.viewArtifact({ id, kind: 'image', gallery });
        else actions.openArtifact(id);
      }}
    >
      {src && !failed && <img src={src} alt="" onError={onError} />}
    </button>
  );
}

/** The viewer over the chat (SPEC §12): an image (of an artifact, or by its `src`) fitted to the
 *  window, never enlarged past its own size, or a Markdown text rendered as the feed renders the
 *  agent's messages. It closes on its button, Escape and a click outside it, on a phone an image
 *  also on a swipe down; a pinch zooms the image alone (viewergesture.ts). With a `gallery` of
 *  several images its side buttons and the left and right arrows turn to the one before or after (`onTurn`), with no
 *  wrapping round. While it is open no key reaches the chat behind it (the request card takes
 *  Enter and Escape on `document`). With `onDrawn` an image can be drawn over (`DrawView`, which
 *  takes the viewer's place). */
export function ArtifactViewer(props: ViewerProps) {
  // The image being drawn over, as it was shown.
  const [drawing, setDrawing] = useState<{ of: string; src: string; name: string } | null>(null);
  if (drawing?.of === (props.id ?? props.src) && props.onDrawn) {
    return (
      <DrawView src={drawing.src} name={drawing.name} phone={props.phone} done="Attach" onDone={props.onDrawn} onClose={() => setDrawing(null)} />
    );
  }
  return <ViewerPanel {...props} onDraw={setDrawing} />;
}

type ViewerProps = ViewedArtifact & {
  store: ArtifactStore;
  phone?: boolean;
  onClose: () => void;
  onDownload: () => void;
  /** Shows that image of the `gallery` instead. */
  onTurn?: (id: string) => void;
  /** The file drawn over an image; absent: there is nowhere to attach it, and no "Draw". */
  onDrawn?: (file: File) => void;
};

function ViewerPanel({
  id,
  src,
  name,
  kind,
  gallery,
  store,
  phone,
  onClose,
  onDownload,
  onTurn,
  onDrawn,
  onDraw,
}: ViewerProps & { onDraw(image: { of: string; src: string; name: string }): void }) {
  // What tells one shown thing from another.
  const of = id ?? src;
  // The image on screen, once it has loaded.
  const [shown, setShown] = useState<{ of: string; src: string } | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const scrim = useRef<HTMLDivElement>(null);
  // The gesture listener closes with the callback of the latest render.
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  // A click closes the viewer only if it also went down on the scrim: a selection of text
  // that ends past the panel is not a click outside it.
  const downOnScrim = useRef(false);
  const [looked, setLooked] = useState<Artifact | null>(null);
  const [lookFailed, setLookFailed] = useState(false);
  const again = useRetry(store, lookFailed);
  useEffect(() => {
    if (name !== undefined || id === undefined) return;
    let live = true;
    store.meta(id).then(
      (m) => {
        if (!live) return;
        setLooked(m);
        setLookFailed(false);
      },
      () => live && setLookFailed(true),
    );
    return () => {
      live = false;
    };
  }, [store, id, name, again]);
  const shownName = name ?? (looked && looked.id === id ? looked.name : '');
  const turns = !!gallery && gallery.length > 1;
  const at = gallery?.indexOf(of) ?? -1;
  const before = turns ? gallery[at - 1] : undefined;
  const after = turns ? gallery[at + 1] : undefined;
  const turn = (to: string | undefined) => to !== undefined && onTurn?.(to);
  // The key listener is added once and turns from the image of the latest render.
  const arrowsRef = useRef<Record<string, () => void> | null>(null);
  arrowsRef.current = turns ? { ArrowLeft: () => turn(before), ArrowRight: () => turn(after) } : null;
  // A layout effect, as in `DrawView`: Preact cleans up a plain one only after the next frame, and
  // until then a key meant for the drawing would close the viewer it has replaced.
  useLayoutEffect(() => {
    // The body takes the focus, not the close button: Space, the arrows and PageDown scroll
    // the text, and Space does not press "Close".
    body.current?.focus();
    // On `window` in the capture phase: before any listener of the page. The default action
    // stays, so a focused button still activates.
    const key = (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
        return;
      }
      const arrow = arrowsRef.current?.[e.key];
      if (!arrow || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
      e.preventDefault();
      arrow();
    };
    addEventListener('keydown', key, true);
    return () => removeEventListener('keydown', key, true);
  }, []);
  // Anew for each image: the zoom and the shift of one do not carry over to the next.
  useEffect(() => {
    if (!phone || kind !== 'image' || !scrim.current || !body.current) return;
    return listenForImageGestures(scrim.current, body.current, () => onCloseRef.current());
  }, [phone, kind, of]);
  useEffect(() => {
    // `phone` is a narrow window, on a computer too. On an iPhone WebKit sends its gesture events
    // for two fingers on the screen as well, whose pinch is the one above.
    if (phone && matchMedia('(pointer: coarse)').matches) return;
    if (kind !== 'image' || !scrim.current || !body.current) return;
    return listenForTrackpadPinch(scrim.current, body.current);
  }, [phone, kind, of]);
  return (
    <div
      ref={scrim}
      class={`modal-scrim viewer-scrim ${phone ? 'modal-phone' : ''}`}
      onPointerDown={(e) => (downOnScrim.current = e.target === e.currentTarget)}
      onClick={(e) => downOnScrim.current && e.target === e.currentTarget && onClose()}
    >
      <section class={`viewer viewer-${kind}`} role="dialog" aria-modal="true" aria-label={shownName}>
        <header class="viewer-head">
          <span class="viewer-name" title={shownName}>
            {shownName}
          </span>
          {onDrawn && kind === 'image' && (
            <button
              type="button"
              class="btn btn-small btn-ghost"
              disabled={shown?.of !== of}
              onClick={() => shown && onDraw({ of, src: shown.src, name: shownName })}
            >
              <IconPencil size={12} />
              Draw
            </button>
          )}
          <button type="button" class="btn btn-small btn-ghost" onClick={onDownload}>
            <IconDownload size={12} />
            Download
          </button>
          <button type="button" class="btn btn-small btn-ghost" onClick={onClose}>
            <IconCross size={12} />
            Close
          </button>
        </header>
        <div class="viewer-body" ref={body} tabIndex={-1}>
          {src !== undefined ? (
            <img key={src} src={src} alt={shownName} onLoad={() => setShown({ of, src })} />
          ) : kind === 'image' ? (
            <ViewerImage key={id} id={id} name={shownName} store={store} onLoad={(loaded) => setShown({ of, src: loaded })} />
          ) : (
            <ViewerMarkdown id={id} store={store} />
          )}
        </div>
      </section>
      {turns && (
        <>
          <button type="button" class="viewer-turn viewer-prev" aria-label="Previous image" disabled={before === undefined} onClick={() => turn(before)}>
            <IconChevron size={24} />
          </button>
          <button type="button" class="viewer-turn viewer-next" aria-label="Next image" disabled={after === undefined} onClick={() => turn(after)}>
            <IconChevron size={24} />
          </button>
        </>
      )}
    </div>
  );
}

function ViewerImage({ id, name, store, onLoad }: { id: string; name: string; store: ArtifactStore; onLoad(src: string): void }) {
  const { src, failed, onError } = useImageSrc(store, id, name);
  if (failed) return <div class="error-text">The image failed to load</div>;
  if (!src) return <Loading center />;
  return <img src={src} alt={name} onError={onError} onLoad={() => onLoad(src)} />;
}

/** The text of a Markdown file as far as it is loaded: neither field while it is on its way. */
interface OpenedText {
  text: string | null;
  error: string | null;
}

/** The text of the Markdown file `id`, loaded while `load`; one that failed is asked for again
 *  when the hub is back. */
function useOpenText(store: ArtifactStore | undefined, id: string, load: boolean): OpenedText {
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const again = useRetry(store, error !== null);
  useEffect(() => {
    // Folded away: the next opening starts anew, not on the last failure.
    if (!load) return setError(null);
    if (!store) return;
    let live = true;
    store.text(id, MAX_OPEN_TEXT).then(
      (t) => {
        if (!live) return;
        setText(t);
        setError(null);
      },
      (e: Error) => live && setError(e.message),
    );
    return () => {
      live = false;
    };
  }, [store, id, load, again]);
  return { text, error };
}

/** A Markdown file's text, or what stands in its place until it is here. */
function OpenText({ doc, ...markdown }: { doc: OpenedText; file: string } & Omit<Parameters<typeof Markdown>[0], 'text' | 'file'>) {
  if (doc.error !== null) return <div class="error-text">The document failed to load: {doc.error}</div>;
  if (doc.text === null) return <Loading center />;
  return <Markdown text={doc.text} {...markdown} />;
}

function ViewerMarkdown({ id, store }: { id: string; store: ArtifactStore }) {
  const doc = useOpenText(store, id, true);
  return (
    // The viewer shows one thing: a diagram opened in it would take the file's place.
    <OpenDiagram.Provider value={undefined}>
      <OpenText doc={doc} file={id} />
    </OpenDiagram.Provider>
  );
}

function DiffView({ id, name, store, actions }: { id: string; name: string; store: ArtifactStore; actions: AttachmentActions }) {
  const download = (
    <button type="button" class="btn-copy" title="Download" onClick={() => actions.openArtifact(id, true)}>
      Download
    </button>
  );
  return <TextBlock id={id} store={store} lang="diff" title={name} label="Diff" extra={download} />;
}

/** An attachment's text in a code block: loaded from `store`, its card while it loads and, when it
 *  fails, `label` and the error. `extra` goes into the block's bar. */
function TextBlock({
  id,
  store,
  lang,
  title,
  label,
  extra,
}: {
  id: string;
  store: ArtifactStore;
  lang: string;
  title: string;
  label: string;
  extra?: ComponentChildren;
}) {
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const again = useRetry(store, error !== null);
  useEffect(() => {
    let live = true;
    store.text(id).then(
      (t) => {
        if (!live) return;
        setText(t);
        setError(null);
      },
      (e: Error) => live && setError(e.message),
    );
    return () => {
      live = false;
    };
  }, [store, id, again]);
  if (error) {
    return (
      <div class="card card-attachment">
        <div class="card-title">{title}</div>
        <div class="error-text">
          {label} failed to load: {error}
        </div>
      </div>
    );
  }
  if (text === null) return <FileLoading name={title} />;
  return <CodeBlock code={text} lang={lang} title={title} extra={extra} />;
}

/** A file's card while its size or its text is on its way: its name, then "Loading…", as the
 *  card of a diff that failed to load has its name and the error. */
function FileLoading({ name }: { name: string }) {
  return (
    <div class="card card-attachment">
      <div class="card-title">{name}</div>
      <Loading />
    </div>
  );
}

function HtmlView({
  id,
  name,
  meta,
  store,
  actions,
}: {
  id: string;
  name: string;
  meta: Artifact | null;
  store: ArtifactStore;
  actions: AttachmentActions;
}) {
  const url = useArtifactUrl(store, id);
  // Rendered only from a separate artifact domain: on the hub's own domain HTML is served
  // as a download and would have the hub's origin (SPEC §12).
  if (!url || !store.isSeparateOrigin(url)) {
    return <FileCard id={id} name={name} kind="html" meta={meta} actions={actions} />;
  }
  return (
    <div class="card card-attachment">
      <div class="card-title">
        <span class="attachment-name">{name}</span>{' '}
        <button type="button" class="btn btn-small attachment-buttons" onClick={() => actions.openArtifact(id)}>
          Open
        </button>
      </div>
      <iframe class="attachment-html" src={url} title={name} sandbox="allow-scripts" referrerpolicy="no-referrer" />
    </div>
  );
}

/** Files of a message that is not stored yet: local previews, nothing fetched. */
export function PendingAttachments({ files }: { files: PendingAttachment[] }) {
  return (
    <div class="attachments">
      {files.map((f, i) =>
        f.preview ? (
          <img key={i} class="attachment-thumb" src={f.preview} alt={f.name} title={f.name} />
        ) : (
          <span key={i} class="attachment-chip">
            {f.name} <span class="muted">{formatSize(f.size)}</span>
          </span>
        ),
      )}
    </div>
  );
}
