// A file saved from an iOS home-screen web app: how the app is told from a tab, and what the
// share sheet's refusals mean.

import { describe, expect, it, vi } from 'vitest';
import { homeScreenApp, shareFile } from '../src/download';

const file = new File(['x'], 'a.txt', { type: 'text/plain' });
const nav = (share: () => Promise<void>) => ({ share: vi.fn(share) }) as unknown as Navigator;

describe('homeScreenApp', () => {
  it('is true only where navigator.standalone is true', () => {
    expect(homeScreenApp({ standalone: true } as unknown as Navigator)).toBe(true);
    expect(homeScreenApp({ standalone: false } as unknown as Navigator)).toBe(false);
    expect(homeScreenApp({} as Navigator)).toBe(false);
  });
});

describe('shareFile', () => {
  it('shares the one file', async () => {
    const n = nav(async () => {});
    expect(await shareFile(file, n)).toBe('done');
    expect(n.share).toHaveBeenCalledWith({ files: [file] });
  });

  it('is late when the page may not open the sheet now, done when the user dismissed it', async () => {
    expect(await shareFile(file, nav(() => Promise.reject(new DOMException('', 'NotAllowedError'))))).toBe('late');
    // The sheet of another file is on screen.
    expect(await shareFile(file, nav(() => Promise.reject(new DOMException('', 'InvalidStateError'))))).toBe('late');
    expect(await shareFile(file, nav(() => Promise.reject(new DOMException('', 'AbortError'))))).toBe('done');
  });

  it('does not hide any other failure', async () => {
    await expect(shareFile(file, nav(() => Promise.reject(new TypeError('no files'))))).rejects.toThrow('no files');
  });
});
