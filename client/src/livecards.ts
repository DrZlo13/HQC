// Live cards (SPEC 0.313): a page of the agent that a script the worker runs keeps up to date,
// shown in a sandboxed frame while the script runs: above the chat's input and in the lists of
// the home screen. `LiveCards` keeps the user's live cards as the hub sends them (`cards`,
// whole) with their values (`card.state`, merged): a change of the values goes to the frames
// that show the card, not through a render of the app.
// `HangMarks` notes in this device's storage the cards this page has a frame of, as long as the
// frame lives and the page is on the screen: a page that spins forever blocks the client's page
// with it in WebKit, so the note stays and after a reload its card comes without the frame
// (docs: criterion 1 of the live cards).

import type { CardValues, LiveCard } from './proto';

type ValuesListener = (values: CardValues, full: boolean) => void;

export class LiveCards {
  /** Oldest first. */
  list: LiveCard[] = [];
  private readonly watchers = new Map<string, Set<ValuesListener>>();
  private readonly listeners = new Set<() => void>();

  /** The live cards of session `sessionId`, oldest first. */
  of(sessionId: string): LiveCard[] {
    return this.list.filter((c) => c.session_id === sessionId);
  }

  /** The card's values now. */
  values(cardId: string): CardValues {
    return this.list.find((c) => c.card_id === cardId)?.values ?? {};
  }

  /** The hub's whole list: a card whose values differ from the ones kept goes to its frames
   *  whole. */
  set(list: LiveCard[]): void {
    const before = new Map(this.list.map((c) => [c.card_id, c.values]));
    this.list = [...list].sort((a, b) => Date.parse(a.started_at) - Date.parse(b.started_at));
    for (const c of this.list) {
      const old = before.get(c.card_id);
      if (old && JSON.stringify(old) !== JSON.stringify(c.values)) this.emit(c.card_id, c.values, true);
    }
    for (const fn of this.listeners) fn();
  }

  /** `card.state`: the keys that changed (`null` deletes one), or with `full` all of them. A
   *  card the list does not have (it ended meanwhile, the list is on its way) is left alone. */
  apply(cardId: string, values: CardValues, full: boolean): void {
    const c = this.list.find((x) => x.card_id === cardId);
    if (!c) return;
    const next: CardValues = full ? {} : { ...c.values };
    for (const [k, v] of Object.entries(values)) {
      if (v === null) delete next[k];
      else next[k] = v;
    }
    c.values = next;
    this.emit(cardId, values, full);
  }

  /** The changes of card `cardId`'s values, as `card.state` brings them. */
  watch(cardId: string, fn: ValuesListener): () => void {
    let set = this.watchers.get(cardId);
    if (!set) this.watchers.set(cardId, (set = new Set()));
    set.add(fn);
    return () => {
      set.delete(fn);
      if (!set.size) this.watchers.delete(cardId);
    };
  }

  /** A card started or ended. */
  onList(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private emit(cardId: string, values: CardValues, full: boolean): void {
    for (const fn of this.watchers.get(cardId) ?? []) fn(values, full);
  }
}

const TAB_KEY = 'hqc.tab';
const MARK_PREFIX = 'hqc.cardHang.';
/** A mark of another tab younger than this is a message on its way there, not a hang: the macOS
 *  app and a browser tab share the storage. */
const FOREIGN_MS = 10_000;

/** This tab's id: kept over a reload of the page, not shared with another tab. */
function tabId(session: Storage | undefined): string {
  try {
    const kept = session?.getItem(TAB_KEY);
    if (kept) return kept;
    const id = Math.random().toString(36).slice(2, 10);
    session?.setItem(TAB_KEY, id);
    return id;
  } catch {
    return Math.random().toString(36).slice(2, 10);
  }
}

/** How often the marks of the open frames are written again. */
const BEAT_MS = 2_000;

/** The timer `HangMarks` beats with. */
export interface BeatTimer {
  set(fn: () => void, ms: number): unknown;
  clear(handle: unknown): void;
}

const windowTimer: BeatTimer = {
  set: (fn, ms) => setInterval(fn, ms),
  clear: (h) => clearInterval(h as ReturnType<typeof setInterval>),
};

/** The cards this page has a frame of: while one is open and the page is on the screen,
 *  `hqc.cardHang.<card>.<tab>` holds the time of the last beat, written again every `BEAT_MS`. A
 *  page of a card that hangs in its own timer after it acked keeps the client from running the
 *  beat, from `pagehide` and from the frame's cleanup alike: its mark stays for the next load,
 *  and in another tab it grows old. A page hidden or left takes the marks away, it did not hang. */
export class HangMarks {
  private readonly tab: string;
  /** The open frames of each card. */
  private readonly frames = new Map<string, number>();
  private readonly clears = new Map<string, Set<() => void>>();
  private visible = true;
  private beat: unknown = null;

