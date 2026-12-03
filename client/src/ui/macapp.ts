// The bridge of the macOS app (macos/Sources/HQC/WebTab.swift): a script message handler with a
// reply, present only in a WKWebView of HQC.app, so anything else (a browser, an older app)
// has no `hqcOpen` and keeps the plain behaviour.

interface OpenHandler {
  postMessage(path: string): Promise<unknown>;
}

function handler(): OpenHandler | undefined {
  const w = window as unknown as { webkit?: { messageHandlers?: { hqcOpen?: OpenHandler } } };
  return w.webkit?.messageHandlers?.hqcOpen;
}

/** Whether this page runs in HQC.app with the path-opening bridge. */
export function hasAppOpen(): boolean {
  return handler() !== undefined;
}

/** Asks the app to open `path` (absolute) with its default program, or to show it in Finder
 *  when it is not a file opening only shows; the app's reply (`opened`, `revealed`, `missing`,
 *  `failed`). Null outside the app. */
export function appOpen(path: string): Promise<string> | null {
  const h = handler();
  return h ? h.postMessage(path).then(String) : null;
}
