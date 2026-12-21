// Artifacts in the chat (SPEC §12): metadata, signed links and content, cached per artifact.
// A link lives 10 minutes; it is asked for when something is rendered or opened, renewed
// shortly before it expires, and asked for again when the artifact host answers 403 or 410.
// The record and the bytes are kept on this device (`ArtifactCache`): what was downloaded
// once is not downloaded again, whatever link it came by.

import type { Api } from './api';
import type { AppState } from './app';
import { deviceArtifactCache, type ArtifactCache } from './artifactcache';
import { dataUrl, heicToJpeg } from './heic';
import type { Artifact } from './proto';

type Source = Pick<Api, 'artifact' | 'artifactLink' | 'unpublishArtifact'>;

/** A link this close to its expiry is not handed out any more. */
const MARGIN_MS = 30_000;
/** Larger text is not loaded into the chat; it can still be downloaded. */
export const MAX_INLINE_TEXT = 512 * 1024;
/** Larger text and diffs are only offered for download, not opened (T22). */
export const MAX_OPEN_TEXT = 2 * 1024 * 1024;

/** Signed links by artifact id; one map can serve several stores (the chats of a page). */
export type LinkCache = Map<string, { url: string; expires: number }>;

/** The signed links of all chats of the page, one map: a chat opened again gets the same links
 *  while they live, and the browser shows its images from its cache. Emptied whenever the
 *  hub's socket opens: a hub restarted without `HQC_ARTIFACT_KEY` signs with a new key. The
 *  metadata stays per chat opened (a page unpublished elsewhere shows so on the next open). */
const linkCaches = new WeakMap<AppState, LinkCache>();
function sharedLinks(app: AppState): LinkCache {
  let links = linkCaches.get(app);
  if (!links) {
    const fresh: LinkCache = new Map();
    app.socket.onState((s) => s === 'open' && fresh.clear());
    linkCaches.set(app, (links = fresh));
  }
  return links;
}

/** The store of a chat or a page of the app: its API, links and copies on this device. The
 *  links are taken first: they are emptied before `onHubOpen` asks for new ones. */
export function appArtifacts(app: AppState): ArtifactStore {
  const links = sharedLinks(app);
  return new ArtifactStore(app.api, undefined, undefined, undefined, links, app.artifactCache, (fn) =>
    app.socket.onState((s) => s === 'open' && fn()),
  );
}

export class ArtifactStore {
  private readonly metas = new Map<string, Promise<Artifact>>();
  private readonly heicImages = new Map<string, Promise<string | null>>();
  private readonly heicDecoded = new Map<string, string>();
  private readonly imageLoads = new Map<string, Promise<string>>();
  private readonly imageUrls = new Map<string, string>();

  constructor(
    private readonly api: Source,
    private readonly fetchImpl: typeof fetch = (...a) => fetch(...a),
    private readonly now: () => number = Date.now,
    /** Where relative links point: the hub's own origin. */
    private readonly origin: string = typeof location !== 'undefined' ? location.origin : 'http://localhost',
    private readonly links: LinkCache = new Map(),
    private readonly cache: ArtifactCache = deviceArtifactCache(),
    /** Calls `fn` each time the hub's socket opens, until the returned function is called. */
    readonly onHubOpen: (fn: () => void) => () => void = () => () => {},
  ) {}

  /** The artifact's record: from memory, then from this device, then from the hub; `fresh`
   *  asks the hub again (it may have taken another kind). */
  meta(id: string, fresh = false): Promise<Artifact> {
    let p = fresh ? undefined : this.metas.get(id);
    if (!p) {
      p = fresh ? this.hubMeta(id) : this.cache.getMeta(id).then((m) => m ?? this.hubMeta(id));
      this.metas.set(id, p);
      // A failure is not cached: the next render tries again.
      p.catch(() => this.metas.delete(id));
    }
    return p;
  }

  private async hubMeta(id: string): Promise<Artifact> {
    const m = await this.api.artifact(id);
    // A `site` is not kept: its public link changes when it is unpublished (SPEC 0.209).
    if (m.kind !== 'site') void this.cache.putMeta(m);
    return m;
  }

  /** The owner unpublishes a `site` (SPEC 0.209); its metadata is asked for again. */
  async unpublish(id: string): Promise<void> {
    await this.api.unpublishArtifact(id);
    this.metas.delete(id);
  }

