// The client's version, read from the SPEC at build time (version.config.ts). Node environment:
// happy-dom replaces `URL`, which the config needs for the SPEC's path.

import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { clientVersion, specVersion, versionPlugin } from '../version.config';
import { CLIENT_VERSION } from '../src/version';

describe('the build-time version', () => {
  it('reads the version from the first line of the SPEC', () => {
    const spec = readFileSync(new URL('../../docs/SPEC.md', import.meta.url), 'utf8');
    expect(specVersion(spec)).toMatch(/^\d+\.\d+$/);
    expect(specVersion('# hqc\n\nVersion 0.272, 2026-11-28. Status: x\n')).toBe('0.272');
    expect(clientVersion().spec).toBe(specVersion(spec));
  });

  it('throws, naming the SPEC, when it has no version line', () => {
    expect(() => specVersion('# hqc\n\nno version here\n')).toThrow('docs/SPEC.md');
  });

  it('takes the commit from HQC_REVISION, first 8 characters', () => {
    vi.stubEnv('HQC_REVISION', '0123456789abcdef');
    try {
      expect(clientVersion().commit).toBe('01234567');
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it('bakes the version into the bundle and emits version.json', () => {
    vi.stubEnv('HQC_REVISION', 'abcdef1234');
    try {
      const plugin = versionPlugin() as unknown as {
        config(): { define: Record<string, string> };
        generateBundle(this: { emitFile(f: unknown): void }): void;
      };
      const { spec } = clientVersion();
      expect(plugin.config().define).toEqual({ __HQC_SPEC__: JSON.stringify(spec), __HQC_COMMIT__: '"abcdef12"' });
      const emitted: Array<{ type: string; fileName: string; source: string }> = [];
      plugin.generateBundle.call({ emitFile: (f) => emitted.push(f as (typeof emitted)[number]) });
      expect(emitted).toHaveLength(1);
      expect(emitted[0].type).toBe('asset');
      expect(emitted[0].fileName).toBe('version.json');
      expect(JSON.parse(emitted[0].source)).toEqual({ spec, commit: 'abcdef12' });
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it('is baked into the code under test', () => {
    expect(CLIENT_VERSION).toEqual(clientVersion());
  });
});
