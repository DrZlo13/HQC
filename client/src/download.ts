// A file saved from an iOS home-screen web app. There a response with
// `Content-Disposition: attachment` is dropped: a new window stays on about:blank, the same
// window or a link does nothing, and so does an `<a download>` of a blob. Only the share sheet
// saves a file, and iOS lets a page open it only shortly after the press (`NotAllowedError` once
// that has passed).

/** True in a web app started from the iOS home screen (`navigator.standalone` is true there only). */
export function homeScreenApp(nav: Navigator = navigator): boolean {
  return (nav as Navigator & { standalone?: boolean }).standalone === true;
}

/** Opens the share sheet with `file`. `'late'`: the sheet could not open now, the press is too old
 *  for iOS or the sheet of another file is on screen (`InvalidStateError`), so the caller asks for
 *  another press; `'done'`: it was shown, or the user dismissed it. */
export async function shareFile(file: File, nav: Navigator = navigator): Promise<'done' | 'late'> {
  try {
    await nav.share({ files: [file] });
    return 'done';
  } catch (e) {
    const name = e instanceof DOMException ? e.name : '';
    if (name === 'NotAllowedError' || name === 'InvalidStateError') return 'late';
    if (name === 'AbortError') return 'done';
    throw e;
  }
}

/** Saves the file at `url`, a link the hub answers with `Content-Disposition: attachment` or a
 *  `data:` URL saved as `name`, from the page itself: no window is opened, which would stay blank
 *  once the file is saved. A link of this origin is saved by `download`; one of the artifact
 *  domain is navigated to, and a response that is an attachment is saved without leaving or
 *  reloading the page. */
export function saveLink(url: string, name = '', doc: Document = document): void {
  const a = doc.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  a.hidden = true;
  doc.body.appendChild(a);
  a.click();
  a.remove();
}
