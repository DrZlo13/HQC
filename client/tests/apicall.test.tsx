// @vitest-environment happy-dom
// The card of an agent's `hqc_api` change (SPEC 0.314): the call it asks to make, its body as
// JSON, Run and Deny, no Enter and Esc; a worker's own request of that name, without the hub's
// `api`, is an ordinary worker request.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'preact';
import { act } from 'preact/test-utils';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEvent, type HqcEvent } from '../src/proto';
import { Timeline } from '../src/timeline';
import { ChatItems, type ChatActions } from '../src/ui/cards';
import { CANONICAL_LABELS } from '../src/ui/labels';

const WIRE = join(import.meta.dirname, '../../crates/hqc-proto/examples/wire');
const ev = (patch: (e: any) => void): HqcEvent => {
  const e = JSON.parse(readFileSync(join(WIRE, 'event.approval.request.json'), 'utf8'));
  patch(e);
  return parseEvent(e);
};

let root: HTMLElement | undefined;
afterEach(() => {
  if (root) render(null, root);
  root = undefined;
  document.body.innerHTML = '';
});

const request = (api: { method: string; path: string } | undefined, body?: string) =>
  ev((e) => {
    e.author = { kind: 'system' };
    e.payload.tool = 'hqc_api';
    // The hub's description is the call's `METHOD path` (SPEC 0.314).
    e.payload.description = api ? `${api.method} ${api.path}` : 'PATCH /api/projects/p1';
    e.payload.options = [
      { id: 'once', label: 'Run', canonical: 'once' },
      { id: 'deny', label: 'Deny', canonical: 'deny' },
    ];
    if (api) e.payload.api = api;
    else delete e.payload.api;
    if (body) e.payload.args_preview = body;
    else delete e.payload.args_preview;
    delete e.payload.expires_at;
  });

function show(event: HqcEvent) {
  const t = new Timeline();
  t.apply(event);
  const approve = vi.fn(async () => {});
  const rid = event.type === 'approval.request' ? event.payload.request_id : '';
  const actions: ChatActions = {
    timeline: t,
    thinking: 'separate',
    approve,
    answer: vi.fn(async () => {}),
    resend: vi.fn(),
    discard: vi.fn(),
    openArtifact: vi.fn(),
    hotkeyRequest: rid,
  };
  root = document.createElement('div');
  document.body.appendChild(root);
  act(() => render(<ChatItems items={t.items()} actions={actions} />, root!));
  return { el: root, approve, rid };
}
const key = (k: string) => act(() => void document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })));

describe("the hqc_api request's card", () => {
  it('names the call, shows its body as JSON, Run and Deny; Enter and Esc do not answer', async () => {
    const { el, approve, rid } = show(request({ method: 'PATCH', path: '/api/projects/p1' }, '{"name":"Zed"}'));
    expect(el.querySelector('.perm-title')!.textContent).toBe("The agent asks to call the hub's API");
    expect(el.querySelector('.perm-what')!.textContent).toContain('PATCH /api/projects/p1');
    expect(el.querySelector('.perm-args')!.textContent).toContain('"Zed"');
    const buttons = [...el.querySelectorAll<HTMLButtonElement>('.perm button[data-option]')];
    expect(buttons.map((b) => b.childNodes[0].textContent)).toEqual(['Run', CANONICAL_LABELS.deny]);
    expect(el.querySelector('.perm kbd')).toBeNull();
    await key('Enter');
    await key('Escape');
    expect(approve).not.toHaveBeenCalled();
    await act(async () => buttons[0].click());
    expect(approve).toHaveBeenCalledWith(rid, 'once');
  });

  it('an empty body has no block of its own', () => {
    const { el } = show(request({ method: 'POST', path: '/api/sessions/s2/stop' }, '{}'));
    expect(el.querySelector('.perm-args')).toBeNull();
  });

  it('a call without a body shows no arguments block', () => {
    const { el } = show(request({ method: 'POST', path: '/api/sessions/s1/archive' }));
    expect(el.querySelector('.perm-title')!.textContent).toBe("The agent asks to call the hub's API");
    expect(el.querySelector('.perm-what')!.textContent).toContain('POST /api/sessions/s1/archive');
    expect(el.querySelector('.perm-args')).toBeNull();
  });

  it("a worker's own request named hqc_api, without the hub's `api`, is the worker's ordinary one", () => {
    const { el } = show(request(undefined));
    expect(el.querySelector('.perm-title')!.textContent).toBe('The worker asks for permission');
  });
});
