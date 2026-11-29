// Links that open a folder or a file of the session's worker in VS Code on this machine
// (`vscode://file/<path>`): what is shown is on the worker, so they open what is meant when the
// browser runs there.

/** `path` (absolute) as a `vscode://file` URL's path, each part encoded. */
function encoded(path: string): string {
  return path.split('/').map(encodeURIComponent).join('/');
}

/** VS Code's link that opens folder `path` (absolute). */
export function vscodeHref(path: string): string {
  return `vscode://file${encoded(path.replace(/\/+$/, ''))}/`;
}

/** The home folder of the machine a session's path `path` is on (`/Users/<name>`,
 *  `/home/<name>`, `/root`), if it is under one. */
export function homeOf(path: string | undefined): string | undefined {
  const m = path ? /^(\/Users\/[^/]+|\/home\/[^/]+|\/root)(?:\/|$)/.exec(path) : null;
  return m?.[1];
}

/** VS Code's link that opens file `text` (SPEC 0.281): an absolute path, or `~/…` when `home` is
 *  known, with `:line`, `:line:col` or `#L<line>` after it (then opened there); null for any
 *  other text. */
export function vscodeFileHref(text: string, home?: string): string | null {
  const m = /^(.+?)(?::(\d+)(?::(\d+))?|#L(\d+)(?:-L?\d+)?)?$/.exec(text);
  if (!m) return null;
  let path = m[1];
  if (path.startsWith('~/')) {
    if (!home) return null;
    path = home + path.slice(1);
  }
  if (!path.startsWith('/') || path.startsWith('//')) return null;
  const line = m[2] ?? m[4];
  const at = line ? `:${line}${m[3] ? `:${m[3]}` : ''}` : '';
  return `vscode://file${encoded(path)}${at}`;
}

/** The path of a `file://` URL (`file:///a/b`, `file://localhost/a/b`), with `#L<line>` as
 *  `:line`; null for any other URL. */
export function fileUrlPath(href: string): string | null {
  if (!/^file:/i.test(href.trim())) return null;
  try {
    const url = new URL(href.trim());
    if (url.protocol !== 'file:' || (url.host && url.host !== 'localhost')) return null;
    const path = decodeURIComponent(url.pathname);
    if (!path.startsWith('/') || /[\u0000-\u001f]/.test(path)) return null;
    const line = /^#L(\d+)/.exec(url.hash)?.[1];
    return line ? `${path}:${line}` : path;
  } catch {
    return null;
  }
}
