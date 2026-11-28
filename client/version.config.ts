// The client's version, known at build time: the hqc SPEC version it was built from and the
// build's commit. Both Vite configs use it, so the browser tests render the same Settings header.

import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';

/** The version of the line `Version X.Y, <date>.` that opens docs/SPEC.md. */
export function specVersion(md: string): string {
  const m = /^Version (\d+\.\d+(?:\.\d+)?),/m.exec(md);
  if (!m) throw new Error('docs/SPEC.md has no "Version X.Y," line: the client cannot know its version');
  return m[1];
}

export interface ClientVersion {
  spec: string;
  commit: string;
}

export function clientVersion(): ClientVersion {
  // A missing file throws: a build without the SPEC fails loudly instead of showing no version.
  const spec = specVersion(readFileSync(fileURLToPath(new URL('../docs/SPEC.md', import.meta.url)), 'utf8'));
  let revision = process.env.HQC_REVISION;
  if (!revision) {
    try {
      revision = execFileSync('git', ['rev-parse', 'HEAD'], {
        cwd: fileURLToPath(new URL('.', import.meta.url)),
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
      }).trim();
    } catch {
      // Not a git checkout (a source archive): no commit to name.
    }
  }
  return { spec, commit: revision ? revision.slice(0, 8) : 'unknown' };
}

/** Bakes the version into the bundle (`__HQC_SPEC__`, `__HQC_COMMIT__`) and writes it beside
 *  `index.html` as `version.json`, which an open page fetches to learn the hub serves another build. */
export function versionPlugin(): Plugin {
  const version = clientVersion();
  return {
    name: 'hqc-version',
    config: () => ({
      define: {
        __HQC_SPEC__: JSON.stringify(version.spec),
        __HQC_COMMIT__: JSON.stringify(version.commit),
      },
    }),
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'version.json', source: JSON.stringify(version) });
    },
  };
}
