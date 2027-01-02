// Line icons of the redesigns (docs/design/redesign-2026-10-24, redesign-2026-11-01), 20×20 viewBox, drawn in
// `currentColor`. Decorative: the button around them carries the label.

import type { ComponentChildren } from 'preact';

function Svg({ size = 16, fill, children }: { size?: number; fill?: boolean; children: ComponentChildren }) {
  return (
    <svg
      class="icon"
      aria-hidden="true"
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill={fill ? 'currentColor' : 'none'}
      stroke={fill ? undefined : 'currentColor'}
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
    >
      {children}
    </svg>
  );
}

export const IconPlus = ({ size }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 4v12M4 10h12" />
  </Svg>
);

export const IconSettings = ({ size }: { size?: number }) => (
  <Svg size={size}>
    <path d="M3 6h14M3 14h14" />
    <circle cx="7" cy="6" r="2" fill="var(--rail)" />
    <circle cx="13" cy="14" r="2" fill="var(--rail)" />
  </Svg>
);

/** The usage page: a bar chart. */
export const IconUsage = ({ size }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 16V10M10 16V4M16 16v-8" />
  </Svg>
);

/** Project settings (T49), the gear of the sidebar header. */
export const IconGear = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="2.6" />
    <path d="M10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M4.7 15.3l1.4-1.4M13.9 6.1l1.4-1.4" />
  </Svg>
);

export const IconSearch = ({ size }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="9" cy="9" r="5" />
    <path d="M13 13l4 4" />
  </Svg>
);

export const IconCopy = ({ size = 13 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="7" y="7" width="9" height="9" rx="2" />
    <path d="M4 13V5a1 1 0 0 1 1-1h8" />
  </Svg>
);

/** Quote marks: put the selected text into the composer as a quote. */
export const IconQuote = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 11h4v5H4v-5Zm0 0c0-3 1-5 4-6" />
    <path d="M12 11h4v5h-4v-5Zm0 0c0-3 1-5 4-6" />
  </Svg>
);

export const IconFork = ({ size = 13 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="6" cy="4.5" r="1.8" />
    <circle cx="14" cy="4.5" r="1.8" />
    <circle cx="10" cy="15.5" r="1.8" />
    <path d="M6 6.3v1.2a3 3 0 0 0 3 3h2a3 3 0 0 0 3-3V6.3M10 10.5v3.2" />
  </Svg>
);

/** "Instead of the request": a reply arrow, text sent back in place of an answer. */
export const IconReply = ({ size = 13 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M8 5l-5 5 5 5M3 10h8a6 6 0 0 1 6 6" />
  </Svg>
);

export const IconChevron = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M8 5l5 5-5 5" />
  </Svg>
);

/** A message, a command and a tool's output: the kinds of a search hit. */
export const IconMessage = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 5h12v8H9l-4 3v-3H4z" />
  </Svg>
);

export const IconCommand = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 6l4 4-4 4M10 14h6" />
  </Svg>
);

export const IconOutput = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="4" width="14" height="12" rx="2" />
    <path d="M6 8h8M6 11h5" />
  </Svg>
);

export const IconBack = ({ size = 22 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M12.5 4.5L7 10l5.5 5.5" />
  </Svg>
);

export const IconCheck = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 10l4 4 8-8" />
  </Svg>
);

export const IconList = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7 5.5h9M7 10h9M7 14.5h9M3.8 5.5h.01M3.8 10h.01M3.8 14.5h.01" />
  </Svg>
);

export const IconCross = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 5l10 10M15 5L5 15" />
  </Svg>
);

export const IconShield = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 2.5l6 2.5v4.5c0 4-2.6 6.8-6 8-3.4-1.2-6-4-6-8V5z" />
  </Svg>
);

export const IconInfo = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="7.5" />
    <path d="M10 9v5M10 6.2v.1" />
  </Svg>
);

export const IconWarn = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 3l7.5 13h-15z" />
    <path d="M10 8v4M10 14.2v.1" />
  </Svg>
);

export const IconMore = ({ size = 18 }: { size?: number }) => (
  <Svg size={size} fill>
    <circle cx="4.5" cy="10" r="1.6" />
    <circle cx="10" cy="10" r="1.6" />
    <circle cx="15.5" cy="10" r="1.6" />
  </Svg>
);

export const IconStop = ({ size = 12 }: { size?: number }) => (
  <svg class="icon" aria-hidden="true" width={size} height={size} viewBox="0 0 12 12" fill="currentColor">
    <rect x="1" y="1" width="10" height="10" rx="2" />
  </svg>
);

/** "Send to back": the running command goes to the background. */
export const IconBackground = ({ size = 12 }: { size?: number }) => (
  <svg class="icon" aria-hidden="true" width={size} height={size} viewBox="0 0 12 12">
    <rect x="1" y="1" width="6.5" height="6.5" rx="1.3" fill="none" stroke="currentColor" stroke-width="1.2" />
    <path d="M7.5 4.5H11V11H4.5V7.5H7.5Z" fill="currentColor" />
  </svg>
);