  constructor(
    private readonly storage: Storage | undefined = typeof localStorage === 'undefined' ? undefined : localStorage,
    session: Storage | undefined = typeof sessionStorage === 'undefined' ? undefined : sessionStorage,
    private readonly now: () => number = Date.now,
    private readonly timer: BeatTimer = windowTimer,
  ) {
    this.tab = tabId(session);
  }

  private key(cardId: string, tab = this.tab): string {
    return `${MARK_PREFIX}${cardId}.${tab}`;
  }

  private write(cardId: string): void {
    try {
      this.storage?.setItem(this.key(cardId), String(this.now()));
    } catch {
      // Not kept: a hang then shows the frame again after a reload.
    }
  }

  private remove(cardId: string): void {
    try {
      this.storage?.removeItem(this.key(cardId));
    } catch {
      // Gone with the page.
    }
  }

  /** A frame of the card is made. */
  open(cardId: string): void {
    this.frames.set(cardId, (this.frames.get(cardId) ?? 0) + 1);
    if (this.visible) this.write(cardId);
    this.beat ??= this.timer.set(() => {
      if (this.visible) for (const id of this.frames.keys()) this.write(id);
    }, BEAT_MS);
  }

  /** A frame of the card is removed. */
  close(cardId: string): void {
    const left = (this.frames.get(cardId) ?? 0) - 1;
    if (left > 0) {
      this.frames.set(cardId, left);
      return;
    }
    this.frames.delete(cardId);
    this.remove(cardId);
    if (!this.frames.size && this.beat !== null) {
      this.timer.clear(this.beat);
      this.beat = null;
    }
  }

  /** The page is on the screen again, or hidden or left: its marks go, it did not hang. */
  setVisible(visible: boolean): void {
    this.visible = visible;
    for (const id of this.frames.keys()) {
      if (visible) this.write(id);
      else this.remove(id);
    }
  }

  /** The card's page hung on a page before this one: a mark of this tab that no frame of this
   *  page made, or another tab's older than `FOREIGN_MS`. */
  hung(cardId: string): boolean {
    if (!this.storage) return false;
    const prefix = `${MARK_PREFIX}${cardId}.`;
    try {
      for (let i = 0; i < this.storage.length; i++) {
        const k = this.storage.key(i);
        if (!k?.startsWith(prefix)) continue;
        if (k === this.key(cardId)) {
          if (!this.frames.has(cardId)) return true;
        } else if (this.now() - Number(this.storage.getItem(k)) >= FOREIGN_MS) {
          return true;
        }
      }
    } catch {
      // Unreadable: shown.
    }
    return false;
  }

  /** "Show page": the card's marks of every tab go, and the frames of this page that wait for
   *  that (`onClear`) are shown. */
  clear(cardId: string): void {
    if (this.storage) {
      const prefix = `${MARK_PREFIX}${cardId}.`;
      try {
        const keys: string[] = [];
        for (let i = 0; i < this.storage.length; i++) {
          const k = this.storage.key(i);
          if (k?.startsWith(prefix)) keys.push(k);
        }
        for (const k of keys) this.storage.removeItem(k);
      } catch {
        // Unreadable.
      }
    }
    for (const fn of [...(this.clears.get(cardId) ?? [])]) fn();
  }

  /** The card's marks were cleared ("Show page" in any place of this page): its frames that
   *  stand as "Show page" show the page. */
  onClear(cardId: string, fn: () => void): () => void {
    let set = this.clears.get(cardId);
    if (!set) this.clears.set(cardId, (set = new Set()));
    set.add(fn);
    return () => {
      set.delete(fn);
      if (!set.size) this.clears.delete(cardId);
    };
  }
}
