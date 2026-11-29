// SPEC 0.281: an ACP agent's options for its model and thinking level, as the session and the
// worker report them, and which the header's menu shows.

import { describe, expect, it } from 'vitest';
import { optAgentOptions, parseSessionInfo, type SessionInfo } from '../src/proto';
import { acpOption } from '../src/ui/Chat';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');

describe('agent options', () => {
  it('read leniently: an entry or a value that does not read is left out', () => {
    const o = optAgentOptions(
      {
        agent_options: [
          { id: 'model', category: 'model', current: 'a', values: [{ value: 'a', name: 'A' }, { name: 'no value' }, 7] },
          { id: 'x', category: 'thought_level', values: [] },
          { category: 'model', values: [{ value: 'b' }] },
          'junk',
        ],
      },
      'agent_options',
    );
    expect(o).toEqual([{ id: 'model', category: 'model', name: undefined, current: 'a', values: [{ value: 'a', name: 'A', description: undefined }] }]);
    expect(optAgentOptions({ agent_options: [] }, 'agent_options')).toBeUndefined();
    expect(optAgentOptions({}, 'agent_options')).toBeUndefined();
  });

  it('the state frame example reads as the session would carry it', () => {
    const f = JSON.parse(readFileSync(join(WIRE, 'worker.session.state.agent_options.json'), 'utf8'));
    const o = optAgentOptions(f.payload, 'agent_options')!;
    expect(o.map((x) => [x.category, x.current, x.values.length])).toEqual([
      ['model', 'model-a', 2],
      ['thought_level', 'medium', 3],
    ]);
  });

  it("the running agent's own, else the worker's with the session's choice current", () => {
    const base = JSON.parse(readFileSync(join(WIRE, 'api.session.json'), 'utf8'));
    base.agent = { ...base.agent, runtime: 'acp', acp_agent: 'agy', model: 'm2', agent_config: { thought_level: 'high' } };
    const stopped: SessionInfo = parseSessionInfo(base);
    expect(stopped.agent_config).toEqual({ thought_level: 'high' });
    const config = [
      { id: 'model', category: 'model', values: [{ value: 'm1' }, { value: 'm2' }] },
      { id: 'effort', category: 'thought_level', values: [{ value: 'low' }, { value: 'high' }] },
    ];
    expect(acpOption(stopped, config, 'model')?.current).toBe('m2');
    expect(acpOption(stopped, config, 'thought_level')?.current).toBe('high');
    expect(acpOption(stopped, undefined, 'model')).toBeUndefined();
    const running: SessionInfo = { ...stopped, agent_options: [{ id: 'model', category: 'model', current: 'm1', values: [{ value: 'm1' }] }] };
    expect(acpOption(running, config, 'model')?.current).toBe('m1');
    // What the process does not offer comes from the worker's.
    expect(acpOption(running, config, 'thought_level')?.current).toBe('high');
  });
});
