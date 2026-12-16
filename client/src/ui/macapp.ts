// The bridge of the macOS app (macos/Sources/HQC/WebTab.swift): script message handlers with a
// reply, present only in a WKWebView of HQC.app, so anything else (a browser, an older app)
// has no `hqcOpen` or `hqcSshKeys` and keeps the plain behaviour.

interface Handler<M> {
  postMessage(message: M): Promise<unknown>;
}

function handler<M>(name: 'hqcOpen' | 'hqcSshKeys'): Handler<M> | undefined {
  const w = window as unknown as { webkit?: { messageHandlers?: Record<string, Handler<M> | undefined> } };
  return w.webkit?.messageHandlers?.[name];
}

/** Whether this page runs in HQC.app with the path-opening bridge. */
export function hasAppOpen(): boolean {
  return handler('hqcOpen') !== undefined;
}

/** Asks the app to open `path` (absolute) with its default program, or to show it in Finder
 *  when it is not a file opening only shows; the app's reply (`opened`, `revealed`, `missing`,
 *  `failed`). Null outside the app. */
export function appOpen(path: string): Promise<string> | null {
  const h = handler<string>('hqcOpen');
  return h ? h.postMessage(path).then(String) : null;
}

/** A private key in the Mac's `~/.ssh`: its file name, and the comment of its `.pub`. */
export interface AppSshKey {
  name: string;
  comment?: string;
}

/** The private keys in `~/.ssh` of the Mac the app runs on. Null outside the app. */
export function appSshKeys(): Promise<AppSshKey[]> | null {
  const h = handler<{ op: 'list' }>('hqcSshKeys');
  return h ? h.postMessage({ op: 'list' }).then((r) => r as AppSshKey[]) : null;
}

/** The text of the key `name` of that list, once the user gives it in the app's alert; the
 *  promise of null when they cancel it there. Null outside the app. */
export function appSshKey(name: string): Promise<string | null> | null {
  const h = handler<{ op: 'read'; name: string }>('hqcSshKeys');
  return h ? h.postMessage({ op: 'read', name }).then((r) => (typeof r === 'string' ? r : null)) : null;
}