export const IconSend = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 16V4M5 9l5-5 5 5" />
  </Svg>
);

export const IconAttach = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M15.5 9.5l-5.8 5.8a3.5 3.5 0 0 1-5-5l6.4-6.4a2.3 2.3 0 0 1 3.3 3.3l-6.4 6.4a1.2 1.2 0 0 1-1.7-1.7l5.8-5.8" />
  </Svg>
);

export const IconMic = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="7.5" y="2.5" width="5" height="9" rx="2.5" />
    <path d="M4.5 9.5a5.5 5.5 0 0 0 11 0M10 15v2.5M7 17.5h6" />
  </Svg>
);

export const IconBolt = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M11 2.5L4.5 11h4.5l-1 6.5L15.5 9H11z" />
  </Svg>
);

export const IconCompact = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 2.5v5M7.5 5.5L10 8l2.5-2.5M10 17.5v-5M7.5 14.5L10 12l2.5 2.5" />
  </Svg>
);

export const IconArchive = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="4" width="14" height="4" rx="1" />
    <path d="M4.5 8v7a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V8M8 11.5h4" />
  </Svg>
);

export const IconRestore = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 9.5a6 6 0 1 1 1.8 4.3" />
    <path d="M4 4.5V9.5h5" />
  </Svg>
);

/** "Restart session": a clockwise arrow, Restore's turned the other way. */
export const IconRestart = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M16 9.5a6 6 0 1 0-1.8 4.3" />
    <path d="M16 4.5V9.5h-5" />
  </Svg>
);

/** "Pause session": two bars. */
export const IconPause = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7.5 5v10M12.5 5v10" />
  </Svg>
);

/** "Resume session": a triangle pointing right. */
export const IconPlay = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7 4.5v11l8.5-5.5z" />
  </Svg>
);

export const IconTrash = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 6h12M8 6V4h4v2M5.5 6l.8 10a1 1 0 0 0 1 .9h5.4a1 1 0 0 0 1-.9l.8-10" />
  </Svg>
);

/** A goal (`/goal`, SPEC 0.218): a target. */
export const IconTarget = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="6.5" />
    <circle cx="10" cy="10" r="2.5" />
  </Svg>
);

/** Rename: a pencil. */
export const IconRename = ({ size = 15 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 16l1-4 8-8 3 3-8 8zM11 6l3 3" />
  </Svg>
);

/** Favorites: a five-pointed star. */
export const IconStar = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 2.8l1.8 5.1 5.4.2-4.2 3.3 1.5 5.2-4.5-3.1-4.5 3.1 1.5-5.2-4.2-3.3 5.4-.2z" />
  </Svg>
);

/** "Remove from favorites": the star struck through. */
export const IconStarOff = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 3l2.2 4.5 4.8.7-3.5 3.4.8 4.9L10 14.2 5.7 16.5l.8-4.9L3 8.2l4.8-.7z" />
    <path d="M3 17L17 3" />
  </Svg>
);

/** Mute: a bell. */
export const IconBell = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 14V9a5 5 0 0 1 10 0v5l1.5 1.5h-13zM8.5 17.5h3" />
  </Svg>
);

/** "Unmute", and a muted session's mark: the bell struck through. */
export const IconBellOff = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 14V9a5 5 0 0 1 10 0v5l1.5 1.5h-13zM8.5 17.5h3" />
    <path d="M3 17L17 3" />
  </Svg>
);

/** "Mark as unread": a filled dot, the mark of unread events. */
export const IconUnread = ({ size = 16 }: { size?: number }) => (
  <Svg size={size} fill>
    <circle cx="10" cy="10" r="4.5" />
  </Svg>
);

/** "Open in new tab": a box with an arrow out of its corner. */
export const IconOpenNew = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M11 4h5v5M16 4l-7 7M14 12v3a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h3" />
  </Svg>
);

/** "Download": an arrow down onto a tray line. */
export const IconDownload = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M10 3.5v9M6.5 9l3.5 3.5L13.5 9M4.5 16.5h11" />
  </Svg>
);

/** "Move to project…": a folder with an arrow. */
export const IconMove = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M3 6a1 1 0 0 1 1-1h4l2 2h6a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z" />
    <path d="M9 11h5M12 9l2 2-2 2" />
  </Svg>
);

