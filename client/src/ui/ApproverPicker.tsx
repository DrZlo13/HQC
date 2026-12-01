// The list of the owner's sessions a session's permission requests can be given to (SPEC 0.300),
// with a search by title or address: the step of the mode menu that "Approver…" opens, in the chat
// header and over a new session's input.

import { useState } from 'preact/hooks';
import { IconCheck } from './icons';

export interface ApproverCandidate {
  id: string;
  address: string;
  title: string;
}

/** A search field over the sessions; the one with `currentId` is checked, a pick calls `onPick`. */
export function ApproverPicker({
  candidates,
  currentId,
  onPick,
}: {
  candidates: ApproverCandidate[];
  currentId?: string;
  onPick: (c: ApproverCandidate) => void;
}) {
  const [query, setQuery] = useState('');
  const q = query.trim().toLowerCase();
  const shown = q ? candidates.filter((c) => c.title.toLowerCase().includes(q) || c.address.toLowerCase().includes(q)) : candidates;
  return (
    <>
      <label class="menu-field">
        <span class="field-label">Session that answers the permission requests</span>
        <input
          class="input"
          name="approver-search"
          type="search"
          placeholder="Search by title"
          aria-label="Search sessions"
          data-focus
          value={query}
          onInput={(e) => setQuery((e.currentTarget as HTMLInputElement).value)}
        />
      </label>
      <div class="approver-list">
        {shown.map((c) => (
          <button
            key={c.id}
            type="button"
            role="menuitemradio"
            aria-checked={c.id === currentId}
            class="menu-item has-detail btn-approver-session"
            title={c.address}
            onClick={() => onPick(c)}
          >
            <span class="menu-check">{c.id === currentId && <IconCheck />}</span>
            <span class="menu-label">{c.title}</span>
            <span class="menu-detail mono">{c.address}</span>
          </button>
        ))}
        {!shown.length && <div class="approver-empty">{candidates.length ? 'No session matches' : 'No other session'}</div>}
      </div>
    </>
  );
}