  /** The cached signed link if it still lives, without asking the hub: a page shown again
   *  has its address in the first render. */
  cachedUrl(id: string): string | undefined {
    const cached = this.links.get(id);
    return cached && cached.expires - this.now() > MARGIN_MS ? cached.url : undefined;
  }

  /** A signed link; `fresh` drops the cached one (it was refused). */
  async url(id: string, fresh = false): Promise<string> {
    const cached = this.links.get(id);
    if (!fresh && cached && cached.expires - this.now() > MARGIN_MS) return cached.url;
    const l = await this.api.artifactLink(id);
    const expires = Date.parse(l.expires_at);
    this.links.set(id, { url: l.url, expires: Number.isNaN(expires) ? this.now() : expires });
    return l.url;
  }

  /** The link for "download": always an attachment. */
  async downloadUrl(id: string): Promise<string> {
    const u = await this.url(id);
    return `${u}${u.includes('?') ? '&' : '?'}dl=1`;
  }

  /** The content as text, from this device or else from the host; an expired or refused link
   *  is renewed once (403/410). A body announced larger than `maxBytes` is not read, nor kept. */
  async text(id: string, maxBytes = MAX_INLINE_TEXT): Promise<string> {
    const kept = await this.cache.getBlob(id);
    if (kept) {
      if (kept.size > maxBytes) throw new Error('attachment too large');
      return kept.text();
    }
    const res = await this.content(id);
    const len = Number(res.headers.get('content-length') ?? NaN);
    if (len > maxBytes) {
      void res.body?.cancel();
      throw new Error('attachment too large');
    }
    const blob = await res.blob();
    void this.cache.putBlob(id, blob);
    return blob.text();
  }

  /** The content as a Blob, from this device or else from the host; an expired or refused
   *  link is renewed once (403/410). The device keeps what it downloads only when `keep`: the
   *  bytes of what it shows, not a file taken back into the input. */
  async blob(id: string, keep = true): Promise<Blob> {
    const kept = await this.cache.getBlob(id);
    if (kept) return kept;
    const blob = await (await this.content(id)).blob();
    if (keep) void this.cache.putBlob(id, blob);
    return blob;
  }

  /** An image as a `data:` URL of its bytes, downloaded once per device. A failure is not
   *  cached. */
  imageUrl(id: string): Promise<string> {
    let p = this.imageLoads.get(id);
    if (!p) {
      p = this.blob(id).then(async (b) => {
        const u = await dataUrl(b);
        if (!u) throw new Error('image not readable');
        this.imageUrls.set(id, u);
        return u;
      });
      this.imageLoads.set(id, p);
      p.catch(() => this.imageLoads.delete(id));
    }
    return p;
  }

  /** The `data:` URL of an image loaded already, without waiting: an image shown again (the
   *  viewer opened from the feed) has its source in the first render. */
  cachedImage(id: string): string | undefined {
    return this.imageUrls.get(id);
  }

  /** A HEIC or HEIF image the browser does not show, as a JPEG `data:` URL; null where it
   *  cannot be decoded. Decoded once for the feed and the viewer; a failure is not cached. */
  heicImage(id: string): Promise<string | null> {
    let p = this.heicImages.get(id);
    if (!p) {
      p = this.blob(id)
        .then(heicToJpeg)
        .then(async (jpeg) => (jpeg && (await dataUrl(jpeg))) || null)
        .catch(() => null);
      this.heicImages.set(id, p);
      void p.then((u) => (u === null ? this.heicImages.delete(id) : this.heicDecoded.set(id, u)));
    }
    return p;
  }

  /** The JPEG `data:` URL of a HEIC decoded already, without waiting: an image shown again
   *  (the viewer opened from the feed) starts from it, not from the link that fails. */
  decodedHeic(id: string): string | undefined {
    return this.heicDecoded.get(id);
  }

  private async content(id: string): Promise<Response> {
    for (const fresh of [false, true]) {
      const res = await this.fetchImpl(await this.url(id, fresh));
      if (res.ok) return res;
      if (res.status !== 403 && res.status !== 410) throw new Error(`HTTP ${res.status}`);
    }
    throw new Error('attachment link rejected');
  }

  /** The link points to a separate artifact domain (`HQC_ARTIFACT_PUBLIC_BASE`): only there
   *  HTML is rendered in a sandboxed iframe (SPEC §12). */
  isSeparateOrigin(url: string): boolean {
    try {
      return new URL(url, this.origin).origin !== new URL(this.origin).origin;
    } catch {
      return false;
    }
  }
}

/** `48.2 KB`. */
export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ['KB', 'MB', 'GB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}