/** ▾ of a dropdown, ▴ of a line that opens upwards. */
export const IconChevronDown = ({ size = 12 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 8l5 5 5-5" />
  </Svg>
);

export const IconChevronUp = ({ size = 12 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 12l5-5 5 5" />
  </Svg>
);

/** Reorder: two arrows, up and down. */
export const IconReorder = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7 3v14M3.5 6.5L7 3l3.5 3.5M13 17V3M9.5 13.5L13 17l3.5-3.5" />
  </Svg>
);

/** The drag handle: six dots. */
export const IconGrip = ({ size = 16 }: { size?: number }) => (
  <Svg size={size} fill>
    <circle cx="7.5" cy="4" r="1.4" />
    <circle cx="12.5" cy="4" r="1.4" />
    <circle cx="7.5" cy="10" r="1.4" />
    <circle cx="12.5" cy="10" r="1.4" />
    <circle cx="7.5" cy="16" r="1.4" />
    <circle cx="12.5" cy="16" r="1.4" />
  </Svg>
);

export const IconCode = ({ size = 18 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7 6l-4 4 4 4M13 6l4 4-4 4" />
  </Svg>
);

/** The agent's question, in the gutter of the one-column feed. */
export const IconQuestion = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="7" />
    <path d="M8 8a2 2 0 1 1 2.8 1.8c-.5.3-.8.7-.8 1.2v.5M10 14v.2" />
  </Svg>
);

/** A session held by VS Code: no input from here. */
export const IconLock = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="5" y="9" width="10" height="8" rx="1.5" />
    <path d="M7 9V6.5a3 3 0 0 1 6 0V9" />
  </Svg>
);

/** A key: a secret or an ssh key for the agent (SPEC 0.147). */
/** The browser of a session (SPEC 0.148): a globe. */
export const IconGlobe = ({ size = 13 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="7" />
    <path d="M3 10h14M10 3c2.2 2 3.2 4.4 3.2 7s-1 5-3.2 7c-2.2-2-3.2-4.4-3.2-7s1-5 3.2-7z" />
  </Svg>
);

export const IconKey = ({ size = 17 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="7" cy="13" r="3.5" />
    <path d="M9.5 10.5L16 4M13.5 6.5l2 2M11.5 8.5l1.5 1.5" />
  </Svg>
);

/** ↗ / ↙ of the blocks between sessions (T51): left this session, came into it. */
export const IconArrowOut = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M5 15L15 5M8 5h7v7" />
  </Svg>
);

export const IconArrowIn = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M15 5L5 15M12 15H5V8" />
  </Svg>
);

/** A subagent the agent started, on its card in the feed: a robot's head. */
export const IconAgent = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="4" y="7" width="12" height="9" rx="2.5" />
    <path d="M10 4v3M7.5 11.5v.5M12.5 11.5v.5" />
  </Svg>
);

/** A Workflow, on its card in the feed: two agents joined into a third. */
export const IconWorkflow = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="2.5" y="3" width="6" height="5" rx="1.5" />
    <rect x="11.5" y="3" width="6" height="5" rx="1.5" />
    <rect x="7" y="12" width="6" height="5" rx="1.5" />
    <path d="M5.5 8v2h9V8M10 10v2" />
  </Svg>
);

/** A room of several agents talking: two speech bubbles, the back one's tail on the left, the
 *  front one's on the right, the back one drawn only where the front one leaves it. */
export const IconRoom = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M12 8V5a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2v2.5L7 10h1" />
    <path d="M10 8h6a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2v2.5L13 15h-3a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2z" />
  </Svg>
);

/** The chips of a new session: its workspace (a screen), folder and model (a clock). */
export const IconWorkspace = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="4" width="14" height="10" rx="2" />
    <path d="M7 17h6" />
  </Svg>
);

export const IconFolder = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M3 6a1 1 0 0 1 1-1h4l2 2h6a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z" />
  </Svg>
);

/** A clock: the model chip of a new session, and a message being sent, where its time will stand. */
export const IconClock = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <circle cx="10" cy="10" r="6.5" />
    <path d="M10 6.5v3.5l2.5 1.5" />
  </Svg>
);

export const IconModel = IconClock;

/** A page with the map of the owner's messages at its right. */
export const IconMap = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="3" width="14" height="14" rx="2" />
    <path d="M11 3v14M13.2 6.5h1.3M13.2 9h1.3M13.2 11.5h1.3" />
  </Svg>
);

/** A window with its left panel: "Sessions" of a chat's header slides the session column out. */
export const IconPanel = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="4" width="14" height="12" rx="2" />
    <path d="M8 4v12" />
  </Svg>
);

/** "Draw" over a picture, and the pencil of the drawing's strip. */
export const IconPencil = ({ size = 14 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M3.5 16.5l1-4 9.5-9.5 3 3-9.5 9.5zM12 5l3 3" />
  </Svg>
);

export const IconLine = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 16L16 4" />
  </Svg>
);

export const IconRect = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <rect x="3" y="5" width="14" height="10" />
  </Svg>
);

export const IconOval = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <ellipse cx="10" cy="10" rx="7.5" ry="5.5" />
  </Svg>
);

export const IconText = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M4 6V4h12v2M10 4v12M7.5 16h5" />
  </Svg>
);

export const IconCrop = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M6 2.5V14h11.5M2.5 6H14v11.5" />
  </Svg>
);

export const IconUndo = ({ size = 16 }: { size?: number }) => (
  <Svg size={size}>
    <path d="M7 4L3.5 7.5 7 11M3.5 7.5h8a4.5 4.5 0 0 1 0 9H9" />
  </Svg>
);
