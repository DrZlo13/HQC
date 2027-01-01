// @vitest-environment happy-dom
// Rendering of the chat feed from examples/wire (SPEC §4, §10.1), T26 markup: tool groups,
// the permission card with its hotkeys and text answer, messages, service lines.

import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "preact";
import { act } from "preact/test-utils";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { parseEvent, parseServerFrame, type Activity, type EventOf, type HqcEvent } from "../src/proto";
import type { AnswerDraft } from "../src/app";
import { ChatSession } from "../src/session";
import { ApiError, type Api } from "../src/api";
import type { HubSocket } from "../src/ws";
import { Timeline } from "../src/timeline";
import { PermissionBlock } from "../src/ui/permission";
import {
  ActivityLine,
  ChatItems,
  activityShown,
  StreamingMessage,
  onlyRequests,
  drawingBlock,
  type ChatActions,
} from "../src/ui/cards";
import { CANONICAL_LABELS, formatTime } from "../src/ui/labels";
import { resetsLabel } from "../src/ui/limits";
import { Stats } from "../src/ui/LiveSubagents";
import { reloadIs } from "./reload-probe";
import { argsText, buildFeed, cutJson, relativePaths, subagentState } from "../src/ui/feed";

const WIRE = join(import.meta.dirname, "../../crates/hqc-proto/examples/wire");
const raw = (name: string): any =>
  JSON.parse(readFileSync(join(WIRE, `${name}.json`), "utf8"));
const ev = (name: string, patch: (e: any) => void = () => {}): HqcEvent => {
  const e = raw(name);
  patch(e);
  return parseEvent(e);
};

let root: HTMLElement;
afterEach(() => {
  if (root) render(null, root);
  document.body.innerHTML = "";
});

const NOW = Date.parse("2026-10-22T10:30:00Z");

function show(timeline: Timeline, over: Partial<ChatActions> = {}) {
  const actions: ChatActions = {
    timeline,
    thinking: "separate",
    approve: vi.fn(async () => {}),
    answer: vi.fn(async () => {}),
    resend: vi.fn(),
    discard: vi.fn(),
    openArtifact: vi.fn(),
    now: () => NOW,
    ...over,
  };
  root = document.createElement("div");
  document.body.appendChild(root);
  const draw = () =>
    act(() =>
      render(<ChatItems items={timeline.items()} actions={actions} />, root),
    );
  draw();
  return { actions, draw };
}

/** An in-memory store of the answers kept for open question cards. */
function store(): NonNullable<ChatActions["answerDrafts"]> {
  const kept = new Map<string, AnswerDraft>();
  return {
    answerDraft: (s, r) => kept.get(`${s} ${r}`),
    setAnswerDraft: vi.fn((s: string, r: string, d: AnswerDraft | null) => void (d ? kept.set(`${s} ${r}`, d) : kept.delete(`${s} ${r}`))),
  };
}

/** What a phone shows of `el`: its text without what styles.css hides there (layout.test.ts
 *  checks that rule). */
const PHONE_HIDDEN = ".subagent-verb, .subagent-chip, .stats-word, .stats-tools";
function onPhone(el: Element): string {
  if (el.matches(PHONE_HIDDEN)) return "";
  const copy = el.cloneNode(true) as Element;
  copy.querySelectorAll(PHONE_HIDDEN).forEach((n) => n.remove());
  return copy.textContent ?? "";
}

const withSeq = (seq: number) => (e: any) => {
  e.seq = seq;
};

const optionButtons = () => [
  ...root.querySelectorAll<HTMLButtonElement>(".perm button[data-option]"),
];
// The cross of the agent's own question.
const cross = () => root.querySelector<HTMLButtonElement>('.card-clarify button[aria-label="Don\'t answer"]');
const buttonByText = (text: string) =>
  [...root.querySelectorAll<HTMLButtonElement>("button")].find(
    (b) => b.textContent?.trim() === text,
  );
const key = (k: string) =>
  act(
    () =>
      void document.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: k,
          bubbles: true,
          cancelable: true,
        }),
      ),
  );

const call = (seq: number, call_id: string, tool: string, args: object) =>
  ev("event.tool.call", (e) => {
    e.seq = seq;
    e.ts = new Date(
      Date.parse("2026-10-22T10:00:00Z") + seq * 1000,
    ).toISOString();
    e.payload = { call_id, tool, args_preview: JSON.stringify(args) };
  });
const result = (seq: number, call_id: string, error = false) =>
  ev("event.tool.result", (e) => {
    e.seq = seq;
    e.ts = new Date(
      Date.parse("2026-10-22T10:00:00Z") + seq * 1000,
    ).toISOString();
    e.payload = {
      ...e.payload,
      call_id,
      error,
      result_preview: `out ${call_id}`,
      duration_ms: 1000,
    };
    if (!error) delete e.payload.error_text;
  });
const agentText = (seq: number, text: string, final: boolean) =>
  ev("event.agent.message", (e) => {
    e.seq = seq;
    e.payload = { text, final };
  });

describe("every example event renders", () => {
  // Transport only: the stream text, the subagents and the schedules above the input
  // (chat.test.tsx), and the token rate, which reaches the client as the session's
  // `output_per_s`; a retraction and the agent's task list are stored but not drawn, a side
  // answer is drawn in its question's block, the end of a live card in its card's (SPEC 0.313,
  // livecards.test.tsx), and the send that answered an ask whose question joined the target's
  // turn is drawn as that ask's reply (SPEC 0.302, relay.test.tsx).
  const names = readdirSync(WIRE)
    .filter(
      (f) =>
        f.startsWith("event.") &&
        f !== "event.agent.delta.json" &&
        f !== "event.agent.delta.reset.json" &&
        f !== "event.subagents.live.json" &&
        f !== "event.subagents.live.retry.json" &&
        f !== "event.subagents.live.workflow.json" &&
        f !== "event.retraction.json" &&
        f !== "event.tokens.rate.json" &&
        f !== "event.tasks.json" &&
        f !== "event.peer.message.reply_to_ask.json" &&
        // A mark on the message it is on (SPEC 0.311), no item of its own.
        f !== "event.agent.reaction.json" &&
        !f.startsWith("event.side.answer") &&
        !f.startsWith("event.card.ended") &&
        f !== "event.schedules.live.json",
    )
    .map((f) => f.replace(/\.json$/, ""));
  for (const [i, name] of names.entries()) {
    it(name, () => {
      const t = new Timeline();
      t.apply(ev(name, withSeq(i + 1)));
      show(t);
      // `status` is drawn only for an error with a reason (T13).
      expect(root.children.length).toBe(name === "event.status" ? 0 : 1);
    });
  }

  it("a side answer stands in its question's block, not as an item of its own (SPEC 0.232)", () => {
    const t = new Timeline();
    t.apply(ev("event.side.question", withSeq(1)));
    expect(t.sideAnswerFor("0199f3a2-7c10-7000-8000-000000000131")).toBeUndefined();
    show(t);
    expect(root.querySelector(".side-wait")?.textContent).toBe("Answering…");
    // The one with the lowest seq is shown, also when it came later (an older page).
    t.apply(ev("event.side.answer.error", withSeq(3)));
    t.apply(ev("event.side.answer", withSeq(2)));
    expect(t.items().map((i) => (i.kind === "event" ? i.event.type : i.kind))).toEqual(["side.question"]);
    expect(t.sideAnswerFor("0199f3a2-7c10-7000-8000-000000000131")?.seq).toBe(2);
    show(t);
    expect(root.children.length).toBe(1);
    expect(root.querySelector(".side-answer code")?.textContent).toBe("src/main.rs");
  });

  it("agent.delta streams into a buffer and is not stored", () => {
    const t = new Timeline();
    t.apply(ev("event.agent.delta"));
    t.apply(ev("event.agent.delta", (e) => (e.payload.text = " tests")));
    expect(t.streaming).toBe("Running tests");
    expect(t.items()).toEqual([]);
    t.apply(ev("event.agent.message"));
    expect(t.streaming).toBe("");
  });

  it("agent.delta with reset drops the text of an abandoned attempt (SPEC 0.161)", () => {
    const t = new Timeline();
    t.apply(ev("event.agent.delta"));
    t.apply(ev("event.agent.delta.reset"));
    expect(t.streaming).toBe("");
    t.apply(ev("event.agent.delta", (e) => (e.payload.text = "Retried")));
    expect(t.streaming).toBe("Retried");
  });

  it("a retraction ends the text being written, which no message ends then (SPEC 0.179)", () => {
    const t = new Timeline();
    t.apply(ev("event.agent.delta", (e) => (e.payload.text = "I can't help")));
    t.apply(ev("event.retraction"));
    expect(t.streaming).toBe("");
    t.apply(ev("event.agent.delta", (e) => (e.payload.text = "Here it is.")));
    expect(t.streaming).toBe("Here it is.");
  });

  it("an older page loaded behind the live tail ends no stream", () => {
    const t = new Timeline();
    t.apply(ev("event.agent.message", withSeq(50)));
    t.apply(ev("event.agent.delta"));
    t.applyAll([ev("event.agent.message", withSeq(10)), ev("event.status", withSeq(11))]);
    expect(t.streaming).toBe("Running");
  });
});

describe("the thinking being written (SPEC §6)", () => {
  const thinking = (text: string) =>
    ev("event.agent.delta", (e) => (e.payload = { text, thinking: true }));

  it("is drawn as the thinking it will be stored as, in its place", () => {
    const t = new Timeline();
    t.apply(ev("event.user.message", withSeq(1)));
    t.apply(thinking("Checking"));
    const { actions } = show(t);
    // As the chat draws its feed: the answer being written under the blocks.
    const draw = () =>
      act(() =>
        render(
          <>
            <ChatItems items={t.items()} actions={actions} />
            {t.streaming && <StreamingMessage text={t.streaming} />}
          </>,
          root,
        ),
      );
    // The thinking line of each block of the feed.
    const blocks = () =>
      [...root.querySelectorAll(".feed-block")].map(
        (b) => b.querySelector(".thinking summary")?.textContent,
      );
    draw();
    expect(blocks()).toEqual([undefined, "Thinking · Checking"]);
    t.apply(thinking(" the tests first"));
    draw();
    expect(blocks()).toEqual([undefined, "Thinking · Checking the tests first"]);
    expect(root.querySelector(".thinking-text")!.textContent).toBe("Checking the tests first");
    expect(t.streaming).toBe("");
    // The user opens it to read the thinking as it is written.
    const live = root.querySelector<HTMLDetailsElement>("details.thinking")!;
    act(() => {
      live.setAttribute("open", "");
      live.dispatchEvent(new Event("toggle"));
    });

    // The stored text, told apart from the live one by its full stop.
    t.apply(
      ev("event.agent.thinking", (e) => {
        e.seq = 2;
        e.payload.text = "Checking the tests first.";
      }),
    );
    draw();
    expect(t.thinking).toBeNull();
    expect(blocks()).toEqual([undefined, "Thought for 12s · Checking the tests first."]);
    // It stays open when the thinking is stored.
    const stored = root.querySelector<HTMLDetailsElement>("details.thinking")!;
    expect(stored.hasAttribute("open")).toBe(true);
    expect(stored.querySelector(".thinking-text")!.textContent).toBe("Checking the tests first.");

    t.apply(ev("event.agent.delta", (e) => (e.payload.text = "Yes.")));
    draw();
    expect(blocks()).toEqual([undefined, "Thought for 12s · Checking the tests first."]);
    expect(root.querySelector(".msg-streaming")!.textContent).toBe("Yes.");
  });

  const stored = (seq: number, text: string, duration_ms?: number) =>
    ev("event.agent.thinking", (e) => {
      e.seq = seq;
      e.payload = { text, duration_ms };
    });
  const request = (seq: number) =>
    ev("event.approval.request", (e) => {
      e.seq = seq;
      e.payload.tool = "Bash";
    });
  const turn = (seq: number, text: string) =>
    ev("event.agent.message", (e) => {
      e.seq = seq;
      e.payload = { text, final: false };
    });
  /** What each block is: its kind and key, and for a run the kinds of its rows. */
  const shape = (t: Timeline, look: "separate" | "folded") =>
    buildFeed(t.items(), t, look).map((b) =>
      b.kind === "tools" ? `${b.key}:tools[${b.rows.map((r) => r.kind[0]).join("")}]` : `${b.key}:${b.kind}`,
    );
  /** A thinking, two calls, a thinking, a call, and the thinking being written. */
  const walk = () => {
    const t = new Timeline();
    t.applyAll([
      stored(1, "Planning."),
      call(2, "c1", "Bash", { command: "ls" }),
      result(3, "c1"),
      call(4, "c2", "Read", { file_path: "a.rs" }),
      result(5, "c2"),
      stored(6, "Checking."),
      call(7, "c3", "Bash", { command: "make" }),
      result(8, "c3"),
    ]);
    t.apply(thinking("Weighing it"));
    return t;
  };

  it("separate: each thinking is a block of its own and a run holds calls only (SPEC 0.295)", () => {
    const t = walk();
    expect(shape(t, "separate")).toEqual(["e1:item", "e2:tools[cc]", "e6:item", "e7:tools[c]", "t1:item"]);
  });

  it("separate: a call that follows a thinking moves no block that was drawn before it", () => {
    const t = walk();
    const before = shape(t, "separate");
    // The thinking is stored, then the next call comes: nothing before the new blocks changes.
    t.apply(stored(9, "Weighing it."));
    const stored9 = shape(t, "separate");
    expect(stored9.slice(0, 4)).toEqual(before.slice(0, 4));
    expect(stored9).toEqual(["e1:item", "e2:tools[cc]", "e6:item", "e7:tools[c]", "t1:item"]);
    t.applyAll([call(10, "c4", "Bash", { command: "ls" }), result(11, "c4")]);
    expect(shape(t, "separate")).toEqual(["e1:item", "e2:tools[cc]", "e6:item", "e7:tools[c]", "t1:item", "e10:tools[c]"]);
  });

  it("folded: everything between two texts is one run, its thinking inside, the one being written too (SPEC 0.295)", () => {
    const t = walk();
    expect(shape(t, "folded")).toEqual(["e1:tools[tcctct]"]);
  });

  it("folded: a thinking is never a block of its own, so no block changes kind or key as the feed grows (SPEC 0.295)", () => {
    const t = new Timeline();
    // Every step of a turn that goes thinking, call, thinking, call, a request, thinking, text.
    const steps: [string, () => void][] = [
      ["a thinking being written", () => t.apply(thinking("Planning"))],
      ["stored", () => t.apply(stored(1, "Planning."))],
      ["a call", () => t.applyAll([call(2, "c1", "Bash", { command: "ls" }), result(3, "c1")])],
      ["a thinking", () => t.apply(stored(4, "Checking."))],
      ["a call and its request", () => t.applyAll([call(5, "c2", "Bash", { command: "cp a b" }), request(6)])],
      ["a thinking after the card", () => t.apply(stored(7, "Waiting."))],
      ["a text", () => t.apply(turn(8, "Done."))],
    ];
    // What is drawn before a step keeps its key and its kind through it (the thinking being
    // written keeps its key `t1` when it is stored).
    const kinds = () => buildFeed(t.items(), t, "folded").map((b) => `${b.key}:${b.kind}`);
    let seen: string[] = [];
    for (const [what, step] of steps) {
      step();
      const now = kinds();
      expect(now.filter((x) => x.endsWith(":item")), what).toEqual([]);
      expect(now.slice(0, seen.length), what).toEqual(seen);
      seen = now;
    }
    expect(shape(t, "folded")).toEqual(["t1:tools[tct]", "e6:approval", "e7:tools[t]", "e8:agent"]);
  });

  it("folded: a request that takes a run's only call leaves the thinking run before the card; separate, the thinking block", () => {
    const t = new Timeline();
    t.applyAll([stored(1, "Starting a sampler."), call(2, "c1", "Bash", { command: "cp a b" }), request(3)]);
    expect(shape(t, "folded")).toEqual(["e1:tools[t]", "e3:approval"]);
    expect(shape(t, "separate")).toEqual(["e1:item", "e3:approval"]);
  });

  for (const look of ["separate", "folded"] as const) {
    it(`${look}: the request of a call finds its run through the card of a subagent started after it`, () => {
      const t = new Timeline();
      t.applyAll([
        stored(1, "Starting both."),
        call(2, "c1", "Bash", { command: "cp a b" }),
        call(3, "c2", "Agent", { description: "Look", prompt: "p", subagent_type: "general-purpose" }),
        request(4),
      ]);
      const blocks = buildFeed(t.items(), t, look);
      const card = blocks.find((b) => b.kind === "approval");
      expect(card?.kind === "approval" && card.call?.payload.call_id).toBe("c1");
      expect(blocks.map((b) => b.kind)).toEqual(look === "folded" ? ["tools", "subagent", "approval"] : ["item", "subagent", "approval"]);
      expect(blocks[0].key).toBe("e1");
      const run = blocks[0];
      // The Bash call is the card's now, not a row of the run.
      expect(run.kind === "tools" ? run.rows.map((r) => r.kind[0]).join("") : "").toBe(look === "folded" ? "t" : "");
    });
  }

  it("folded: an agent's text ends the run, and what follows it opens another", () => {
    const t = new Timeline();
    t.applyAll([
      call(1, "c1", "Bash", { command: "ls" }),
      result(2, "c1"),
      stored(3, "Checking."),
      turn(4, "It is fine."),
      stored(5, "Again."),
      call(6, "c2", "Bash", { command: "ls" }),
      result(7, "c2"),
    ]);
    expect(shape(t, "folded")).toEqual(["e1:tools[ct]", "e4:agent", "e5:tools[tc]"]);
    expect(shape(t, "separate")).toEqual(["e1:tools[c]", "e3:item", "e4:agent", "e5:item", "e6:tools[c]"]);
  });

  it("folded: a thinking begun while a text is written stands under that text, and stays there once it is stored", () => {
    const t = new Timeline();
    t.applyAll([call(1, "c1", "Bash", { command: "ls" }), result(2, "c1")]);
    t.apply(ev("event.agent.delta", (e) => (e.payload.text = "It is fine.")));
    t.apply(thinking("Next"));
    // The text being written is drawn after the blocks; the thinking is not a row of the run above it.
    expect(shape(t, "folded")).toEqual(["e1:tools[c]", "t1:tools[t]"]);
    t.applyAll([turn(3, "It is fine."), stored(4, "Next.")]);
    expect(shape(t, "folded")).toEqual(["e1:tools[c]", "e3:agent", "e4:tools[t]"]);
  });

  for (const look of ["separate", "folded"] as const) {
    it(`${look}: a request card that takes the run's last call leaves the earlier calls in their run`, () => {
      const t = new Timeline();
      t.applyAll([
        call(1, "c1", "Read", { file_path: "a.rs" }),
        result(2, "c1"),
        stored(3, "Running it."),
        call(4, "c2", "Bash", { command: "make" }),
        request(5),
      ]);
      expect(shape(t, look)).toEqual(look === "folded" ? ["e1:tools[ct]", "e5:approval"] : ["e1:tools[c]", "e3:item", "e5:approval"]);
    });

    it(`${look}: an input typed while the thinking was written stands under it (SPEC 0.108)`, () => {
      const t = new Timeline();
      t.applyAll([
        call(1, "c1", "Bash", { command: "ls" }),
        result(2, "c1"),
        ev("event.user.message", (e) => {
          e.seq = 3;
          e.payload.during_text = true;
        }),
        stored(4, "Checking."),
      ]);
      const blocks = buildFeed(t.items(), t, look);
      const last = blocks.at(-1)!;
      expect(last.kind === "item" && last.item.kind === "event" && last.item.event.type).toBe("user.message");
      // The thinking is above it, in a run or on its own.
      const above = blocks.at(-2)!;
      expect(above.kind === "tools" ? above.rows.at(-1)!.key : above.key).toBe("e4");
    });
  }

  it("draws the thinking in the run when folded, and outside it when separate", () => {
    const t = walk();
    show(t, { thinking: "folded" });
    expect(root.querySelectorAll(".feed-block")).toHaveLength(1);
    expect(root.querySelector("details.thinking")).toBeNull();
    act(() => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    expect([...root.querySelectorAll(".tool-group-body details.thinking summary")].map((s) => s.textContent)).toEqual([
      "Thinking · Planning.",
      "Thinking · Checking.",
      "Thinking · Weighing it",
    ]);
    render(null, root);
    show(t, { thinking: "separate" });
    // Each on a block of its own, outside the runs, which hold their calls.
    expect([...root.querySelectorAll("details.thinking > summary")].map((s) => s.textContent)).toEqual([
      "Thinking · Planning.",
      "Thinking · Checking.",
      "Thinking · Weighing it",
    ]);
    expect(root.querySelectorAll(".tool-group details.thinking")).toHaveLength(0);
    expect(root.querySelectorAll(".tool-group")).toHaveLength(2);
  });

  it("says how long a stored thinking took, and nothing of one without a time", () => {
    const t = new Timeline();
    t.apply(stored(1, "Quick.", 20));
    t.apply(stored(2, "Planning.", 12_400));
    t.apply(stored(3, "Long.", 65_000));
    t.apply(stored(4, "Unknown."));
    t.apply(thinking("Weighing"));
    show(t, { thinking: "separate" });
    expect([...root.querySelectorAll("details.thinking > summary")].map((s) => s.textContent)).toEqual([
      "Thought for 1s · Quick.",
      "Thought for 12s · Planning.",
      "Thought for 1m 5s · Long.",
      "Thinking · Unknown.",
      "Thinking · Weighing",
    ]);
  });

  it("folded: the head of a run of thinking only has its thinkings' time together, none while one is written", () => {
    const t = new Timeline();
    t.applyAll([stored(1, "Planning.", 12_000), stored(2, "Checking."), stored(3, "Weighing.", 3_000)]);
    const { draw } = show(t, { thinking: "folded" });
    const head = () => root.querySelector(".tool-group-head")!.textContent;
    expect(head()).toBe("Thought for 15s · Planning.");
    t.apply(thinking("Next"));
    draw();
    expect(head()).toBe("Thinking · Planning.");
    t.apply(stored(4, "Next.", 50_000));
    draw();
    expect(head()).toBe("Thought for 1m 5s · Planning.");
  });

  it("folded: a run of thinking only has the thinking for its head, and the usual head, in the same element, once a call joins", () => {
    const t = new Timeline();
    t.apply(stored(1, "Planning the move."));
    const { draw } = show(t, { thinking: "folded" });
    const head = () => root.querySelector<HTMLButtonElement>(".tool-group-head")!;
    const first = head();
    expect(first.textContent).toBe("Thinking · Planning the move.");
    expect(first.textContent).not.toContain("tool call");
    expect(root.querySelector(".thinking")).toBeNull();
    // Opened, it shows the thinking as its row; the mark is not a pulse for a stored thinking.
    act(() => first.click());
    expect(root.querySelector(".tool-group-body .thinking-text")!.textContent).toContain("Planning the move.");
    expect(first.querySelector(".pulse-dot")).toBeNull();
    // A call joins: the same head element, the usual text, the group still open.
    t.applyAll([call(2, "c1", "Bash", { command: "ls" }), result(3, "c1")]);
    draw();
    expect(head()).toBe(first);
    expect(first.textContent).toContain("1 tool call");
    expect(first.textContent).not.toContain("Thinking");
    expect(first.getAttribute("aria-expanded")).toBe("true");
    expect(root.querySelectorAll(".tool-group-body details.thinking")).toHaveLength(1);
  });

  it("folded: a run of thinking only opens straight into each thought's text, a run with calls keeps its folded rows", () => {
    const t = new Timeline();
    t.apply(stored(1, "Planning the move."));
    t.apply(stored(2, "Checking the plan."));
    const { draw } = show(t, { thinking: "folded" });
    act(() => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    expect([...root.querySelectorAll(".tool-group-body details.thinking")].map((d) => (d as HTMLDetailsElement).open)).toEqual([true, true]);
    expect([...root.querySelectorAll(".tool-group-body .thinking-text")].map((x) => x.textContent!.trim())).toEqual([
      "Planning the move.",
      "Checking the plan.",
    ]);
    // Each takes reactions as its own message: its text under an element that says whose it is.
    expect([...root.querySelectorAll(".tool-group-body [data-rx-text]")].map((x) => x.getAttribute("data-rx-text"))).toEqual(["1", "2"]);
    // A call joins: the text the user reads stays, in the same details, now under its line.
    const first = root.querySelector<HTMLDetailsElement>(".tool-group-body details.thinking")!;
    t.applyAll([call(3, "c1", "Bash", { command: "ls" }), result(4, "c1")]);
    draw();
    expect(root.querySelector(".tool-group-body details.thinking")).toBe(first);
    expect(first.open).toBe(true);
    expect(first.classList.contains("thinking-bare")).toBe(false);
    expect(first.querySelector(".thinking-text")!.textContent).toContain("Planning the move.");
  });

  it("folded: a thought drawn closed in a run with a call keeps its line when a request takes the call", () => {
    const t = new Timeline();
    t.applyAll([stored(1, "Starting a sampler."), call(2, "c1", "Bash", { command: "cp a b" })]);
    const { draw } = show(t, { thinking: "folded" });
    act(() => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    t.apply(request(3));
    draw();
    const thought = root.querySelector<HTMLDetailsElement>(".tool-group-body details.thinking")!;
    // Bare now, but drawn closed: its line is what shows it, so the rule that hides the line
    // applies to an open one only.
    expect(thought.classList.contains("thinking-bare")).toBe(true);
    expect(thought.open).toBe(false);
    const css = readFileSync(join(__dirname, "../src/styles.css"), "utf8");
    expect(css).toMatch(/\.thinking-bare\[open\] > summary \{\s*display: none;/);
    expect(css).not.toMatch(/\.thinking-bare > summary/);
  });

  it("folded: a run of a thought and one call opens to both rows folded, the call's with its line", () => {
    const t = new Timeline();
    t.applyAll([stored(1, "Listing the folder."), call(2, "c1", "Bash", { command: "ls" }), result(3, "c1")]);
    show(t, { thinking: "folded" });
    act(() => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    const row = root.querySelector<HTMLDetailsElement>(".tool-group-body details.tool-row")!;
    expect(row.open).toBe(false);
    expect(row.classList.contains("tool-row-bare")).toBe(false);
    expect(root.querySelector<HTMLDetailsElement>(".tool-group-body details.thinking")!.open).toBe(false);
  });

  it("folded: a run of the thinking being written pulses, and stops when it is stored", () => {
    const t = new Timeline();
    t.apply(thinking("Weighing"));
    const { draw } = show(t, { thinking: "folded" });
    // The gutter's mark of the one-column feed (Compact) says the same as the head's.
    const gutter = () => root.querySelector(".feed-block > .feed-mark")!.className.replace("feed-mark feed-mark-", "");
    expect(root.querySelector(".tool-group-head")!.textContent).toBe("Thinking · Weighing");
    expect(root.querySelector(".tool-group-head .pulse-dot")).not.toBeNull();
    expect(gutter()).toBe("running");
    t.apply(stored(1, "Weighing it."));
    draw();
    expect(root.querySelector(".tool-group-head")!.textContent).toBe("Thinking · Weighing it.");
    expect(root.querySelector(".tool-group-head .pulse-dot")).toBeNull();
    expect(root.querySelector(".tool-group-head .mark")).toBeNull();
    // A stored thinking folds as a thinking does, not a call that is done.
    expect(gutter()).toBe("fold");
    // A run whose calls are done pulses again while a thinking is written in it.
    t.applyAll([call(2, "c1", "Bash", { command: "ls" }), result(3, "c1")]);
    t.apply(thinking("Next"));
    draw();
    expect(root.querySelector(".tool-group-head .pulse-dot")).not.toBeNull();
    expect(gutter()).toBe("running");
  });

  const ends: [string, (t: Timeline) => void][] = [
    [
      "the turn's end",
      (t) =>
        t.apply(
          ev("event.status", (e) => {
            e.seq = 2;
            e.payload = { state: "idle" };
          }),
        ),
    ],
    ["an answer stored", (t) => t.apply(ev("event.agent.message", withSeq(2)))],
    ["a dropped socket", (t) => t.reset()],
    // The runtime abandoned the attempt that wrote it (SPEC §4).
    ["a reset", (t) => t.apply(ev("event.agent.delta.reset"))],
    // The runtime took back what it was writing: no stored thinking ends it then.
    ["a retraction", (t) => t.apply(ev("event.retraction"))],
  ];
  for (const [what, end] of ends) {
    it(`ends with ${what}`, () => {
      const t = new Timeline();
      t.apply(ev("event.user.message", withSeq(1)));
      t.apply(thinking("Checking"));
      // Read before the end, so that the cached items are what the end has to change.
      expect(t.items().some((i) => i.kind === "event" && i.event.type === "agent.delta")).toBe(true);
      end(t);
      expect(t.thinking).toBeNull();
      expect(t.items().some((i) => i.kind === "event" && i.event.type === "agent.delta")).toBe(false);
    });
  }
});

describe("the items kept for a revision of the timeline", () => {
  it("show an invalid event that came after they were read", () => {
    const t = new Timeline();
    t.apply(ev("event.user.message", withSeq(1)));
    expect(t.items().some((i) => i.kind === "invalid")).toBe(false);
    t.addInvalid({ seq: 2 }, "bad payload");
    expect(t.items().some((i) => i.kind === "invalid")).toBe(true);
  });

  it("are empty after `clear`, also when they were read before", () => {
    const t = new Timeline();
    t.apply(ev("event.user.message", withSeq(1)));
    expect(t.items()).toHaveLength(1);
    t.clear();
    expect(t.items()).toHaveLength(0);
  });
});

describe("delivery after a dropped socket", () => {
  const input = (
    delivery: "pending" | "delivered",
    delivered_at?: string,
  ): HqcEvent =>
    ({
      event_id: "01a174c0-5a5d-7453-8440-44f0017983f2",
      session_id: "01a174be-822b-7589-b823-c8ed23a221a8",
      seq: 7,
      ts: "2026-10-25T20:28:45Z",
      author: { kind: "user", id: "u" },
      type: "user.message",
      payload: { text: "run the tests" },
      delivery,
      delivered_at,
    }) as HqcEvent;
  const status = (t: Timeline) => t.events().find((e) => e.seq === 7)?.delivery;

  it("a copy the hub sends again updates the delivery the reply left pending", () => {
    const t = new Timeline();
    t.applyReply(input("pending"));
    // The reply does not move lastSeq: the resubscription replays seq 7 anyway.
    expect(t.resumeSeq()).toBe(0);
    t.apply(input("delivered", "2026-10-25T20:28:45.3Z"));
    expect(status(t)).toBe("delivered");
    expect(t.resumeSeq()).toBe(7);
  });

  it("a late reply to POST /input does not undo a newer delivery", () => {
    const t = new Timeline();
    t.apply(input("delivered", "2026-10-25T20:28:45.3Z"));
    t.applyReply(input("pending"));
    expect(status(t)).toBe("delivered");
  });

  it("resubscribes from before an input still pending, even when later events arrived", () => {
    const t = new Timeline();
    t.apply(input("pending"));
    t.apply({
      ...input("pending"),
      event_id: "x",
      seq: 9,
      type: "status",
      payload: { state: "idle" },
      delivery: undefined,
    } as HqcEvent);
    expect(t.lastSeq).toBe(9);
    expect(t.resumeSeq()).toBe(6);
  });
});

describe("an input that came while the agent's text was being written (SPEC §6)", () => {
  const input = (seq: number, during: boolean) =>
    ev("event.user.message", (e) => {
      e.seq = seq;
      e.event_id = `0199f3a2-7c10-7000-8000-00000000020${seq}`;
      if (during) e.payload.during_text = true;
    });
  const answer = (seq: number, inReplyTo?: string) =>
    ev("event.agent.message", (e) => {
      e.seq = seq;
      e.payload = { text: "Done", final: true };
      if (inReplyTo) e.payload.in_reply_to = inReplyTo;
    });
  const order = (t: Timeline) => t.items().map((i) => i.key);
  const thought = (seq: number) => ev("event.agent.thinking", withSeq(seq));

  it("stands under the answer stored after it", () => {
    const t = new Timeline();
    t.applyAll([input(1, true), answer(2)]);
    expect(order(t)).toEqual(["e2", "e1"]);
  });

  it("only the marked inputs right before the answer go under it", () => {
    const t = new Timeline();
    t.applyAll([input(1, false), input(2, true), answer(3)]);
    expect(order(t)).toEqual(["e1", "e3", "e2"]);
  });

  it("the answer never goes above the input it answers", () => {
    const t = new Timeline();
    const u = input(1, true);
    t.applyAll([u, answer(2, u.event_id)]);
    expect(order(t)).toEqual(["e1", "e2"]);
  });

  it("an answer goes only above the inputs after the answer before it", () => {
    const t = new Timeline();
    t.applyAll([answer(1), input(2, true), answer(3), answer(4)]);
    expect(order(t)).toEqual(["e1", "e3", "e2", "e4"]);
  });

  it("a side question written during the text stands under the answer, in the order it came (SPEC 0.232)", () => {
    const side = (seq: number, during: boolean) =>
      ev("event.side.question", (e) => {
        e.seq = seq;
        e.event_id = `0199f3a2-7c10-7000-8000-00000000030${seq}`;
        if (during) e.payload.during_text = true;
      });
    // M (a message during the text), Q (a side question during it), A (the answer).
    const t = new Timeline();
    t.applyAll([input(1, true), side(2, true), answer(3)]);
    expect(order(t)).toEqual(["e3", "e1", "e2"]);
    // One asked before the text stays where it is.
    const before = new Timeline();
    before.applyAll([side(1, false), input(2, true), answer(3)]);
    expect(order(before)).toEqual(["e1", "e3", "e2"]);
  });

  it("stands under the thinking stored after it, and the answer after that stays under it", () => {
    const t = new Timeline();
    // Taken into the turn: one that waits for a turn of its own stands after the turn instead.
    const into = input(2, true);
    (into.payload as { joined?: boolean }).joined = true;
    t.applyAll([input(1, false), into, thought(3), answer(4)]);
    expect(order(t)).toEqual(["e1", "e3", "e2", "e4"]);
  });

  it("stands under the thinking being written, before and after it is stored", () => {
    const t = new Timeline();
    t.apply(input(1, false));
    t.apply(ev("event.agent.delta", (e) => (e.payload = { text: "Checking", thinking: true })));
    t.apply(input(2, true));
    expect(order(t)).toEqual(["e1", "t1", "e2"]);
    t.apply(thought(3));
    expect(order(t)).toEqual(["e1", "t1", "e2"]);
    const [, stored] = t.items();
    expect(stored.kind === "event" && stored.event.seq).toBe(3);
  });

  it("a final answer keeps its usage line in its block", () => {
    const t = new Timeline();
    t.applyAll([input(1, true), answer(2), ev("event.usage", withSeq(3))]);
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["agent", "item"]);
    const [first] = blocks;
    expect(first.kind === "agent" ? first.usage?.seq : undefined).toBe(3);
  });

  it("a final answer takes the line that says how its turn ended along", () => {
    const t = new Timeline();
    const end = (code: string, seq = 4) =>
      ev("event.system", (e) => {
        e.seq = seq;
        e.payload = { code, text: code === "turn_interrupted" ? "Interrupted" : "Turn ended early: max_turns" };
      });
    for (const code of ["turn_interrupted", "turn_ended_early"]) {
      const t = new Timeline();
      t.applyAll([input(1, true), answer(2), ev("event.usage", withSeq(3)), end(code)]);
      expect(order(t)).toEqual(["e2", "e3", "e4", "e1"]);
      // A turn that ends on an API error or an interrupt mid-reply has no `usage` line.
      const bare = new Timeline();
      bare.applyAll([input(1, true), answer(2), end(code, 3)]);
      expect(order(bare)).toEqual(["e2", "e3", "e1"]);
    }
    t.applyAll([input(1, true), answer(2), ev("event.usage", withSeq(3)), end("worker_log")]);
    expect(order(t)).toEqual(["e2", "e3", "e1", "e4"]);
  });
});

describe("an input that waits for a turn of its own (SPEC §6, §17.2)", () => {
  const at = (seq: number) =>
    new Date(Date.parse("2026-10-22T10:00:00Z") + seq * 1000).toISOString();
  const id = (seq: number) =>
    `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, "0")}`;
  /** The user's message stored at `seq`: delivered at `seq` `delivered` (the worker's ack),
   *  else pending. */
  const input = (seq: number, delivered?: number, patch: (e: any) => void = () => {}) =>
    ev("event.user.message", (e) => {
      e.seq = seq;
      e.event_id = id(seq);
      e.ts = at(seq);
      e.payload = { text: `input ${seq}`, artifact_ids: [] };
      if (delivered === undefined) {
        e.delivery = "pending";
        delete e.delivered_at;
      } else e.delivered_at = at(delivered);
      patch(e);
    });
  const final = (seq: number, inReplyTo: number) =>
    ev("event.agent.message", (e) => {
      e.seq = seq;
      e.ts = at(seq);
      e.payload = { text: `answer to ${inReplyTo}`, final: true, in_reply_to: id(inReplyTo) };
    });
  const idle = (seq: number, inReplyTo: number) =>
    ev("event.status", (e) => {
      e.seq = seq;
      e.ts = at(seq);
      e.payload = { state: "idle", in_reply_to: id(inReplyTo) };
    });
  const order = (t: Timeline) => t.items().map((i) => i.key);
  const time = (seq: number) =>
    [...root.querySelectorAll(".msg-user")]
      .find((m) => m.textContent?.includes(`input ${seq}`))!
      .querySelector(".msg-time")!.textContent;

  it("stands at the bottom while the turn runs, queued", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3),
      result(4, "a"),
      call(5, "b", "Bash", { command: "make test" }),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e3"]);
    show(t);
    expect(time(3)).toBe(`${formatTime(at(3))} · queued`);
  });

  it("delivered, stands after the turn it waited through and before the work of its own", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3),
      result(4, "a"),
      final(5, 1),
      ev("event.usage", withSeq(6)),
      idle(7, 1),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e7", "e3"]);
    t.applyDelivery({
      session_id: "s",
      event_id: id(3),
      seq: 3,
      delivery: "delivered",
      delivered_at: at(7.1),
    });
    t.applyAll([call(8, "b", "Read", { file_path: "a.rs" }), result(9, "b"), final(10, 3)]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e7", "e3", "e8", "e9", "e10"]);
    show(t);
    expect(time(3)).toBe(formatTime(at(3)));
    // The answer it waited through keeps its usage line.
    expect(root.querySelectorAll(".msg-final > .meta .usage")).toHaveLength(1);
  });

  it("one whose turn has no work (a slash command) stands before the end of its own turn", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 6.1, (e) => (e.payload.text = "/cost")),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      idle(7, 3),
      input(8, 8.1),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7", "e8"]);
  });

  it("inputs waiting one behind another take the turns in order", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 6.1),
      input(4),
      result(5, "a"),
      final(6, 1),
      call(7, "b", "Bash", { command: "ls" }),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e3", "e7", "e4"]);
    const queued = t.items().filter((i) => i.kind === "event" && i.queued);
    expect(queued.map((i) => i.key)).toEqual(["e3", "e4"]);
  });

  it("a quiet input, written into the history as the turn was stopped, stands after that turn and never waits", () => {
    // SPEC 0.231: E3 and E4 were typed during the turn of E1; Stop ended it and the worker wrote
    // them into the agent's history without a turn: delivered after its end, `quiet`. The waiting
    // one, E8, was typed after Stop and has the turn of its own. The hub gives each
    // `joined_after`: the last event stored before the worker's ack, the `status idle` (E7).
    const quietly = (e: any) => ((e.payload.quiet = true), (e.payload.joined_after = 7));
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 7.1, quietly),
      input(4, 7.2, quietly),
      result(5, "a"),
      final(6, 1),
      idle(7, 1),
      input(8, 7.3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e7", "e3", "e4", "e8"]);
    expect(t.items().filter((i) => i.kind === "event" && i.queued)).toEqual([]);
    show(t);
    expect(time(3)).toBe(formatTime(at(3)));
    // The same through a `delivery` frame: it waits until the hub says it was written quiet.
    const live = new Timeline();
    live.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
    ]);
    expect(order(live)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3"]);
    live.applyDelivery({
      session_id: "s",
      event_id: id(3),
      seq: 3,
      delivery: "delivered",
      delivered_at: at(7.1),
      quiet: true,
      joined_after: 6,
    });
    expect(order(live)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3"]);
    expect(live.items().filter((i) => i.kind === "event" && i.queued)).toEqual([]);
    // Delivered, not quiet, it stands as it did.
    const plain = new Timeline();
    plain.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 7.1),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      call(7, "b", "Bash", { command: "ls" }),
    ]);
    expect(order(plain)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7"]);
    expect(plain.items().find((i) => i.key === "e3")).toMatchObject({ queued: true });
  });

  it("a quiet input stands after the turn that was stopped, not the one it was typed in", () => {
    // SPEC 0.231: T1 answers an `hqc_ask`, nothing is injected into it. A (3) and Q (4) are typed
    // meanwhile; A runs as T2 (delivered at 6.5), Q is injected into T2 and the Stop cancels it:
    // delivered quiet at 9.1. The agent's history has A, then Q.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 6.5),
      input(4, 9.1, (e) => ((e.payload.quiet = true), (e.payload.joined_after = 11))),
      result(5, "a"),
      final(6, 1),
      idle(7, 1),
      call(8, "b", "Bash", { command: "ls" }),
      result(9, "b"),
      final(10, 3),
      idle(11, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e7", "e3", "e8", "e9", "e10", "e11", "e4"]);
    expect(t.items().filter((i) => i.kind === "event" && i.key === "e4" && i.queued)).toEqual([]);
  });

  it("a joined input behind a waiting one stays behind it: two inputs carried past a final answer", () => {
    // Both written during the thinking of a turn with no calls (DrZlo13/hqc#42): the CLI runs
    // the first as the next turn, the second joins that turn.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      ev("event.agent.thinking", (e) => ((e.seq = 2), (e.ts = at(2)))),
      input(3, 6.1),
      input(4, 7.1, (e) => (e.payload.joined = true)),
      final(5, 1),
      idle(6, 1),
      ev("event.agent.thinking", (e) => ((e.seq = 7), (e.ts = at(7)))),
      final(8, 4),
      idle(9, 4),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e3", "e4", "e7", "e8", "e9"]);
  });

  it("delivered with no turn of its own, stands before the next input that opens a turn", () => {
    // Before the `joined` mark: E3 was typed during the turn of E1 and the runtime took it into
    // that turn (delivered at 4.5), so the end of that turn names E1. The later turns each start
    // from an input of their own; E3 must not wait at the bottom for a turn that never comes.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 4.5),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      input(7, 7.1),
      final(8, 7),
      idle(9, 7),
      input(10, 10.1),
      call(11, "b", "Bash", { command: "ls" }),
      result(12, "b"),
      final(13, 10),
      idle(14, 10),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7", "e8", "e9", "e10", "e11", "e12", "e13", "e14"]);
    show(t);
    expect(time(3)).toBe(formatTime(at(3)));
    // Still pending, it keeps waiting at the bottom past the later turns.
    const pending = new Timeline();
    pending.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      input(7, 7.1),
      final(8, 7),
      idle(9, 7),
    ]);
    expect(order(pending)).toEqual(["e1", "e2", "e4", "e5", "e6", "e7", "e8", "e9", "e3"]);
  });

  it("a joined input that went past a waiting one stands at its own place", () => {
    // X waited for a turn of its own and was delivered at 7.1; P1 joined the running turn at 4.5.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      ev("event.agent.thinking", (e) => ((e.seq = 2), (e.ts = at(2)))),
      input(3, 7.1),
      input(4, 4.5, (e) => (e.payload.joined = true)),
      final(5, 1),
      idle(6, 1),
      ev("event.agent.thinking", (e) => ((e.seq = 7), (e.ts = at(7)))),
      final(8, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7", "e8"]);
  });

  it("a joined input stands behind the last waiting input delivered before it, not at the end of them", () => {
    // K waits (delivered 7.1), then X (delivered 12.1); e joined at 8.5, in K's turn, past X.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      ev("event.agent.thinking", (e) => ((e.seq = 2), (e.ts = at(2)))),
      input(3, 7.1),
      input(4, 12.1),
      input(5, 8.5, (e) => (e.payload.joined = true)),
      final(6, 1),
      idle(7, 1),
      ev("event.agent.thinking", (e) => ((e.seq = 8), (e.ts = at(8)))),
      final(9, 3),
      idle(10, 3),
      ev("event.agent.thinking", (e) => ((e.seq = 11), (e.ts = at(11)))),
      final(12, 4),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e6", "e7", "e3", "e5", "e8", "e9", "e10", "e4", "e11", "e12"]);
  });

  it("a send of another session that joined the turn stands behind the waiting input like a joined message", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      ev("event.agent.thinking", (e) => ((e.seq = 2), (e.ts = at(2)))),
      input(3, 6.1),
      ev("event.peer.message", (e) => {
        e.seq = 4;
        e.event_id = id(4);
        e.ts = at(4);
        e.delivery = "delivered";
        e.delivered_at = at(7.1);
        e.payload = { from_session_id: id(99), text: "FYI", mode: "send", joined: true } as any;
      }),
      final(5, 1),
      idle(6, 1),
      ev("event.agent.thinking", (e) => ((e.seq = 7), (e.ts = at(7)))),
      final(8, 3),
      idle(9, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e3", "e4", "e7", "e8", "e9"]);
  });

  it("a joined input behind a waiting one stays behind it: inputs during a turn another session's question started", () => {
    const t = new Timeline();
    t.applyAll([
      ev("event.peer.message", (e) => {
        e.seq = 1;
        e.event_id = id(1);
        e.ts = at(1);
        e.delivery = "delivered";
        e.delivered_at = at(1.2);
      }),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 8.1),
      input(4, 10.1, (e) => (e.payload.joined = true)),
      result(5, "a"),
      final(6, 1),
      ev("event.usage", withSeq(7)),
      idle(8, 1),
      call(9, "b", "Bash", { command: "ls" }),
      result(10, "b"),
      final(11, 3),
      idle(12, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e7", "e8", "e3", "e4", "e9", "e10", "e11", "e12"]);
  });

  it("an input the agent took after its calls stands where it took it (`joined_after`)", () => {
    // The text and the calls came before the agent saw the second message: it stands after the
    // last of them (the hub's `joined_after`), not at its own `seq` above the whole turn.
    const think = (seq: number) => ev("event.agent.thinking", (e) => ((e.seq = seq), (e.ts = at(seq))));
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      input(2, 5, (e) => ((e.payload.joined = true), (e.payload.during_text = true), (e.payload.joined_after = 8))),
      think(3),
      agentText(4, "Looking.", false),
      call(5, "a", "Bash", { command: "ls" }),
      call(6, "b", "Read", { file_path: "a.rs" }),
      result(7, "a"),
      result(8, "b"),
      think(9),
      call(10, "c", "Bash", { command: "pwd" }),
      result(11, "c"),
      final(12, 1),
      idle(13, 1),
    ]);
    expect(order(t)).toEqual(["e1", "e3", "e4", "e5", "e6", "e7", "e8", "e2", "e9", "e10", "e11", "e12", "e13"]);
  });

  it("inputs taken behind the same event keep their seq order", () => {
    const t = new Timeline();
    const joinedAfter = (n: number) => (e: any) => ((e.payload.joined = true), (e.payload.joined_after = n));
    t.applyAll([
      input(1, 1.2),
      input(2, 5, joinedAfter(5)),
      input(3, 5.5, joinedAfter(5)),
      call(4, "a", "Bash", { command: "ls" }),
      result(5, "a"),
      call(6, "b", "Bash", { command: "pwd" }),
      result(7, "b"),
    ]);
    expect(order(t)).toEqual(["e1", "e4", "e5", "e2", "e3", "e6", "e7"]);
  });

  it("a joined input behind a waiting one goes after its anchor inside the waiting one's turn", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      ev("event.agent.thinking", (e) => ((e.seq = 2), (e.ts = at(2)))),
      input(3, 6.1),
      input(4, 7.1, (e) => ((e.payload.joined = true), (e.payload.joined_after = 7))),
      final(5, 1),
      idle(6, 1),
      ev("event.agent.thinking", (e) => ((e.seq = 7), (e.ts = at(7)))),
      final(8, 3),
      idle(9, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e5", "e6", "e3", "e7", "e4", "e8", "e9"]);
  });

  it("one the runtime took into a turn that was then lost stands in that turn, not queued at the bottom", () => {
    // The runtime ran a turn by itself, took input 2 into it (a plain ack: the worker wrote it
    // as a turn) and input 3 joined behind it, then its process died. The hub's `turn_lost`
    // names no input, and the next turn is input 8's.
    const t = new Timeline();
    t.applyAll([
      call(1, "a", "Bash", { command: "make" }),
      input(2, 4.5),
      input(3, 4.6, (e) => ((e.payload.joined = true), (e.payload.joined_after = 4))),
      result(4, "a"),
      agentText(5, "On it.", false),
      call(6, "b", "Bash", { command: "make flash" }),
      ev("event.system", (e) => {
        e.seq = 7;
        e.ts = at(7);
        e.payload = { code: "turn_lost", text: "The agent process stopped during a turn; the turn was lost" };
      }),
      input(8, 8.1),
      final(9, 8),
      idle(10, 8),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e3", "e5", "e6", "e7", "e8", "e9", "e10"]);
    show(t);
    expect(time(2)).toBe(formatTime(at(2)));
  });

  it("one delivered after its turn was lost waited through that turn", () => {
    const t = new Timeline();
    t.applyAll([
      call(1, "a", "Bash", { command: "make" }),
      input(2, 7.5),
      ev("event.system", (e) => {
        e.seq = 3;
        e.ts = at(7);
        e.payload = { code: "turn_lost", text: "The agent process stopped during a turn; the turn was lost" };
      }),
      call(4, "b", "Bash", { command: "make" }),
      final(5, 2),
    ]);
    expect(order(t)).toEqual(["e1", "e3", "e2", "e4", "e5"]);
  });

  it("a delivery frame with joined_after moves a live message, and it is kept when the hub copy comes again", () => {
    const t = new Timeline();
    t.applyAll([input(1, 1.2), input(2), call(3, "a", "Bash", { command: "ls" }), result(4, "a"), agentText(5, "Next", false)]);
    expect(order(t)).toEqual(["e1", "e3", "e4", "e5", "e2"]);
    t.applyDelivery({
      session_id: "s",
      event_id: id(2),
      seq: 2,
      delivery: "delivered",
      delivered_at: at(6),
      joined: true,
      joined_after: 4,
    });
    expect(order(t)).toEqual(["e1", "e3", "e4", "e2", "e5"]);
    // The copy a reload brings carries it the same way.
    const fresh = new Timeline();
    fresh.applyAll([input(1, 1.2), input(2), call(3, "a", "Bash", { command: "ls" }), result(4, "a"), agentText(5, "Next", false)]);
    fresh.refresh([input(2, 6, (e) => ((e.payload.joined = true), (e.payload.joined_after = 4)))]);
    expect(order(fresh)).toEqual(["e1", "e3", "e4", "e2", "e5"]);
  });

  it("a text goes above an input that came while it was written past one the agent took later", () => {
    // e2 came while "Looking." was written; e3 the agent took after it. The text goes above both,
    // and e3 stays behind its place.
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      input(2, 5, (e) => (e.payload.during_text = true)),
      input(3, 5.5, (e) => ((e.payload.joined = true), (e.payload.during_text = true), (e.payload.joined_after = 4))),
      agentText(4, "Looking.", false),
    ]);
    expect(order(t)).toEqual(["e1", "e4", "e2", "e3"]);
  });

  it("the thinking being written stands under an input the agent took before it began", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      input(2, 5, (e) => ((e.payload.joined = true), (e.payload.during_text = true), (e.payload.joined_after = 4))),
      call(3, "a", "Bash", { command: "ls" }),
      result(4, "a"),
    ]);
    t.apply(ev("event.agent.delta", (e) => (e.payload = { text: "Checking", thinking: true })));
    expect(order(t)).toEqual(["e1", "e3", "e4", "e2", "t1"]);
  });

  it("a /compact typed during a turn stands above the compaction it started", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 7.1, (e) => (e.payload.text = "/compact")),
      result(4, "a"),
      final(5, 1),
      ev("event.usage", withSeq(6)),
      idle(7, 1),
      ev("event.system", (e) => {
        e.seq = 8;
        e.payload = { code: "context_compacted", text: "Summary of the conversation" };
      }),
      ev("event.usage", (e) => ((e.seq = 9), (e.payload = { input_tokens: 0, output_tokens: 0, cost_usd: 0.0014 }))),
      idle(10, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e7", "e3", "e8", "e9", "e10"]);
  });

  // SPEC 0.218: the adapter sends a slash command's output as `system command_output`, no
  // longer as the agent's message, and a command typed during a turn still stands above it.
  it("a slash command typed during a turn stands above its output", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 7.1, (e) => (e.payload.text = "/goal clear")),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      ev("event.system", (e) => {
        e.seq = 7;
        e.payload = { code: "command_output", text: "Goal cleared: tests pass" };
      }),
      idle(8, 3),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7", "e8"]);
  });

  it("a turn lost right after it was taken ends the waiting input's own turn", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 6.1),
      result(4, "a"),
      final(5, 1),
      idle(6, 1),
      ev("event.system", (e) => {
        e.seq = 7;
        e.payload = { code: "turn_lost", text: "The agent process stopped during a turn; the turn was lost" };
      }),
      input(8, 8.1),
      call(9, "b", "Bash", { command: "ls" }),
      final(10, 8),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e5", "e6", "e3", "e7", "e8", "e9", "e10"]);
  });

  it("one written during the text waits behind the one queued before it, live and once the text is stored", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3),
      result(4, "a"),
      input(5, undefined, (e) => (e.payload.during_text = true)),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e3", "e5"]);
    t.applyAll([final(6, 1), ev("event.usage", withSeq(7))]);
    expect(order(t)).toEqual(["e1", "e2", "e4", "e6", "e7", "e3", "e5"]);
  });

  it("one written during the agent's thinking or text and taken after that turn stands after it", () => {
    // A real session's events: 180 came while the thinking of 179's turn streamed, the agent
    // took it five seconds after that turn ended and answered it in a turn of its own.
    const thinking = (seq: number) => ev("event.agent.thinking", (e) => ((e.seq = seq), (e.ts = at(seq))));
    const t = new Timeline();
    t.applyAll([
      input(179, 179.5),
      input(180, undefined, (e) => (e.payload.during_text = true)),
      thinking(181),
      final(182, 179),
      ev("event.usage", withSeq(183)),
      idle(184, 179),
    ]);
    expect(order(t)).toEqual(["e179", "e181", "e182", "e183", "e184", "e180"]);
    show(t);
    expect(time(180)).toBe(`${formatTime(at(180))} · queued`);
    t.applyDelivery({
      session_id: "s",
      event_id: id(180),
      seq: 180,
      delivery: "delivered",
      delivered_at: at(184.5),
    });
    t.applyAll([thinking(185), final(186, 180), ev("event.usage", withSeq(187)), idle(188, 180)]);
    expect(order(t)).toEqual(["e179", "e181", "e182", "e183", "e184", "e180", "e185", "e186", "e187", "e188"]);
  });

  it("the text that starts the own turn of one written during the text stays under it", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      result(3, "a"),
      input(4, 6.1, (e) => (e.payload.during_text = true)),
      final(5, 1),
      idle(6, 1),
      ev("event.agent.message", (e) => {
        e.seq = 7;
        e.ts = at(7);
        e.payload = { text: "Let me look.", final: false };
      }),
      call(8, "b", "Read", { file_path: "a.rs" }),
      result(9, "b"),
      final(10, 4),
      idle(11, 4),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e3", "e5", "e6", "e4", "e7", "e8", "e9", "e10", "e11"]);
  });

  it("a question from another session waits too, and says so", () => {
    const t = new Timeline();
    t.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      ev("event.peer.message", withSeq(3)),
    ]);
    expect(order(t)).toEqual(["e1", "e2", "e3"]);
    t.apply(result(4, "a"));
    expect(order(t)).toEqual(["e1", "e2", "e4", "e3"]);
    show(t);
    expect(root.querySelector(".relay-when")!.textContent).toBe(
      `${formatTime("2026-10-22T10:00:00Z")} · queued`,
    );
  });

  it("stands under the thinking being written, as do one written during it and a message not stored yet", () => {
    const t = new Timeline();
    t.applyAll([input(1, 1.2), call(2, "a", "Bash", { command: "make" }), input(3), result(4, "a")]);
    t.apply(ev("event.agent.delta", (e) => (e.payload = { text: "Checking", thinking: true })));
    t.apply(input(5, undefined, (e) => (e.payload.during_text = true)));
    // The inputs above carry the example's `op-1`.
    t.addPending("op-2", "typed while it thinks");
    expect(order(t)).toEqual(["e1", "e2", "e4", "t1", "e3", "e5", "p-op-2"]);
  });

  it("keeps its place: sent while no turn ran, joined to the turn, or mirrored", () => {
    const t = new Timeline();
    t.applyAll([input(1, 1.2), final(2, 1), input(3)]);
    expect(order(t)).toEqual(["e1", "e2", "e3"]);
    show(t);
    expect(time(3)).toBe(`${formatTime(at(3))} · awaiting delivery`);
    const joined = new Timeline();
    joined.applyAll([
      input(1, 1.2),
      call(2, "a", "Bash", { command: "make" }),
      input(3, 4.1, (e) => (e.payload.joined = true)),
      result(4, "a"),
      final(5, 1),
    ]);
    expect(order(joined)).toEqual(["e1", "e2", "e3", "e4", "e5"]);
    // A message typed in VS Code during a turn, mirrored where the CLI took it (SPEC §9.1).
    const mirrored = new Timeline();
    mirrored.applyAll([
      input(1, 1),
      call(2, "a", "Bash", { command: "make" }),
      result(3, "a"),
      input(4, 4),
      final(5, 1),
    ]);
    expect(order(mirrored)).toEqual(["e1", "e2", "e3", "e4", "e5"]);
  });
});

describe("unknown and invalid events", () => {
  it("renders an unknown type as a collapsed card", () => {
    const t = new Timeline();
    t.apply(ev("event.unknown"));
    show(t);
    const card = root.querySelector("details.card-unknown")!;
    expect(card).not.toBeNull();
    expect(card.hasAttribute("open")).toBe(false);
    expect(card.querySelector("summary")!.textContent).toContain(
      "Unknown event",
    );
    expect(card.querySelector("summary")!.textContent).toContain("plan.update");
  });

  it("renders a known type with a broken payload as an invalid card", () => {
    const t = new Timeline();
    const bad = raw("event.tool.call");
    delete bad.payload.tool;
    t.addInvalid(bad, "tool: expected a string");
    show(t);
    expect(root.querySelector(".card-invalid summary")!.textContent).toContain(
      "tool.call",
    );
  });
});

describe("approval.request (T26 card)", () => {
  it("has exactly one button per option, captioned by canonical", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request"));
    show(t);
    const options = raw("event.approval.request").payload.options;
    const buttons = optionButtons();
    expect(buttons.map((b) => b.getAttribute("data-option")).sort()).toEqual(
      options.map((o: any) => o.id).sort(),
    );
    for (const o of options) {
      const b = buttons.find((x) => x.getAttribute("data-option") === o.id)!;
      expect(b.textContent).toContain(
        CANONICAL_LABELS[o.canonical as keyof typeof CANONICAL_LABELS],
      );
    }
    // "Allow" first; the key hints only on the card the keys answer.
    expect(buttons[0].getAttribute("data-canonical")).toBe("once");
    expect(root.querySelector(".kbd")).toBeNull();
  });

  it("shows ⏎ on Allow and Esc on Deny when the keys answer this card", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request"));
    show(t, { hotkeyRequest: raw("event.approval.request").payload.request_id });
    expect(optionButtons()[0].querySelector(".kbd")!.textContent).toBe("⏎");
    expect(root.querySelector('[data-option="deny"] .kbd')!.textContent).toBe(
      "Esc",
    );
  });

  it("says what is asked, for how long, and shows the command", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request"));
    show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The agent wants to run a command",
    );
    expect(root.querySelector(".perm-sub")!.textContent).toBe("Bash");
    expect(root.querySelector(".perm-what")!.textContent).toBe("$ cargo test");
    // ts 10:00:00, now 10:30:00.
    expect(root.querySelector(".perm-timer")!.textContent).toBe(
      "waiting 30:00",
    );
  });

  it("names the subagent that asks", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request.subagent"));
    show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "Subagent “Fix schematic power nets in import” wants to run a command",
    );
  });

  it("names the subagent on a phone's sheet too", () => {
    const sheet = (e: HqcEvent) => {
      const t = new Timeline();
      t.apply(e);
      root = document.createElement("div");
      document.body.appendChild(root);
      const actions: ChatActions = {
        timeline: t,
        thinking: "separate",
        approve: vi.fn(async () => {}),
        answer: vi.fn(async () => {}),
        resend: vi.fn(),
        discard: vi.fn(),
        openArtifact: vi.fn(),
      };
      act(() => render(<PermissionBlock event={e as EventOf<"approval.request">} actions={actions} sheet />, root));
      return root.querySelector(".perm-sheet .perm-title")!.textContent;
    };
    expect(sheet(ev("event.approval.request.subagent"))).toBe(
      "Subagent “Fix schematic power nets in import”: run the command?",
    );
    render(null, root);
    expect(sheet(ev("event.approval.request"))).toBe("Run the command?");
  });

  describe("the call on the card (SPEC 0.207)", () => {
    const script = "cat > x.py <<'EOF'\nimport sys\nprint(sys.argv)\nEOF\npython3 x.py /etc/passwd";
    const asking = (tool: string, description: string, args?: object | string, seq = 2) =>
      ev("event.approval.request", (e) => {
        e.seq = seq;
        e.payload = { ...e.payload, tool, description, rule_suggestions: [] };
        if (args !== undefined) e.payload.args_preview = typeof args === "string" ? args : JSON.stringify(args);
      });
    const card = (...events: HqcEvent[]) => {
      const t = new Timeline();
      for (const e of events) t.apply(e);
      show(t, { workspaceRoot: "/w/hqc" });
    };
    const text = (sel: string) => root.querySelector(sel)?.textContent;

    it("shows the whole of a multi-line command when the call stands right before the request", () => {
      const args = { description: "Write and run a script", command: script };
      card(call(1, "a", "Bash", args), asking("Bash", `Write and run a script\n${script}`));
      expect(text(".perm-what")).toBe(`$ ${script}`);
      expect(text(".perm-sub")).toBe("Bash · Write and run a script");
      expect(root.querySelector(".perm-cut")).toBeNull();
      // The paths of every line count for the warning, not those of the first only.
      expect(text(".perm-note")).toContain("/etc/passwd");
    });

    it("shows the whole command of a request that has no call, from its own arguments", () => {
      const args = { description: "Write and run a script", command: script };
      card(asking("Bash", `Write and run a script\n${script}`, args));
      expect(text(".perm-what")).toBe(`$ ${script}`);
      expect(text(".perm-sub")).toBe("Bash · Write and run a script");
    });

    it("shows a one-line command of 500 characters without cutting it", () => {
      const long = `echo ${"a".repeat(495)}`;
      const args = { description: "Print", command: long };
      card(call(1, "a", "Bash", args), asking("Bash", `Print\n${long}`, args));
      expect(text(".perm-what")).toBe(`$ ${long}`);
      expect(text(".perm-what")).not.toContain("…");
    });

    it("says that a command cut at 4 KB is cut", () => {
      const cut = JSON.stringify({ description: "Big", command: `${script}\n${"x".repeat(5000)}` }).slice(0, 4096);
      card(asking("Bash", "Big\nscript", cut));
      expect(text(".perm-what")!.startsWith("$ cat > x.py")).toBe(true);
      expect(text(".perm-cut")).toBe("The command is cut at 4 KB: the rest is not shown.");
    });

    it("says the command is cut, not the other fields, when a Bash call with other fields is cut in its command", () => {
      const cut = JSON.stringify({ run_in_background: true, description: "Big", command: `${script}\n${"x".repeat(5000)}` }).slice(0, 4096);
      card(asking("Bash", "Big\nscript", cut));
      expect(text(".perm-what")!.startsWith("$ cat > x.py")).toBe(true);
      expect(text(".perm-args pre")).toBe('"run_in_background": true');
      // One mark, about the command; the arguments under it are whole.
      expect([...root.querySelectorAll(".perm-cut")].map((m) => m.textContent)).toEqual([
        "The command is cut at 4 KB: the rest is not shown.",
      ]);
    });

    it("keeps the arguments' own cut mark when the cut is in a field after a whole command", () => {
      const cut = JSON.stringify({ command: "sleep 5", description: "Wait", note: "x".repeat(5000) }).slice(0, 4096);
      card(asking("Bash", "Wait\nsleep 5", cut));
      expect(text(".perm-what")).toBe("$ sleep 5");
      expect([...root.querySelectorAll(".perm-cut")].map((m) => m.textContent)).toEqual([
        "The preview is cut at 4 KB: the rest of the arguments are not shown.",
      ]);
    });

    // happy-dom lays nothing out: a box "scrolls" when the stub says its content is taller.
    const scrolling = (boxes: Record<string, boolean>) => {
      vi.restoreAllMocks();
      const box = (el: Element) => (el.parentElement!.classList.contains("perm-what") ? "what" : "args");
      vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) {
        return boxes[box(this)] ? 500 : 100;
      });
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => 240);
    };
    afterEach(() => {
      vi.restoreAllMocks();
    });
    const lines = (n: number) => Array.from({ length: n }, (_, i) => `echo ${i}`).join("\n");

    it("counts the lines of a command whose box scrolls, once for a final line break, and only then", () => {
      scrolling({ what: true });
      card(asking("Bash", "Ten\nx", { command: `${lines(10)}\n` }));
      expect(text(".perm-lines")).toBe("10 lines: the box scrolls");
      document.body.innerHTML = "";
      // One long line wraps in a narrow frame and scrolls as well.
      card(asking("Bash", "Long\nx", { command: `echo ${"a".repeat(350)}` }));
      expect(text(".perm-lines")).toBe("The command scrolls in the box");
      document.body.innerHTML = "";
      scrolling({ what: false });
      card(asking("Bash", "Ten\nx", { command: lines(10) }));
      expect(root.querySelector(".perm-lines")).toBeNull();
    });

    it("says that the frame of a call with one argument scrolls, when it does", () => {
      scrolling({ what: true });
      card(asking("mcp__web__open", "mcp__web__open", { url: `https://example.com/${"a".repeat(300)}` }));
      expect(text(".perm-lines")).toBe("The call scrolls in the box");
      document.body.innerHTML = "";
      scrolling({ what: false });
      card(asking("mcp__web__open", "mcp__web__open", { url: "https://example.com/" }));
      expect(root.querySelector(".perm-lines")).toBeNull();
    });

    it("says that the box of the arguments scrolls, when it does", () => {
      const args = { description: "Wait", command: "sleep 5", run_in_background: true };
      scrolling({ args: true });
      card(asking("Bash", "Wait\nsleep 5", args));
      expect(text(".perm-args .perm-lines")).toBe("The arguments scroll in the box");
      expect(root.querySelector(".perm-what + .perm-lines")).toBeNull();
      document.body.innerHTML = "";
      scrolling({ args: false });
      card(asking("Bash", "Wait\nsleep 5", args));
      expect(root.querySelector(".perm-lines")).toBeNull();
    });

    it("shows a single long or multi-line argument of an MCP call as a block, not as one line", () => {
      const code = "import os\nprint(os.getcwd())\nprint('done')";
      card(asking("mcp__py__run", "mcp__py__run", { code }));
      expect(text(".perm-args pre")).toBe(argsText(JSON.stringify({ code }))!.text);
      expect(root.querySelector(".perm-what")).toBeNull();
      document.body.innerHTML = "";
      const long = { code: "x".repeat(450) };
      card(asking("mcp__py__run", "mcp__py__run", long));
      expect(text(".perm-args pre")).toContain("x".repeat(450));
      // One object argument is told by the row as `key: {json}` and cut at 400 as well.
      document.body.innerHTML = "";
      const object = { options: { list: Array.from({ length: 60 }, (_, i) => `item-${i}`) } };
      card(asking("mcp__py__run", "mcp__py__run", object));
      expect(text(".perm-args pre")).toContain("item-59");
      expect(root.querySelector(".perm-what")).toBeNull();
    });

    it("keeps the description line with the arguments of a request from an old worker that has no call to read them from", () => {
      const line = 'mcp__chat__send {"to":"bob","message":"hi"}';
      card(asking("mcp__chat__send", line));
      expect(text(".perm-sub")).toBe(`send (chat) · ${line}`);
    });

    it("falls back to the description when the arguments have no command or are not JSON", () => {
      card(asking("Bash", "List the folder\nls /tmp", { foo: 1 }));
      expect(text(".perm-what")).toBe("$ ls /tmp");
      expect(text(".perm-sub")).toBe("Bash · List the folder");
      expect(root.querySelector(".perm-args")).toBeNull();
      card(asking("Bash", "List the folder\nls /tmp", "not json"));
      expect(text(".perm-what")).toBe("$ ls /tmp");
    });

    it("shows every argument of an MCP call as indented JSON instead of the frame", () => {
      const args = { to: "bob", message: "hi there", channel: "ops" };
      card(asking("mcp__chat__send", `mcp__chat__send ${JSON.stringify(args)}`, args));
      expect(text(".perm-args pre")).toBe(argsText(JSON.stringify(args))!.text);
      expect(root.querySelector(".perm-what")).toBeNull();
      expect(text(".perm-sub")).toBe("send (chat)");
    });

    it("keeps the frame for a call with one argument", () => {
      card(asking("mcp__probe-bench__home", "mcp__probe-bench__home", { axis: "z" }));
      expect(text(".perm-what pre")).toBe('axis: "z"');
      expect(root.querySelector(".perm-args")).toBeNull();
    });

    it("shows what a Bash call has besides its command under the command", () => {
      const args = { description: "Wait", command: "sleep 5", run_in_background: true };
      card(asking("Bash", "Wait\nsleep 5", args));
      expect(text(".perm-what")).toBe("$ sleep 5");
      expect(text(".perm-args pre")).toBe(argsText(JSON.stringify(args), ["command", "description"])!.text);
      expect(text(".perm-args pre")).toContain('"run_in_background": true');
      expect(text(".perm-args pre")).not.toContain("sleep");
    });

    it("leaves a Bash call's timeout off the card", () => {
      // A timeout alone besides the command: no block under it.
      card(asking("Bash", "Wait\nsleep 5", { description: "Wait", command: "sleep 5", timeout: 400000 }));
      expect(text(".perm-what")).toBe("$ sleep 5");
      expect(root.querySelector(".perm-args")).toBeNull();
      document.body.innerHTML = "";
      // With other fields, the block shows them without the timeout.
      card(asking("Bash", "Wait\nsleep 5", { description: "Wait", command: "sleep 5", timeout: 400000, run_in_background: true }));
      expect(text(".perm-args pre")).toBe('"run_in_background": true');
    });

    it("says what Always allow and Always in this session grant, on the line under the buttons and in the tooltips", () => {
      card(ev("event.approval.request.grants"));
      const lines = [...root.querySelectorAll(".perm-grants li")].map((l) => l.textContent);
      expect(lines).toEqual([
        "Always in this session — Bash(npm test *) and this exact call, until the agent's process ends",
        "Always allow — writes Bash(npm test *) to .claude/settings.local.json at the root of the session's git repository (outside one, of its folder): every Claude Code session there",
      ]);
      expect(root.querySelector(".perm-grants code")!.textContent).toBe("Bash(npm test *)");
      const title = (id: string) => root.querySelector(`[data-option="${id}"]`)!.getAttribute("title");
      expect(title("session")).toBe(
        "Allows Bash(npm test *) and this exact call until the agent's process ends.",
      );
      expect(title("always")).toBe(
        "Writes Bash(npm test *) to .claude/settings.local.json at the root of the session's git repository (outside one, of its folder): every Claude Code session there.",
      );
      expect(title("once")).toBe("Allow once");
    });

    it("says only the exact call when a session grant has no rules; without a grant the tooltip is the label and no line shows", () => {
      card(
        ev("event.approval.request.grants", (e) => {
          e.payload.options[1].grant = { place: "session", exact: true };
          e.payload.options.splice(2, 1);
        }),
      );
      expect(text(".perm-grants li")).toBe("Always in this session — only this exact call, until the agent's process ends");
      document.body.innerHTML = "";
      card(ev("event.approval.request"));
      expect(root.querySelector(".perm-grants")).toBeNull();
      expect(root.querySelector('[data-option="allow_session"]')!.getAttribute("title")).toBe("Allow for this session");
    });
  });

  it("explains policy_hint allow and a path outside the workspace, nothing otherwise", () => {
    const req = (seq: number, id: string, description: string, hint?: string) =>
      ev("event.approval.request", (e) => {
        e.seq = seq;
        e.event_id = `0199f3a2-7c10-7000-8000-0000000001b${seq}`;
        e.payload.request_id = id;
        e.payload.description = description;
        if (hint) e.payload.policy_hint = hint;
        else delete e.payload.policy_hint;
      });
    const t = new Timeline();
    t.apply(req(1, "r1", "List root directory\nls /", "allow"));
    t.apply(req(2, "r2", "cargo test", "allow"));
    t.apply(req(3, "r3", "Show a file\ncat ~/notes.txt"));
    t.apply(req(4, "r4", "ls src"));
    show(t, { workspaceRoot: "/Users/me/work/hqc" });
    const cards = [...root.querySelectorAll(".perm")];
    expect(cards[0].querySelector(".perm-sub")!.textContent).toBe(
      "Bash · List root directory",
    );
    expect(cards[0].querySelector(".perm-what")!.textContent).toBe("$ ls /");
    expect(cards[0].querySelector(".perm-note")!.textContent).toBe(
      "A worker rule allows Bash, but Claude Code asked anyway: the path / is outside the working folder ~/work/hqc.",
    );
    expect(cards[1].querySelector(".perm-note")!.textContent).toBe(
      "A worker rule allows Bash, but Claude Code asked anyway.",
    );
    expect(cards[2].querySelector(".perm-note")!.textContent).toBe(
      "The path ~/notes.txt is outside the working folder ~/work/hqc.",
    );
    expect(cards[3].querySelector(".perm-note")).toBeNull();
  });

  it("uses the agent's label for an unknown canonical and keeps the agent's option set", () => {
    const t = new Timeline();
    t.apply(
      ev("event.approval.request", (e) => {
        e.payload.options = [
          {
            id: "proceed",
            label: "Proceed with edits",
            canonical: "allow_edits",
          },
          { id: "reject", label: "Reject", canonical: "deny" },
        ];
      }),
    );
    show(t);
    const buttons = optionButtons().map((b) => b.childNodes[0].textContent);
    expect(buttons).toEqual(["Proceed with edits", CANONICAL_LABELS.deny]);
  });

  it("sends the option id on click, then folds into a row that can show the request again", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    const { actions, draw } = show(t);
    const btn = root.querySelector<HTMLButtonElement>(
      'button[data-option="allow_session"]',
    )!;
    await act(async () => btn.click());
    expect(actions.approve).toHaveBeenCalledWith("req-1", "allow_session");

    t.apply(
      ev(
        "event.approval.response",
        (e) => ((e.seq = 2), (e.payload.option_id = "allow_session")),
      ),
    );
    draw();
    expect(optionButtons()).toHaveLength(0);
    expect(root.querySelector(".perm-card")).toBeNull();
    const row = root.querySelector(".perm-done-row")!;
    expect(row.textContent).toContain("$ cargo test");
    expect(row.textContent).toContain("· allowed for the rest of the session");
    await act(async () => buttonByText("Show the request again")!.click());
    expect(root.querySelector(".perm-card .outcome")!.textContent).toBe(
      "Answer: allowed for the rest of the session",
    );
    expect(optionButtons()).toHaveLength(0);
  });

  it("an answered request's row names its tool and argument as the call's row does; a card names an MCP tool by name and server", () => {
    const request = (seq: number, tool: string) =>
      ev("event.approval.request", (e) => {
        e.seq = seq;
        e.payload = { ...e.payload, request_id: `req-${seq}`, tool, description: tool, rule_suggestions: [] };
      });
    const allowed = (seq: number, request_id: string) =>
      ev("event.approval.response", (e) => ((e.seq = seq), (e.payload = { ...e.payload, request_id, option_id: "allow" })));
    const t = new Timeline();
    t.apply(call(1, "a", "mcp__probe-bench__move", { x: 90.7, y: 80.9 }));
    t.apply(request(2, "mcp__probe-bench__move"));
    t.apply(allowed(3, "req-2"));
    t.apply(call(4, "b", "Read", { file_path: "/w/hqc/src/a.rs" }));
    t.apply(request(5, "Read"));
    t.apply(allowed(6, "req-5"));
    t.apply(call(7, "c", "mcp__probe-bench__home", { axis: "z" }));
    t.apply(request(8, "mcp__probe-bench__home"));
    show(t, { workspaceRoot: "/w/hqc" });
    expect([...root.querySelectorAll(".perm-done-what")].map((s) => s.textContent)).toEqual([
      "move (probe-bench) x: 90.7, y: 80.9",
      "Read src/a.rs",
    ]);
    expect(root.querySelector(".perm-card .perm-title")!.textContent).toBe("The agent wants to use home (probe-bench)");
    expect(root.querySelector(".perm-card .perm-what pre")!.textContent).toBe('axis: "z"');
  });

  it("names the server of an MCP tool's all-tools answers on the button and in the row", () => {
    const answered = (option: string) => {
      const t = new Timeline();
      t.apply(
        ev("event.approval.request", (e) => {
          e.seq = 1;
          e.payload.tool = "mcp__srv__one";
          e.payload.options = [
            { id: "allow", label: "Allow once", canonical: "once" },
            { id: "session", label: "Allow for this session", canonical: "session" },
            {
              id: "server_session",
              label: "Allow all srv tools for this session",
              canonical: "session",
            },
            {
              id: "server_always",
              label: "Always allow all srv tools in this folder",
              canonical: "always",
            },
            { id: "deny", label: "Deny", canonical: "deny" },
          ];
        }),
      );
      if (option) {
        t.apply(
          ev(
            "event.approval.response",
            (e) => ((e.seq = 2), (e.payload.option_id = option)),
          ),
        );
      }
      show(t);
      return root.querySelector(".perm-done-row")?.textContent ?? "";
    };
    answered("");
    expect(optionButtons().map((b) => b.childNodes[0].textContent)).toEqual([
      CANONICAL_LABELS.once,
      CANONICAL_LABELS.session,
      "Allow all srv tools for this session",
      "Always allow all srv tools in this folder",
      CANONICAL_LABELS.deny,
    ]);
    expect(answered("server_session")).toContain(
      "· allowed all srv tools for this session",
    );
    expect(answered("server_always")).toContain(
      "· always allowed all srv tools in this folder",
    );
  });

  it("removes the buttons on approval.cancel", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    t.apply(ev("event.approval.cancel", withSeq(2)));
    show(t);
    expect(optionButtons()).toHaveLength(0);
    expect(
      root.querySelector(".perm-done-row .outcome")!.textContent,
    ).toContain("worker restarted");
  });

  it("shows the error if the hub refuses the answer", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request"));
    show(t, {
      approve: async () => Promise.reject(new Error("request is not open")),
    });
    await act(async () => optionButtons()[0].click());
    await act(async () => {});
    expect(root.querySelector(".perm .error-text")!.textContent).toContain(
      "request is not open",
    );
  });

  it("Enter allows once and Esc denies while the card has the keys and no field has the focus", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    const { actions } = show(t, { hotkeyRequest: "req-1" });
    await key("Enter");
    expect(actions.approve).toHaveBeenLastCalledWith("req-1", "allow");
    await act(async () => {});
    await key("Escape");
    expect(actions.approve).toHaveBeenLastCalledWith("req-1", "deny");
    await act(async () => {});
    expect(actions.approve).toHaveBeenCalledTimes(2);

    // Typing somewhere: the keys belong to the field.
    const input = document.createElement("textarea");
    document.body.appendChild(input);
    input.focus();
    await key("Enter");
    await key("Escape");
    expect(actions.approve).toHaveBeenCalledTimes(2);
    input.remove();
  });

  it("a card without the keys ignores Enter and Esc", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    const { actions } = show(t);
    await key("Enter");
    await key("Escape");
    expect(actions.approve).not.toHaveBeenCalled();
  });

  it("answers with text instead: a denial with message, then shown as the user's message", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    const { actions, draw } = show(t, { hotkeyRequest: "req-1" });
    await act(async () => buttonByText("Reply with text instead")!.click());
    const area = root.querySelector<HTMLTextAreaElement>(
      ".perm-reply textarea",
    )!;
    expect(root.querySelector(".perm-reply-hint")!.textContent).toBe(
      "The reply denies cargo test and goes to the agent",
    );
    // The keys of the card do not fire while typing.
    area.focus();
    await key("Enter");
    expect(actions.approve).not.toHaveBeenCalled();
    await act(() => {
      area.value = "Build first, tests later";
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => buttonByText("Deny and send")!.click());
    expect(actions.approve).toHaveBeenCalledWith(
      "req-1",
      "deny",
      "Build first, tests later",
    );

    t.apply(
      ev(
        "event.approval.response.message",
        (e) => ((e.seq = 2), (e.payload.message = "Build first, tests later")),
      ),
    );
    draw();
    expect(root.querySelector(".perm-done-row .outcome")!.textContent).toBe(
      "· denied, replied with text",
    );
    const msg = root.querySelector(".msg-user.msg-answer")!;
    expect(msg.querySelector(".msg-bubble .msg-text")!.textContent).toBe(
      "Build first, tests later",
    );
    // A mark before the time, the words its tooltip (feedlook.test.tsx, "joined the turn").
    const mark = msg.querySelector(".msg-bubble > .msg-time > .msg-note")!;
    expect(mark.getAttribute("title")).toBe("Instead of the request");
    expect(mark.textContent).toBe("");
  });

  it('"Back to the request" gives the buttons back', async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    show(t);
    await act(async () => buttonByText("Reply with text instead")!.click());
    expect(optionButtons()).toHaveLength(0);
    await act(async () => buttonByText("Back to the request")!.click());
    expect(optionButtons()).toHaveLength(5);
  });

  it("takes over the tool.call right before it: one card, the command from the call", () => {
    const t = new Timeline();
    t.apply(
      call(1, "c1", "Bash", {
        command: "ls /",
        description: "List root directory",
      }),
    );
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 2;
        e.payload.description = "List root directory\nls /";
      }),
    );
    show(t);
    expect(root.querySelector(".tool-group")).toBeNull();
    expect(root.querySelector(".perm-what")!.textContent).toBe("$ ls /");
  });
});

describe("clarify.request", () => {
  it("renders questions with choices and submits answers", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request"));
    const { actions } = show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    expect(qs.length).toBe(3);
    // The options and Other.
    expect(qs[0].querySelectorAll("input[type=radio]").length).toBe(3);
    expect(qs[1].querySelectorAll("input[type=checkbox]").length).toBe(4);
    expect(qs[2].querySelectorAll("input[type=text]").length).toBe(1);

    const click = (sel: string) =>
      act(() => root.querySelector<HTMLInputElement>(sel)!.click());
    await click('input[value="Worker"]');
    await click('input[value="clippy"]');
    await click('input[value="test"]');
    const text = qs[2].querySelector<HTMLInputElement>("input[type=text]")!;
    await act(() => {
      text.value = "no";
      text.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () =>
      root
        .querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!
        .click(),
    );
    expect(actions.answer).toHaveBeenCalledWith("req-2", {
      q1: "Worker",
      q2: ["clippy", "test"],
      q3: "no",
    });
  });

  it("does not hold the page's reload for an option chosen and not sent: the chat keeps it", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request", withSeq(1)));
    const answerDrafts = store();
    show(t, { answerDrafts });
    await reloadIs(true);
    const click = (sel: string) => act(() => root.querySelector<HTMLInputElement>(sel)!.click());
    // A radio (single) and a checkbox (multi), and Other chosen with nothing typed.
    await click('input[value="Worker"]');
    await reloadIs(true);
    await click('input[value="clippy"]');
    await reloadIs(true);
    await click(".choice-other input[type=checkbox]");
    await reloadIs(true);
    expect(answerDrafts.setAnswerDraft).toHaveBeenLastCalledWith("0199f3a2-7c10-7000-8000-000000000001", "req-2", {
      answers: { q1: "Worker", q2: ["clippy"] },
      others: { q2: { on: true, text: "" } },
      edits: {},
    });
  });

  it("does not hold the page's reload for the text of Other: the field is a kept one", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request", withSeq(1)));
    show(t, { answerDrafts: store() });
    const field = root.querySelector<HTMLInputElement>('input[aria-label="Other answer"]')!;
    await act(() => {
      field.value = "typed";
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // Not focused: the text is stored, nothing to lose. While it is typed into, `unsavedInput`
    // holds a `data-kept` field as it holds the composer.
    await reloadIs(true);
    expect(field.hasAttribute("data-kept")).toBe(true);
  });

  it("Answer waits for an answer to every question", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request"));
    const { actions } = show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    const submit = () =>
      root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!;
    const type = (value: string) =>
      act(() => {
        const text = qs[2].querySelector<HTMLInputElement>("input[type=text]")!;
        text.value = value;
        text.dispatchEvent(new Event("input", { bubbles: true }));
      });
    expect(submit().disabled).toBe(true);
    await act(() => root.querySelector<HTMLInputElement>('input[value="Worker"]')!.click());
    await type("no");
    // The multi question has nothing checked yet.
    expect(submit().disabled).toBe(true);
    await act(async () => {
      root.querySelector("form.card-clarify")!.dispatchEvent(
        new Event("submit", { bubbles: true, cancelable: true }),
      );
    });
    expect(actions.answer).not.toHaveBeenCalled();
    const fmt = () => qs[1].querySelector<HTMLInputElement>('input[value="fmt"]')!;
    await act(() => fmt().click());
    expect(submit().disabled).toBe(false);
    // A label checked and unchecked again leaves the question unanswered.
    await act(() => fmt().click());
    expect(submit().disabled).toBe(true);
    // Other chosen with nothing typed is an answer.
    await act(() =>
      qs[1].querySelector<HTMLInputElement>(".choice-other input[type=checkbox]")!.click(),
    );
    expect(submit().disabled).toBe(false);
    // A text of spaces is not.
    await type("  ");
    expect(submit().disabled).toBe(true);
  });

  it("names the subagent that asks, else the agent", () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request", withSeq(1)));
    t.apply(
      ev("event.clarify.request", (e) => {
        e.seq = 2;
        e.event_id = "0199f3a2-7c10-7000-8000-0000000001c2";
        e.payload.request_id = "req-9";
        e.payload.subagent = {
          task_id: "a52af2b436ded4cea",
          description: "Fix schematic power nets in import",
        };
      }),
    );
    show(t);
    expect(
      [...root.querySelectorAll(".card-clarify .card-title")].map((c) => c.textContent),
    ).toEqual(["Agent asks", "Subagent “Fix schematic power nets in import” asks"]);
  });

  it("closes after clarify.response", () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request", withSeq(1)));
    t.apply(ev("event.clarify.response", withSeq(2)));
    show(t);
    expect(root.querySelector(".card-clarify button")).toBeNull();
    expect(
      root.querySelector<HTMLInputElement>('input[value="Hub"]')!.checked,
    ).toBe(true);
  });

  it("the cross declines the agent's question with nothing chosen, and the card says so", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request", withSeq(1)));
    const { actions } = show(t);
    const id = raw("event.clarify.request").payload.request_id;
    await act(async () => cross()!.click());
    expect(actions.answer).toHaveBeenCalledTimes(1);
    expect(actions.answer).toHaveBeenLastCalledWith(id, {}, "decline");

    t.apply(
      ev("event.clarify.response.decline", (e) => {
        e.seq = 2;
        e.payload.request_id = id;
      }),
    );
    show(t);
    expect(root.querySelector(".card-clarify button")).toBeNull();
    expect(outcomes()).toEqual(["Not answered"]);

    // The question is on a page not loaded: the answer stands on a line of its own.
    const alone = new Timeline();
    alone.apply(ev("event.clarify.response.decline"));
    show(alone);
    expect(root.textContent).toContain("Not answered");
    expect(root.textContent).not.toContain("Answers sent");
  });

  // SPEC 0.161: the CLI no longer waits for the answer, so it goes as the user's message, in the
  // words of the VS Code tab for an earlier question (web:162062–162070).
  const cancelled = (reason: string, only?: number) => {
    const t = new Timeline();
    t.apply(
      ev("event.clarify.request", (e) => {
        e.seq = 1;
        if (only !== undefined) e.payload.questions = [e.payload.questions[only]];
      }),
    );
    t.apply(
      ev("event.clarify.cancel", (e) => {
        e.seq = 2;
        e.payload.reason = reason;
      }),
    );
    return t;
  };
  const submit = () =>
    act(async () =>
      root
        .querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!
        .click(),
    );
  const SEVERAL =
    'Answering your earlier questions:\n- "Which area should I focus on first?": Worker\n- "Which checks should run?": clippy, test\n- "Anything else?": no';
  const submitButton = () => root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]");
  const typeOther = (q: number, value: string) =>
    act(() => {
      const text = root.querySelectorAll(".card-clarify fieldset")[q].querySelector<HTMLInputElement>("input[type=text]")!;
      text.value = value;
      text.dispatchEvent(new Event("input", { bubbles: true }));
    });
  const answerAll = async () => {
    await act(() => root.querySelector<HTMLInputElement>('input[value="Worker"]')!.click());
    await act(() => root.querySelector<HTMLInputElement>('input[value="clippy"]')!.click());
    await act(() => root.querySelector<HTMLInputElement>('input[value="test"]')!.click());
    await typeOther(2, "no");
  };
  const outcomes = () => [...root.querySelectorAll(".card-clarify .outcome")].map((o) => o.textContent);
  const checked = (value: string) => root.querySelector<HTMLInputElement>(`input[value="${value}"]`)!.checked;
  // The chat's `send`: the message stands in the feed at once, not stored yet.
  const sending = (t: Timeline) => vi.fn((text: string) => t.addPending("op-1", text));
  const userMessage = (seq: number, text: string) =>
    ev("event.user.message", (e) => {
      e.seq = seq;
      e.payload = { text, artifact_ids: [] };
      delete e.client_op_id;
    });
  for (const reason of ["worker_restart", "stopped"]) {
    it(`a question cancelled with ${reason} is answered by a message`, async () => {
      const t = cancelled(reason);
      const send = sending(t);
      const { actions, draw } = show(t, { send });
      expect(root.querySelector(".card-clarify")!.classList.contains("is-open")).toBe(true);
      // The agent waits for nothing: there is nothing to decline.
      expect(cross()).toBeNull();
      // Nothing chosen, nothing to send; as on an open card, Answer waits for every question.
      expect(submitButton()!.disabled).toBe(true);
      await act(() => root.querySelector<HTMLInputElement>('input[value="Worker"]')!.click());
      await act(() => root.querySelector<HTMLInputElement>('input[value="clippy"]')!.click());
      await act(() => root.querySelector<HTMLInputElement>('input[value="test"]')!.click());
      expect(submitButton()!.disabled).toBe(true);
      await act(async () => {
        root.querySelector("form.card-clarify")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      expect(send).not.toHaveBeenCalled();
      await typeOther(2, "no");
      expect(submitButton()!.disabled).toBe(false);
      await submit();
      expect(send).toHaveBeenCalledWith(SEVERAL);
      expect(actions.answer).not.toHaveBeenCalled();
      draw();
      expect(submitButton()).toBeNull();
      expect(outcomes()).toEqual(["Answers sent"]);
      expect([checked("Worker"), checked("clippy"), checked("test"), checked("Hub")]).toEqual([true, true, true, false]);
    });
  }

  it("a later message of the user closes it", () => {
    const t = cancelled("worker_restart");
    t.apply(userMessage(3, "Never mind, look at the hub."));
    show(t, { send: vi.fn() });
    expect(submitButton()).toBeNull();
    expect(root.querySelector(".card-clarify fieldset")!.hasAttribute("disabled")).toBe(true);
    expect(outcomes()).toEqual(["Cancelled: worker restarted"]);
  });

  it("another session's message after it closes it too", () => {
    const t = cancelled("stopped");
    t.apply(ev("event.peer.message", withSeq(3)));
    show(t, { send: vi.fn() });
    expect(submitButton()).toBeNull();
    expect(outcomes()).toEqual(["Cancelled: turn stopped"]);
  });

  it("opened again after the answer, it shows what was answered", () => {
    const t = cancelled("stopped");
    t.apply(userMessage(3, SEVERAL));
    show(t, { send: vi.fn() });
    expect(submitButton()).toBeNull();
    expect(outcomes()).toEqual(["Answers sent"]);
    expect([checked("Worker"), checked("clippy"), checked("test"), checked("Hub")]).toEqual([true, true, true, false]);
  });

  it("a send that failed and was discarded leaves it to be answered", async () => {
    const t = cancelled("worker_restart");
    const { draw } = show(t, { send: sending(t) });
    await answerAll();
    await submit();
    t.failPending("op-1", "offline");
    draw();
    expect(submitButton()).toBeNull();
    expect(outcomes()).toEqual(["Cancelled: worker restarted"]);
    t.dropPending("op-1");
    draw();
    expect(submitButton()).not.toBeNull();
  });

  it("the answer to one question goes in the tab's words for one", async () => {
    const send = vi.fn();
    show(cancelled("worker_restart", 2), { send });
    await typeOther(0, "no");
    await submit();
    expect(send).toHaveBeenCalledWith('Answering your earlier question "Anything else?": no');
  });

  it("a question that timed out stays closed", () => {
    show(cancelled("timeout"), { send: vi.fn() });
    expect(root.querySelector(".card-clarify button")).toBeNull();
    expect(root.querySelector(".card-clarify fieldset")!.hasAttribute("disabled")).toBe(true);
  });

  describe("an option edited in place (SPEC 0.294)", () => {
    // Option "Hub" of the first question has a description; "Worker" has none. The second
    // question is multi, "fmt" has a description here.
    const asked = (over: (e: any) => void = () => {}) => {
      const t = new Timeline();
      t.apply(
        ev("event.clarify.request", (e) => {
          e.seq = 1;
          e.payload.questions[1].option_descriptions = ["format the code", "", ""];
          over(e);
        }),
      );
      return t;
    };
    const field = (label: string, what = "") =>
      root.querySelector<HTMLTextAreaElement>(`textarea[aria-label="Edit ${what}\u201c${label}\u201d"]`);
    const description = (label: string) => field(label, "the description of ");
    const typeIn = (el: HTMLTextAreaElement, value: string) =>
      act(() => {
        el.value = value;
        el.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const pick = (value: string) => act(() => root.querySelector<HTMLInputElement>(`input[value="${value}"]`)!.click());
    const answered = async () => {
      await pick("Hub");
      await pick("fmt");
      await typeOther(2, "no");
    };

    it("has fields for the chosen option and for no other, and none for a server's form", async () => {
      show(asked());
      expect(root.querySelectorAll(".card-clarify textarea").length).toBe(0);
      await pick("Hub");
      expect(field("Hub")!.value).toBe("Hub");
      expect(description("Hub")!.value).toBe("axum + Postgres hub work");
      expect(field("Worker")).toBeNull();
      // An option without a description has a label field only.
      await pick("Worker");
      expect(field("Hub")).toBeNull();
      expect(field("Worker")).not.toBeNull();
      expect(description("Worker")).toBeNull();
      await pick("fmt");
      expect(field("fmt")).not.toBeNull();
      expect(description("fmt")).not.toBeNull();
      expect(field("clippy")).toBeNull();
      root.remove();
      show(
        asked((e) => {
          e.payload.server = "web";
        }),
      );
      await pick("Hub");
      expect(root.querySelectorAll(".card-clarify textarea").length).toBe(0);
    });

    it("sends an option nobody edited as the agent wrote it", async () => {
      const { actions } = show(asked());
      await answered();
      await typeIn(field("Hub")!, "Hub");
      await submit();
      expect(actions.answer).toHaveBeenCalledWith("req-2", { q1: "Hub", q2: ["fmt"], q3: "no" });
    });

    it("sends the label as edited", async () => {
      const { actions } = show(asked());
      await answered();
      await typeIn(field("Hub")!, "  The hub, please ");
      await submit();
      expect(actions.answer).toHaveBeenCalledWith("req-2", { q1: "The hub, please", q2: ["fmt"], q3: "no" });
    });

    it("sends a description as edited after the label", async () => {
      const { actions } = show(asked());
      await answered();
      await typeIn(description("Hub")!, "only the API");
      await typeIn(field("fmt")!, "fmt --check");
      await typeIn(description("fmt")!, "no changes");
      await submit();
      expect(actions.answer).toHaveBeenCalledWith("req-2", {
        q1: "Hub \u2014 only the API",
        q2: ["fmt --check \u2014 no changes"],
        q3: "no",
      });
    });

    it("drops an emptied part, and an option with nothing left leaves the question unanswered", async () => {
      const { actions } = show(asked());
      await answered();
      await typeIn(description("Hub")!, "");
      await submit();
      expect(actions.answer).toHaveBeenCalledWith("req-2", { q1: "Hub", q2: ["fmt"], q3: "no" });
      // The first question stays answered: the empty item of the multi question alone matters.
      await typeIn(field("fmt")!, "");
      await typeIn(description("fmt")!, "");
      expect(submitButton()!.disabled).toBe(true);
      // An emptied label with the description edited is the description; the label alone, not.
      await typeIn(description("fmt")!, "no changes");
      expect(submitButton()!.disabled).toBe(false);
      await typeIn(description("fmt")!, "format the code");
      expect(submitButton()!.disabled).toBe(true);
      // The single question: with the multi one answered again, its emptied label alone matters.
      await typeIn(field("fmt")!, "fmt");
      expect(submitButton()!.disabled).toBe(false);
      await typeIn(field("Hub")!, "  ");
      expect(submitButton()!.disabled).toBe(true);
    });

    it("keeps an edit while another option is chosen", async () => {
      const { actions } = show(asked());
      await answered();
      await typeIn(field("Hub")!, "Hub 2");
      await pick("Worker");
      expect(field("Hub")).toBeNull();
      await pick("Hub");
      expect(field("Hub")!.value).toBe("Hub 2");
      await submit();
      expect(actions.answer).toHaveBeenCalledWith("req-2", { q1: "Hub 2", q2: ["fmt"], q3: "no" });
    });

    it("takes Enter as Other does and writes no line break", async () => {
      const { actions } = show(asked());
      await answered();
      const hub = field("Hub")!;
      await typeIn(hub, "Hub\n2");
      expect(hub.value).toBe("Hub 2");
      const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
      await act(async () => void hub.dispatchEvent(enter));
      expect(enter.defaultPrevented).toBe(true);
      expect(actions.answer).toHaveBeenCalledWith("req-2", { q1: "Hub 2", q2: ["fmt"], q3: "no" });
    });

    it("does not answer on an Enter that confirms a composition", async () => {
      const { actions } = show(asked());
      await answered();
      const enter = new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true, cancelable: true });
      await act(async () => void field("Hub")!.dispatchEvent(enter));
      expect(actions.answer).not.toHaveBeenCalled();
    });

    it("shows an answer given elsewhere as the agent wrote the option, not as edited here", async () => {
      const t = asked();
      const { draw } = show(t);
      await pick("Hub");
      await typeIn(field("Hub")!, "Hub API only");
      await typeIn(description("Hub")!, "just the API");
      t.apply(
        ev("event.clarify.response", (e) => {
          e.seq = 2;
          e.payload.answers = { q1: "Hub" };
        }),
      );
      draw();
      expect(checked("Hub")).toBe(true);
      expect(root.querySelector(".card-clarify textarea")).toBeNull();
      expect(root.querySelector(".card-clarify .choice-label")!.textContent).toBe("Hub");
      expect(root.querySelector(".card-clarify .choice-desc")!.textContent).toBe("axum + Postgres hub work");
    });

    it("answered by a message after a Stop, it carries the edited text and shows it at its option", async () => {
      const t = cancelled("stopped", 0);
      const send = sending(t);
      const { draw } = show(t, { send });
      await pick("Hub");
      await typeIn(field("Hub")!, "Hub API");
      await submit();
      expect(send).toHaveBeenCalledWith('Answering your earlier question "Which area should I focus on first?": Hub API');
      draw();
      expect(outcomes()).toEqual(["Answers sent"]);
      expect(checked("Hub")).toBe(true);
      expect(root.querySelector(".card-clarify .choice-label")!.textContent).toBe("Hub API");
    });

    it("shows what was sent at its option once answered, not in Other", async () => {
      const t = asked();
      const { draw } = show(t);
      await answered();
      await typeIn(field("Hub")!, "The hub");
      await typeIn(description("fmt")!, "no changes");
      await submit();
      t.apply(
        ev("event.clarify.response", (e) => {
          e.seq = 2;
          e.payload.answers = { q1: "The hub", q2: ["fmt \u2014 no changes"], q3: "no" };
        }),
      );
      draw();
      expect(root.querySelector(".card-clarify textarea")).toBeNull();
      expect(checked("Hub")).toBe(true);
      const labels = [...root.querySelectorAll(".card-clarify .choice-label")].map((l) => l.textContent);
      expect(labels).toContain("The hub");
      expect(labels).toContain("fmt");
      expect([...root.querySelectorAll(".card-clarify .choice-desc")].map((d) => d.textContent)).toEqual([
        "axum + Postgres hub work",
        "no changes",
      ]);
      // The options' Other fields stay empty.
      const others = root.querySelectorAll<HTMLInputElement>(".card-clarify .choice-other input[type=text]");
      expect([...others].map((o) => o.value)).toEqual(["", ""]);
    });
  });
});

describe("requests of the CLI (SPEC 0.180)", () => {
  it("names the tool as the runtime does and says why it asks", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request.human_only"));
    show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The agent wants to use fetch (web)",
    );
    expect(root.querySelector(".perm-sub")!.textContent).toBe(
      // The CLI's `display_name` of an MCP tool ("Fetch") drops its server.
      "fetch (web) · https://example.com/report",
    );
    expect(root.querySelector(".perm-reason")!.textContent).toBe(
      "Permission rule 'mcp__web__fetch' from project settings requires approval",
    );
    // Only a person may answer: once and deny.
    expect(optionButtons().map((b) => b.getAttribute("data-option"))).toEqual([
      "once",
      "deny",
    ]);
    // Without the fields: the tool's own name, an MCP one with its server, no reason.
    const plain = new Timeline();
    plain.apply(
      ev("event.approval.request", (e) => {
        e.payload.tool = "mcp__web__fetch";
      }),
    );
    show(plain);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The agent wants to use fetch (web)",
    );
    expect(root.querySelector(".perm-reason")).toBeNull();
  });

  it("says a request the agent withdrew was withdrawn", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    t.apply(
      ev("event.approval.cancel", (e) => {
        e.seq = 2;
        e.payload = { request_id: "req-1", reason: "withdrawn" };
      }),
    );
    t.apply(ev("event.clarify.request", withSeq(3)));
    t.apply(
      ev("event.clarify.cancel", (e) => {
        e.seq = 4;
        e.payload = { request_id: "req-2", reason: "withdrawn" };
      }),
    );
    show(t);
    expect(root.querySelector(".perm-done-outcome")!.textContent).toBe(
      "· cancelled: withdrawn",
    );
    expect(root.querySelector(".card-clarify .outcome")!.textContent).toBe(
      "Cancelled: withdrawn",
    );
  });

  it("asks an MCP server's form: the server, its text, no Other, Decline", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request.elicitation"));
    const { actions } = show(t);
    const card = root.querySelector(".card-clarify")!;
    expect(card.querySelector(".card-title")!.textContent).toBe("deploy asks");
    expect(card.querySelector(".clarify-message")!.textContent).toBe(
      "Where should the release go?",
    );
    expect(card.querySelector('input[aria-label="Other answer"]')).toBeNull();
    // Decline is its button; the cross is the agent's own question's.
    expect(cross()).toBeNull();
    // #129: the answers are not kept in the history.
    expect(card.querySelector(".clarify-note")!.textContent).toContain("go to deploy only");
    const qs = card.querySelectorAll("fieldset");
    expect(qs[2].querySelectorAll("input[type=radio]").length).toBe(2);
    await act(async () => buttonByText("Decline")!.click());
    expect(actions.answer).toHaveBeenLastCalledWith("req-4", {}, "decline");

    const again = show(t);
    await act(() => root.querySelector<HTMLInputElement>('input[value="us-east"]')!.click());
    await act(async () =>
      root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!.click(),
    );
    expect(again.actions.answer).toHaveBeenLastCalledWith("req-4", { "1": "us-east" }, "accept");
  });

  it("Answer of an MCP server's form waits for its required fields and an integer that reads as one", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request.elicitation"));
    const { actions } = show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    expect(qs[0].querySelector(".question-header")!.textContent).toBe("Region · required");
    expect(qs[1].querySelector(".question-header")).toBeNull();
    const submit = () =>
      root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!;
    const replicas = (value: string) =>
      act(() => {
        const text = qs[1].querySelector<HTMLInputElement>("input[type=text]")!;
        text.value = value;
        text.dispatchEvent(new Event("input", { bubbles: true }));
      });
    // The required region has no answer.
    expect(submit().disabled).toBe(true);
    await replicas("3");
    expect(submit().disabled).toBe(true);
    await act(() => root.querySelector<HTMLInputElement>('input[value="us-east"]')!.click());
    expect(submit().disabled).toBe(false);
    // An integer that does not read as one.
    await replicas("three");
    expect(submit().disabled).toBe(true);
    await act(async () => {
      root.querySelector("form.card-clarify")!.dispatchEvent(
        new Event("submit", { bubbles: true, cancelable: true }),
      );
    });
    expect(actions.answer).not.toHaveBeenCalled();
    // Past a safe integer the worker does not read it as one either.
    await replicas("99999999999999999999");
    expect(submit().disabled).toBe(true);
    await replicas("-3");
    expect(submit().disabled).toBe(false);
    // An optional field may stay empty.
    await replicas("");
    expect(submit().disabled).toBe(false);
  });

  it("shows an MCP server's link with Done, and a declined one", async () => {
    const t = new Timeline();
    t.apply(ev("event.clarify.request.elicitation_url", withSeq(1)));
    const { actions } = show(t);
    const a = root.querySelector<HTMLAnchorElement>(".card-clarify .clarify-link a")!;
    expect(a.getAttribute("href")).toBe("https://github.com/login/device");
    expect(root.querySelector(".card-clarify fieldset")).toBeNull();
    await act(async () => buttonByText("Done")!.click());
    expect(actions.answer).toHaveBeenLastCalledWith("req-5", {}, "accept");
    t.apply(
      ev("event.clarify.response", (e) => {
        e.seq = 2;
        e.payload = { request_id: "req-5", answers: {}, action: "accept" };
      }),
    );
    show(t);
    expect(root.querySelector(".card-clarify .outcome")!.textContent).toBe("Done");

    const declined = new Timeline();
    declined.apply(ev("event.clarify.request.elicitation_url", withSeq(1)));
    declined.apply(ev("event.clarify.response.decline", withSeq(2)));
    show(declined);
    expect(root.querySelector(".card-clarify .outcome")!.textContent).toBe("Declined");
    expect(buttonByText("Done")).toBeUndefined();

    // The label is the address the link opens, a look-alike host in its punycode form.
    const lookalike = new Timeline();
    lookalike.apply(
      ev("event.clarify.request.elicitation_url", (e) => {
        e.payload.url = "https://gith\u0430b.com/login";
      }),
    );
    show(lookalike);
    expect(root.querySelector(".card-clarify .clarify-link a")!.textContent).toBe(
      "https://xn--githb-7ve.com/login",
    );

    // A link that is no web page is shown as text.
    const odd = new Timeline();
    odd.apply(
      ev("event.clarify.request.elicitation_url", (e) => {
        e.payload.url = "javascript:alert(1)";
      }),
    );
    show(odd);
    expect(root.querySelector(".card-clarify .clarify-link a")).toBeNull();
    expect(root.querySelector(".card-clarify .clarify-link")!.textContent).toBe(
      "javascript:alert(1)",
    );
  });
});

describe("tool groups (T26)", () => {
  it("folds the result into the call row; a group of one call opens straight into it, and a call that joins gives its line back", async () => {
    const t = new Timeline();
    t.apply(ev("event.tool.call", withSeq(1)));
    show(t);
    expect(
      root.querySelector(".tool-group")!.classList.contains("tool-running"),
    ).toBe(true);

    t.apply(ev("event.tool.result", withSeq(2)));
    const { draw } = show(t);
    const groups = root.querySelectorAll(".tool-group");
    expect(groups).toHaveLength(1);
    const g = groups[0];
    expect(g.classList.contains("tool-error")).toBe(true);
    expect(
      g.querySelector(".tool-group-head")!.getAttribute("aria-expanded"),
    ).toBe("false");
    expect(g.querySelector(".tool-row")).toBeNull();
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    // The only call: open with its group, its line (which repeats the head) hidden by styles.css.
    const row = g.querySelector<HTMLDetailsElement>("details.tool-row")!;
    expect(row.open).toBe(true);
    expect(row.classList.contains("tool-row-bare")).toBe(true);
    expect(row.classList.contains("tool-error")).toBe(true);
    expect(row.querySelector("summary")!.textContent).toContain("$");
    expect(row.querySelector("summary")!.textContent).toContain("cargo test");
    expect(row.querySelector(".mark-error")).not.toBeNull();
    expect(row.textContent).toContain("1 test failed");
    const css = readFileSync(join(__dirname, "../src/styles.css"), "utf8");
    expect(css).toMatch(/\.tool-row-bare\[open\] > summary,/);
    expect(css).not.toMatch(/\.tool-row-bare > summary/);
    // A call joins: the same row, still open, its line shown again; the new row folded.
    t.applyAll([call(3, "b", "Read", { file_path: "a.txt" }), result(4, "b")]);
    draw();
    const rows = [...g.querySelectorAll<HTMLDetailsElement>("details.tool-row")];
    expect(rows[0]).toBe(row);
    expect(rows.map((r) => r.open)).toEqual([true, false]);
    expect(rows.map((r) => r.classList.contains("tool-row-bare"))).toEqual([false, false]);
  });

  it("shows an Edit's change as a diff, a MultiEdit's per edit, not their arguments", async () => {
    const t = new Timeline();
    t.apply(
      call(1, "a", "Edit", { file_path: "/w/a.md", old_string: "one\ntwo\nfour", new_string: "one\nthree\nfour", replace_all: true }),
    );
    t.apply(result(2, "a"));
    t.apply(
      call(3, "b", "MultiEdit", {
        file_path: "/w/b.md",
        edits: [
          { old_string: "x", new_string: "y" },
          { old_string: "p", new_string: "q" },
        ],
      }),
    );
    t.apply(result(4, "b", true));
    t.apply(call(5, "c", "Bash", { command: "ls" }));
    t.apply(result(6, "c"));
    // Arguments cut at 4 KB.
    const cut = call(7, "d", "Bash", {});
    (cut.payload as { args_preview: string }).args_preview = '{"command":"echo a\\necho b';
    t.apply(cut);
    t.apply(result(8, "d"));
    show(t);
    const g = root.querySelector(".tool-group")!;
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const [edit, multi, bash, cutRow] = [...g.querySelectorAll("details.tool-row")];
    const labels = (row: Element) => [...row.querySelectorAll(".label")].map((l) => l.textContent);
    // An edit that went through has no Result; a failed one keeps its Error.
    expect(labels(edit)).toEqual([]);
    expect(labels(multi)).toEqual(["Error"]);
    expect(labels(bash)).toEqual(["Arguments", "Result"]);
    const diff = edit.querySelector(".tool-change .md-code-diff")!;
    expect(diff.querySelector("pre")!.textContent).toBe(" one\n-two\n+three\n four");
    expect([...diff.querySelectorAll(".diff-del")].map((s) => s.textContent)).toEqual(["-two"]);
    expect([...diff.querySelectorAll(".diff-add")].map((s) => s.textContent)).toEqual(["+three"]);
    // The newline after a marked line is outside its block, so the next line starts a row.
    expect(diff.querySelector(".diff-add")!.nextSibling!.textContent).toBe("\n");
    // `replace_all` is named in the block's bar.
    expect(diff.querySelector(".md-code-lang")!.textContent).toBe("All occurrences");
    expect(edit.textContent).not.toContain("Arguments");
    expect(edit.textContent).not.toContain("old_string");
    expect([...multi.querySelectorAll(".tool-change .md-code-lang")].map((s) => s.textContent)).toEqual([
      "Edit 1 of 2",
      "Edit 2 of 2",
    ]);
    // Other tools keep their arguments.
    expect(bash.querySelector(".tool-change")).toBeNull();
    expect(bash.textContent).toContain("Arguments");
    // As indented JSON.
    expect(bash.querySelector(".tool-row-body .pre")!.textContent).toBe('"command": "ls"');
    expect(bash.querySelector(".tool-cut")).toBeNull();
    // A cut preview as far as it goes, marked cut.
    expect(cutRow.querySelector(".tool-row-body .pre")!.textContent).toBe('"command": "echo a\n  echo b"');
    expect(cutRow.querySelector(".tool-cut")!.textContent).toBe(
      "The preview is cut at 4 KB: the rest of the arguments are not shown.",
    );
  });

  /** The result of call `call_id` with the `patch` of its change. */
  const patched = (seq: number, call_id: string, patch: object) => {
    const e = result(seq, call_id);
    (e.payload as { patch?: object }).patch = patch;
    return e;
  };
  const openRun = () => act(async () => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());

  it('says "+N −M" on an edit\'s line and, summed, on its run\'s head', async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Edit", { file_path: "/w/a.rs", old_string: "b", new_string: "c\nd" }));
    t.apply(patched(2, "a", { added: 2, removed: 1, hunks: [{ old_start: 1, new_start: 1, lines: ["-b", "+c", "+d"] }] }));
    t.apply(call(3, "b", "Write", { file_path: "/w/new.rs", content: "one\ntwo\n" }));
    t.apply(patched(4, "b", { added: 2, removed: 0, hunks: [] }));
    show(t);
    const head = () => root.querySelector(".tool-group-head")!;
    expect(head().querySelector(".tool-counts")!.textContent).toBe("+4 \u22121");
    await openRun();
    const rows = [...root.querySelectorAll("details.tool-row")];
    expect(rows.map((r) => r.querySelector(".tool-counts")!.textContent)).toEqual(["+2 \u22121", "+2"]);
    // After the file, before the time and the state.
    expect(rows[0].querySelector(".tool-line + .tool-counts")).not.toBeNull();
    // A new file goes on showing its content.
    expect(rows[1].querySelector(".tool-change pre")!.textContent).toBe("one\ntwo\n");
    expect(rows[1].querySelector(".md-code-diff")).toBeNull();
  });

  it("draws a done edit's diff from its patch, numbered, with hunk headers only for Copy", async () => {
    const writeText = vi.fn(async (_: string) => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const t = new Timeline();
    t.apply(
      call(1, "a", "MultiEdit", { file_path: "/w/a.rs", edits: [{ old_string: "b", new_string: "c" }, { old_string: "y", new_string: "" }] }),
    );
    t.apply(
      patched(2, "a", {
        added: 1,
        removed: 2,
        cut: true,
        hunks: [
          { old_start: 8, new_start: 8, lines: [" a", "-b", "+c", " d"] },
          { old_start: 120, new_start: 120, lines: [" x", "-y", "\\ No newline at end of file"] },
        ],
      }),
    );
    show(t);
    await openRun();
    const row = root.querySelector("details.tool-row")!;
    const blocks = row.querySelectorAll(".tool-change .md-code");
    expect(blocks).toHaveLength(1);
    const pre = blocks[0].querySelector("pre")!;
    expect(pre.textContent).toBe(" a\n-b\n+c\n d\n x\n-y\n\\ No newline at end of file");
    const lines = [...pre.querySelectorAll(".diff-line")];
    // The new file's numbers, the old file's on a removed line, none on a note.
    expect(lines.map((l) => l.getAttribute("data-n"))).toEqual(["8", "9", "9", "10", "120", "121", null]);
    expect(pre.style.getPropertyValue("--nw")).toBe("3ch");
    // One separator, before the second hunk's first line.
    expect(pre.querySelectorAll(".diff-gap")).toHaveLength(1);
    expect(pre.querySelector(".diff-gap")!.nextElementSibling).toBe(lines[4]);
    expect(row.querySelector(".tool-cut")!.textContent).toBe("The preview is cut at 16 KB: the rest of the change is not shown.");
    await act(async () => blocks[0].querySelector<HTMLButtonElement>(".btn-copy")!.click());
    expect(writeText).toHaveBeenCalledWith(
      "@@ -8,3 +8,3 @@\n a\n-b\n+c\n d\n@@ -120,2 +120,1 @@\n x\n-y\n\\ No newline at end of file",
    );
  });

  it("numbers a patch's line with a line break inside as one line", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Edit", { file_path: "/w/a.rs", old_string: "x", new_string: "b" }));
    t.apply(patched(2, "a", { added: 1, removed: 0, hunks: [{ old_start: 1, new_start: 1, lines: [" a", "+b\nc", " d"] }] }));
    show(t);
    await openRun();
    const pre = root.querySelector(".tool-change pre")!;
    expect([...pre.querySelectorAll(".diff-line")].map((l) => l.getAttribute("data-n"))).toEqual(["1", "2", "3"]);
    expect(pre.textContent).toBe(" a\n+b\nc\n d");
  });

  it("gives each request of a batch of edits its own call and counts", () => {
    const t = new Timeline();
    const asks = (seq: number, call_id: string) =>
      ev("event.approval.request", (e) => {
        e.seq = seq;
        Object.assign(e.payload, { request_id: `r-${call_id}`, call_id, tool: "Edit", args_preview: undefined });
      });
    const allows = (seq: number, call_id: string) =>
      ev("event.approval.response", (e) => {
        e.seq = seq;
        Object.assign(e.payload, { request_id: `r-${call_id}`, option_id: "once" });
      });
    const edit = (seq: number, id: string) => call(seq, id, "Edit", { file_path: `/w/${id}.rs`, old_string: "b", new_string: "c" });
    t.apply(edit(1, "a"));
    t.apply(edit(2, "b"));
    t.apply(asks(3, "a"));
    t.apply(allows(4, "a"));
    t.apply(patched(5, "a", { added: 40, removed: 2, hunks: [] }));
    t.apply(asks(6, "b"));
    t.apply(allows(7, "b"));
    t.apply(patched(8, "b", { added: 1, removed: 1, hunks: [] }));
    // A subagent's: its call is not in the feed.
    t.apply(asks(9, "other"));
    const blocks = buildFeed(t.items(), t, "separate");
    const cards = blocks.flatMap((b) => (b.kind === "approval" ? [[b.call?.payload.call_id, b.result?.seq]] : []));
    expect(cards).toEqual([["a", 5], ["b", 8], [undefined, undefined]]);
    expect(blocks.some((b) => b.kind === "tools")).toBe(false);
    show(t);
    expect([...root.querySelectorAll(".perm-done .tool-counts")].map((c) => c.textContent)).toEqual(["+40 \u22122", "+1 \u22121"]);
  });

  it("an edit allowed on its card: the counts on the row of the answer, the numbered diff in the card shown again", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Edit", { file_path: "/w/a.rs", old_string: "b", new_string: "c" }));
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 2;
        e.payload.tool = "Edit";
        e.payload.args_preview = undefined;
      }),
    );
    t.apply(ev("event.approval.response", (e) => (e.seq = 3)));
    const { draw } = show(t);
    expect(root.querySelector(".perm-done-row .tool-counts")).toBeNull();
    t.apply(patched(4, "a", { added: 1, removed: 1, hunks: [{ old_start: 7, new_start: 7, lines: [" a", "-b", "+c"] }] }));
    draw();
    expect(root.querySelector(".perm-done-row .tool-counts")!.textContent).toBe("+1 \u22121");
    await act(async () => root.querySelector<HTMLButtonElement>(".perm-done-row .btn-link")!.click());
    const lines = [...root.querySelectorAll(".perm-change .diff-line")];
    expect(lines.map((l) => l.getAttribute("data-n"))).toEqual(["7", "8", "8"]);
  });

  it("shows a done edit without a patch as its arguments ask, with no counts", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Edit", { file_path: "/w/a.rs", old_string: "b", new_string: "c" }));
    t.apply(result(2, "a"));
    show(t);
    await openRun();
    expect(root.querySelector(".tool-counts")).toBeNull();
    expect(root.querySelector(".tool-change pre")!.textContent).toBe("-b\n+c");
    expect(root.querySelector(".diff-line")).toBeNull();
  });

  it("a result's http and https addresses are links; an Artifact call's page is a line under the run (SPEC 0.180)", async () => {
    const out = (seq: number, call_id: string, result_preview: string) =>
      ev("event.tool.result", (e) => {
        e.seq = seq;
        e.payload = { call_id, error: false, result_preview };
      });
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "curl -I example.com" }));
    const text =
      'See https://example.com/a?b=1. Not javascript:alert(1) or ftp://x.y/z; "url":"https://en.wikipedia.org/wiki/Rust_(programming_language)", [x](https://a.b/c)';
    t.apply(out(2, "a", text));
    t.apply(call(3, "p", "Artifact", { file_path: "report.html" }));
    t.apply(out(4, "p", "Published Report at https://claude.ai/artifact/abc"));
    // The same page opened again in the run: still one line.
    t.apply(call(5, "q", "Artifact", { file_path: "report.html" }));
    t.apply(out(6, "q", "Published Report at https://claude.ai/artifact/abc"));
    show(t);
    expect(root.querySelectorAll(".tool-artifact")).toHaveLength(1);
    const g = root.querySelector(".tool-group")!;
    // Folded, the page is on a line of its own after the run.
    const page = root.querySelector<HTMLAnchorElement>(".tool-artifact a")!;
    expect(page.getAttribute("href")).toBe("https://claude.ai/artifact/abc");
    expect(page.getAttribute("target")).toBe("_blank");
    expect(g.contains(page)).toBe(false);
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const [, result] = [...g.querySelectorAll("details.tool-row")[0].querySelectorAll(".pre")];
    // A bracket the address opened stays in it; one that closes the text around it does not.
    expect([...result.querySelectorAll("a")].map((a) => a.getAttribute("href"))).toEqual([
      "https://example.com/a?b=1",
      "https://en.wikipedia.org/wiki/Rust_(programming_language)",
      "https://a.b/c",
    ]);
    expect(result.textContent).toBe(text);
  });

  it("labels a result's link with the address it opens, a look-alike host in its punycode form (SPEC 0.180)", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "curl -I example.com" }));
    t.apply(
      ev("event.tool.result", (e) => {
        e.seq = 2;
        e.payload = { call_id: "a", error: false, result_preview: "See https://githаb.com/login" };
      }),
    );
    show(t);
    const g = root.querySelector(".tool-group")!;
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const a = g.querySelector<HTMLAnchorElement>("details.tool-row a")!;
    expect(a.getAttribute("href")).toBe("https://xn--githb-7ve.com/login");
    expect(a.textContent).toBe("https://xn--githb-7ve.com/login");
  });

  it("shows a failed call's error once when its short text is the start of its result", async () => {
    const t = new Timeline();
    const failed = (seq: number, call_id: string, result_preview: string, error_text: string) =>
      ev("event.tool.result", (e) => {
        e.seq = seq;
        e.payload = { call_id, result_preview, error: true, error_text, duration_ms: 1000 };
      });
    t.apply(call(1, "a", "Bash", { command: "ls /nonexistent" }));
    t.apply(failed(2, "a", "Exit code 2\nls: /nonexistent: No such file or directory", "Exit code 2\nls: /none"));
    t.apply(call(3, "b", "Bash", { command: "cargo test" }));
    t.apply(failed(4, "b", "test result: FAILED. 41 passed; 1 failed", "1 test failed"));
    show(t);
    const g = root.querySelector(".tool-group")!;
    await act(async () => g.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    const [same, other] = [...g.querySelectorAll("details.tool-row")];
    // One text cut at two lengths: the block alone.
    expect(same.querySelector(".tool-row-body .error-text")).toBeNull();
    expect(same.querySelectorAll(".tool-row-body .pre")[1]!.textContent).toBe(
      "Exit code 2\nls: /nonexistent: No such file or directory",
    );
    // A short text of its own (another runtime): both.
    expect(other.querySelector(".tool-row-body .error-text")!.textContent).toBe("1 test failed");
  });

  it("shows a result without its call as a group of its own", () => {
    const t = new Timeline();
    t.apply(ev("event.tool.result"));
    show(t);
    expect(root.querySelectorAll(".tool-group")).toHaveLength(1);
  });

  it("keeps an interim message as a message of its own, the group under it", async () => {
    const t = new Timeline();
    t.apply(
      agentText(
        1,
        "The encoders are wired right.\nFixing the **config**.",
        false,
      ),
    );
    t.apply(call(2, "a", "Bash", { command: "ninja -C build" }));
    t.apply(result(4, "a"));
    t.apply(call(5, "b", "Bash", { command: "python3 - <<'EOF'\nimport sys\n\nprint(sys.argv)\nEOF" }));
    t.apply(result(40, "b"));
    t.apply(agentText(41, "Done.", true));
    show(t);
    // Both messages are messages; the group says only what ran.
    const msgs = root.querySelectorAll(".msg-agent");
    expect(msgs).toHaveLength(2);
    expect(msgs[0].querySelector("strong")!.textContent).toBe("config");
    const g = root.querySelector(".tool-group")!;
    expect(g.querySelector(".tool-stats")!.textContent).toBe(
      "2 tool calls · 38 s",
    );
    // Two calls: the tools they called, each once, not a command.
    expect(g.querySelector(".tool-kinds")!.textContent).toBe("(Bash)");
    expect(g.querySelector(".tool-peek.mono")).toBeNull();
    expect(g.querySelector(".mark-ok")).not.toBeNull();
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const rows = [...g.querySelectorAll(".tool-row summary")];
    expect(rows.map((s) => s.querySelector(".tool-line")!.textContent)).toEqual([
      "ninja -C build",
      "python3 - <<'EOF'",
    ]);
    // A script: its first line and how many follow (blank lines not counted).
    expect(rows[0].querySelector(".tool-more")).toBeNull();
    expect(rows[1].querySelector(".tool-more")!.textContent).toBe("+3 lines");
  });

  it("shows the first line of a script whose arguments the worker cut at 4 KB", async () => {
    const t = new Timeline();
    // A worker before SPEC 0.155: `command` the first key, the cut inside it, the other keys lost.
    const script = `cat > /tmp/ruler.py <<'EOF'\n${"print('ruler')\n".repeat(400)}EOF`;
    const cut = JSON.stringify({ command: script, description: "Check the ruler", timeout: 60000 }).slice(0, 4096);
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 2;
        e.payload = { call_id: "a", tool: "Bash", args_preview: cut };
      }),
    );
    t.apply(result(40, "a"));
    t.apply(agentText(41, "Done.", true));
    show(t);
    const g = root.querySelector(".tool-group")!;
    expect(g.querySelector(".tool-peek.mono")!.textContent).toBe("$ cat > /tmp/ruler.py <<'EOF'");
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const row = g.querySelector(".tool-row summary")!;
    expect(row.querySelector(".tool-line")!.textContent).toBe("cat > /tmp/ruler.py <<'EOF'");
    // Only the lines the preview carries are counted: at least that many follow.
    expect(row.querySelector(".tool-more")!.textContent).toMatch(/^\+\d+\+ lines$/);
  });

  it('says "N tool calls · time" and the tools called; other tools show their argument', async () => {
    const t = new Timeline();
    t.apply(agentText(1, "Done.", true));
    t.apply(call(2, "a", "Read", { file_path: "Cargo.toml" }));
    t.apply(result(3, "a"));
    t.apply(call(4, "c", "Skill", { skill: "worktree", args: "cut one" }));
    t.apply(result(5, "c"));
    t.apply(call(6, "b", "Grep", { pattern: "TODO" }));
    t.apply(result(7, "b", true));
    show(t);
    const g = root.querySelector(".tool-group")!;
    expect(g.querySelector(".tool-stats")!.textContent).toBe(
      "3 tool calls · 5 s",
    );
    expect(g.querySelector(".tool-kinds")!.textContent).toBe("(Read, Skill, Grep)");
    expect(g.classList.contains("tool-error")).toBe(true);
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const rows = [...g.querySelectorAll(".tool-row summary")];
    expect(rows[0].querySelector(".tool-name")!.textContent).toBe("Read");
    expect(rows[0].querySelector(".tool-line")!.textContent).toBe("Cargo.toml");
    // The Skill tool says which skill.
    expect(rows[1].querySelector(".tool-name")!.textContent).toBe("Skill");
    expect(rows[1].querySelector(".tool-line")!.textContent).toBe("worktree");
    expect(rows[2].querySelector(".mark-error")).not.toBeNull();
  });

  it("a SendMessage row says what was sent: its summary, else its message", async () => {
    const t = new Timeline();
    t.apply(agentText(1, "Done.", true));
    // As Claude Code 2.1.312 writes them: the recipient, a summary, the message.
    t.apply(call(2, "a", "SendMessage", { to: "a07b414bf5db5fff8", summary: "Round 1 answers", message: "Answers to your questions.\n\n1. MRI: normal." }));
    t.apply(result(3, "a"));
    t.apply(call(4, "b", "SendMessage", { to: "researcher", message: "Check the API.\nThen report." }));
    t.apply(result(5, "b"));
    show(t);
    const g = root.querySelector(".tool-group")!;
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const rows = [...g.querySelectorAll(".tool-row summary")];
    expect(rows.map((s) => s.querySelector(".tool-line")!.textContent)).toEqual([
      "Round 1 answers",
      "Check the API. Then report.",
    ]);
  });

  it("a group lists each tool once, in the order first called, an MCP tool as server/tool; one call shows its line", async () => {
    const t = new Timeline();
    t.apply(agentText(1, "Looking.", true));
    t.apply(call(2, "a", "Bash", { command: "ls" }));
    t.apply(result(3, "a"));
    t.apply(call(4, "b", "Read", { file_path: "a.txt" }));
    t.apply(result(5, "b"));
    t.apply(call(6, "c", "Bash", { command: "pwd" }));
    t.apply(result(7, "c"));
    t.apply(call(8, "d", "mcp__curator__screenshot", {}));
    t.apply(result(9, "d"));
    t.apply(agentText(10, "One more.", true));
    t.apply(call(11, "e", "Bash", { command: "make test" }));
    t.apply(result(12, "e"));
    show(t);
    const [many, one] = [...root.querySelectorAll(".tool-group")];
    expect(many.querySelector(".tool-stats")!.textContent).toMatch(/^4 tool calls\b/);
    expect(many.querySelector(".tool-kinds")!.textContent).toBe("(Bash, Read, curator/screenshot)");
    expect(many.querySelector(".tool-peek.mono")).toBeNull();
    expect(one.querySelector(".tool-stats")!.textContent).toMatch(/^1 tool call\b/);
    expect(one.querySelector(".tool-peek.mono")!.textContent).toBe("$ make test");
    expect(one.querySelector(".tool-kinds")).toBeNull();
  });

  it("a call's line shows its arguments when it has no main one, and its result after them", async () => {
    // As the worker sends them: no `duration_ms` (Claude Code reports no time of a call).
    const out = (seq: number, call_id: string, result_preview: string, error_text?: string) =>
      ev("event.tool.result", (e) => {
        e.seq = seq;
        e.ts = new Date(Date.parse("2026-10-22T10:00:00Z") + seq * 1000).toISOString();
        e.payload = {
          call_id,
          error: error_text !== undefined,
          result_preview,
          ...(error_text !== undefined && { error_text }),
        };
      });
    // `args_preview` as the worker writes it: the shortest value first (SPEC §4).
    const preview = (seq: number, call_id: string, tool: string, args_preview: string) =>
      ev("event.tool.call", (e) => {
        e.seq = seq;
        e.ts = new Date(Date.parse("2026-10-22T10:00:00Z") + seq * 1000).toISOString();
        e.payload = { call_id, tool, args_preview };
      });
    const t = new Timeline();
    t.apply(agentText(1, "Moving.", true));
    // An MCP tool's input has none of the keys a line reads: its fields in the preview's order,
    // as Claude Code shows each; a lone `result` field of the answer is its value.
    t.apply(preview(2, "a", "mcp__probe-bench__move", '{"z":85,"x":90.7,"y":80.9}'));
    t.apply(out(3, "a", '{"result":"X90.70 Y80.90 Z85.00"}'));
    t.apply(preview(4, "b", "mcp__gitea__list_issues", '{"limit":5,"owner":"me"}'));
    t.apply(out(5, "b", '{"total": 2, "items": [1, 2]}'));
    t.apply(call(6, "c", "mcp__probe-bench__look", {}));
    t.apply(out(7, "c", "3 files\nchanged"));
    t.apply(call(8, "d", "Bash", { command: "git status --short" }));
    t.apply(out(9, "d", " M a.ts\n M b.ts"));
    // A change that went through shows its change, not its result; a failed one, its error.
    t.apply(call(10, "e", "Edit", { file_path: "a.ts", old_string: "a", new_string: "b" }));
    t.apply(out(11, "e", "The file a.ts has been updated successfully."));
    t.apply(call(12, "f", "Write", { file_path: "b.ts", content: "x" }));
    t.apply(out(13, "f", "", "File has not been read yet."));
    // A number or a list stays as written: read and written again, `1.10` would be `1.1`.
    t.apply(call(14, "h", "Bash", { command: "cat VERSION" }));
    t.apply(out(15, "h", "1.10"));
    t.apply(call(16, "i", "Bash", { command: "date +%s%N" }));
    t.apply(out(17, "i", "1763452800123456789"));
    // The CLI's own error, in its tags as it writes it; a long one cut at 300 bytes before its
    // closing tag.
    t.apply(call(18, "j", "mcp__probe-bench__point", { at: "a1" }));
    t.apply(
      out(19, "j", "", "<tool_use_error>Error: No such tool available: mcp__probe-bench__point</tool_use_error>"),
    );
    const cut = `<tool_use_error>String to replace not found in file.\nString: ${"x".repeat(300)}`.slice(0, 300);
    t.apply(call(20, "k", "Edit", { file_path: "c.ts", old_string: "x".repeat(300), new_string: "y" }));
    t.apply(out(21, "k", "", cut));
    t.apply(agentText(22, "One more.", true));
    t.apply(call(23, "g", "mcp__probe-bench__snapshot", { zoom: 2 }));
    t.apply(out(24, "g", '{"result": 42}'));
    show(t);
    const [g, one] = [...root.querySelectorAll(".tool-group")];
    // Many calls: the head names the tools, no result.
    expect(g.querySelector(".tool-group-head .tool-result")).toBeNull();
    // One call: its line and its result.
    expect(one.querySelector(".tool-peek.mono")!.textContent).toBe("snapshot (probe-bench) zoom: 2");
    expect(one.querySelector(".tool-group-head .tool-result")!.textContent).toBe("42");
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const rows = [...g.querySelectorAll(".tool-row summary")];
    expect(rows.map((s) => s.querySelector(".tool-line")!.textContent)).toEqual([
      "z: 85, x: 90.7, y: 80.9",
      'limit: 5, owner: "me"',
      "",
      "git status --short",
      "a.ts",
      "b.ts",
      "cat VERSION",
      "date +%s%N",
      'at: "a1"',
      "c.ts",
    ]);
    expect(rows.map((s) => s.querySelector(".tool-result")?.textContent ?? null)).toEqual([
      "X90.70 Y80.90 Z85.00",
      "total: 2, items: [1,2]",
      "3 files changed",
      "M a.ts M b.ts",
      null,
      "File has not been read yet.",
      "1.10",
      "1763452800123456789",
      "Error: No such tool available: mcp__probe-bench__point",
      // 300 bytes less the 61 of the tag, the sentence and "String: ".
      `String to replace not found in file. String: ${"x".repeat(239)}`,
    ]);
    // Each row's time: from the call to its result.
    expect(rows.map((s) => s.querySelector(".tool-time")?.textContent)).toEqual(Array(10).fill("1 s"));
  });

  it("a thinking line shows as much of its text as the line holds, not 60 characters", () => {
    const text = "The board is resting on a translucent ring, back side up with the connector to the left.";
    const t = new Timeline();
    t.apply(ev("event.agent.thinking", (e) => ((e.seq = 1), (e.payload = { text }))));
    show(t);
    expect(root.querySelector(".thinking-peek")!.textContent).toBe(`Thinking · ${text}`);
  });

  it("takes its mark from the last call", () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "cat README.md" }));
    t.apply(result(2, "a", true));
    t.apply(call(3, "b", "Bash", { command: "ls" }));
    t.apply(result(4, "b"));
    show(t);
    const g = root.querySelector(".tool-group")!;
    expect(g.classList.contains("tool-ok")).toBe(true);
    expect(g.querySelector(".tool-group-head .mark-ok")).not.toBeNull();
  });

  it("a message closes the group", () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "ls" }));
    t.apply(result(2, "a"));
    t.apply(agentText(3, "Looking further.", false));
    t.apply(call(4, "b", "Bash", { command: "pwd" }));
    show(t);
    const groups = root.querySelectorAll(".tool-group");
    expect(groups).toHaveLength(2);
    expect(root.querySelector(".msg-agent")!.textContent).toContain("Looking further.");
    expect(groups[1].classList.contains("tool-running")).toBe(true);
  });

  it("a call its turn left without a result is not finished; a call of the turn going on runs", async () => {
    const t = new Timeline();
    t.applyAll([
      call(1, "a", "Bash", { command: "sleep 600" }),
      ev("event.system", (e) => {
        e.seq = 2;
        e.payload = { code: "turn_lost", text: "The agent process stopped during a turn; the turn was lost" };
      }),
      ev("event.user.message", withSeq(3)),
      call(4, "b", "Bash", { command: "make" }),
    ]);
    show(t);
    const [lost, now] = [...root.querySelectorAll(".tool-group")];
    expect(lost.classList.contains("tool-unfinished")).toBe(true);
    expect(lost.querySelector(".pulse-dot")).toBeNull();
    expect(lost.querySelector(".tool-group-head .mark-error")!.getAttribute("aria-label")).toBe("not finished");
    // The one-column gutter marks it as a failed call.
    expect(lost.parentElement!.querySelector(".feed-mark-error")).not.toBeNull();
    await act(async () => lost.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    const row = lost.querySelector(".tool-row")!;
    expect(row.classList.contains("tool-unfinished")).toBe(true);
    expect(row.querySelector(".mark-error")!.getAttribute("aria-label")).toBe("not finished");
    expect(now.classList.contains("tool-running")).toBe(true);
    expect(now.querySelector(".tool-group-head .pulse-dot")).not.toBeNull();
  });
});

describe("a subagent's card (SPEC §6, since 0.135)", () => {
  const AGENT = {
    description: "Fix schematic power nets in import",
    prompt: "Fix the nets.",
    subagent_type: "general-purpose",
  };
  const at = (seq: number) =>
    new Date(Date.parse("2026-10-22T10:00:00Z") + seq * 1000).toISOString();
  const answer = (seq: number, call_id: string, result_preview: string, ts = at(seq)) =>
    ev("event.tool.result", (e) => {
      e.seq = seq;
      e.ts = ts;
      e.payload = { call_id, result_preview, error: false, duration_ms: 4200 };
    });
  const notification = (seq: number, call_id: string | undefined, status: string, task_id?: string, text = "4") =>
    ev("event.system", (e) => {
      e.seq = seq;
      e.ts = at(seq);
      e.payload = { text, code: "task_notification", call_id, status, task_id };
    });
  const attachment = (seq: number, name: string) =>
    ev("event.attachment", (e) => {
      e.seq = seq;
      e.ts = at(seq);
      e.payload = { artifact_id: `a-${name}`, kind: "text", name };
    });
  const failure = (seq: number, call_id: string, result_preview: string, error_text?: string) =>
    ev("event.tool.result", (e) => {
      e.seq = seq;
      e.ts = at(seq);
      e.payload = { call_id, result_preview, error: true, error_text, duration_ms: 4200 };
    });
  const live = (agents: object[]) =>
    ev("event.subagents.live", (e) => {
      e.payload.agents = agents;
    });
  const state = (t: Timeline, id: string) => {
    const b = buildFeed(t.items(), t, "separate").find(
      (x) => x.kind === "subagent" && x.call.payload.call_id === id,
    );
    return b?.kind === "subagent" ? subagentState(b.call, b.result, t) : undefined;
  };

  it("an Agent or Task call is a block of its own that ends the group before it, its result in it and at its place", () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "ls" }));
    t.apply(result(2, "a"));
    t.apply(call(3, "ag", "Agent", AGENT));
    t.apply(call(4, "b", "Read", { file_path: "a.txt" }));
    t.apply(result(5, "b"));
    t.apply(result(6, "ag"));
    t.apply(call(7, "tk", "Task", AGENT));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "subagent", "tools", "subagent-end", "subagent"]);
    const [bash, ag, read, end, tk] = blocks;
    expect(bash.kind === "tools" && bash.rows.length).toBe(1);
    expect(ag.kind === "subagent" && [ag.call.seq, ag.result?.seq]).toEqual([3, 6]);
    expect(read.kind === "tools" && read.rows.length).toBe(1);
    expect(end.kind === "subagent-end" && [end.call?.seq, end.end.seq]).toEqual([3, 6]);
    expect(tk.kind === "subagent" && tk.result).toBeUndefined();
  });

  it("is running while the live list has its call, then as the first notification of the call says", () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", AGENT));
    expect(state(t, "ag")).toEqual({ state: "running" });
    t.apply(live([{ task_id: "a1", description: "Fix", duration_ms: 1000, call_id: "ag" }]));
    expect(state(t, "ag")).toMatchObject({ state: "running", live: { task_id: "a1" } });
    // The CLI's answer for a subagent moved to the background, its row gone: no end seen.
    t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a1"));
    t.apply(live([]));
    expect(state(t, "ag")).toEqual({ state: "background" });
    t.apply(notification(31, "other", "failed"));
    t.apply(notification(61, "ag", "completed"));
    expect(state(t, "ag")).toEqual({ state: "done", ms: 60_000 });
    // A later end of the call, a SendMessage that continued the subagent, is not its end.
    t.apply(notification(8041, "ag", "failed"));
    t.apply(notification(8042, undefined, "stopped", "a1"));
    expect(state(t, "ag")).toEqual({ state: "done", ms: 60_000 });
  });

  it("without a row or an end takes its state from its result: failed, in the background, done", () => {
    const t = new Timeline();
    t.apply(call(1, "e", "Agent", AGENT));
    t.apply(result(5, "e", true));
    t.apply(call(6, "bg", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(result(7, "bg"));
    t.apply(call(8, "ok", "Agent", AGENT));
    t.apply(result(18, "ok"));
    t.apply(call(19, "same", "Agent", AGENT));
    t.apply(answer(20, "same", "4", at(19)));
    expect(state(t, "e")).toEqual({ state: "failed" });
    expect(state(t, "bg")).toEqual({ state: "background" });
    expect(state(t, "ok")).toEqual({ state: "done", ms: 10_000 });
    // Times that say nothing: the result's `duration_ms`.
    expect(state(t, "same")).toEqual({ state: "done", ms: 4200 });
  });

  it("stopped by Stop: an error result that says the request was interrupted", () => {
    const t = new Timeline();
    const stop = "[Request interrupted by user for tool use]";
    t.apply(call(1, "text", "Agent", AGENT));
    t.apply(failure(2, "text", "4", stop));
    t.apply(call(3, "preview", "Agent", AGENT));
    t.apply(failure(4, "preview", stop));
    t.apply(call(5, "other", "Agent", AGENT));
    t.apply(failure(6, "other", "4", "The subagent crashed"));
    expect(state(t, "text")).toEqual({ state: "stopped" });
    expect(state(t, "preview")).toEqual({ state: "stopped" });
    expect(state(t, "other")).toEqual({ state: "failed" });
  });

  it("in the background, ends with a notification that names only its task: the agentId of its result", () => {
    const t = new Timeline();
    t.apply(call(1, "bg", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(
      answer(
        2,
        "bg",
        "Async agent launched successfully. (The agent works in the background.)\n" +
          "agentId: a52af2b436ded4cea (internal ID - do not mention to user.)",
      ),
    );
    expect(state(t, "bg")).toEqual({ state: "background" });
    t.apply(notification(31, undefined, "failed", "b0ther"));
    expect(state(t, "bg")).toEqual({ state: "background" });
    t.apply(notification(61, undefined, "completed", "a52af2b436ded4cea"));
    expect(state(t, "bg")).toEqual({ state: "done", ms: 60_000 });
  });

  it("running: its type, the background chip, its task, what it does and its counts, ticking", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      const t = new Timeline();
      t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
      t.apply(
        live([
          {
            task_id: "a1",
            description: "Fix",
            activity: "Running Verify the samples",
            total_tokens: 155_300,
            tool_uses: 188,
            duration_ms: 253_000,
            call_id: "ag",
          },
        ]),
      );
      t.liveAgentsAt = NOW;
      let clock = NOW;
      show(t, { now: () => clock });
      expect(root.querySelector(".tool-group")).toBeNull();
      const card = root.querySelector(".subagent")!;
      expect(card.classList.contains("subagent-running")).toBe(true);
      // The head says what the card is (SPEC 0.141), not only the icon.
      expect(card.getAttribute("aria-label")).toBe("Subagent");
      expect(card.querySelector(".subagent-label")!.textContent).toBe("Agent started:");
      expect(card.querySelector(".subagent-type")!.textContent).toBe("general-purpose");
      expect(card.querySelector(".subagent-chip")!.textContent).toBe("background");
      expect(card.querySelector(".subagent-task")!.textContent).toBe(AGENT.description);
      expect(card.querySelector(".subagent-status .pulse-dot")).not.toBeNull();
      // What it does alone: the CLI's text often starts "Running …" itself.
      expect(card.querySelector(".subagent-state")).toBeNull();
      expect(card.querySelector(".subagent-activity")!.textContent).toBe("Running Verify the samples");
      expect(card.querySelector(".subagent-stats")!.textContent).toBe("155.3k tokens · 188 tools · 4m 13s");
      // A phone: "Agent:", the token count without the word and the run time (SPEC 0.205); the
      // chip goes by its class, whose rule layout.test.ts checks.
      expect(onPhone(card.querySelector(".subagent-label")!)).toBe("Agent:");
      expect(onPhone(card.querySelector(".subagent-stats")!)).toBe("155.3k · 4m 13s");
      await act(async () => {
        clock += 2000;
        vi.advanceTimersByTime(1000);
      });
      expect(card.querySelector(".subagent-stats")!.textContent).toBe("155.3k tokens · 188 tools · 4m 15s");
    } finally {
      vi.useRealTimers();
    }
  });

  it("a foreground subagent stays done: a later notification of the agentId its result names is no end of it", () => {
    const t = new Timeline();
    t.apply(call(1, "fg", "Agent", AGENT));
    t.apply(
      answer(
        11,
        "fg",
        "Fixed.\nagentId: a1 (use SendMessage with to: 'a1', summary: '<5-10 word recap>' to continue this agent)",
      ),
    );
    // A SendMessage that continued it, ended much later.
    t.apply(notification(2831, undefined, "failed", "a1"));
    expect(state(t, "fg")).toEqual({ state: "done", ms: 10_000 });
  });

  it("a background launch whose preview is cut in its prompt keeps its type and the chip", () => {
    const t = new Timeline();
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 1;
        e.ts = at(1);
        e.payload = {
          call_id: "ag",
          tool: "Agent",
          args_preview:
            '{"description":"Fix the nets","run_in_background":true,"subagent_type":"general-purpose","prompt":"' +
            "x".repeat(4000),
        };
      }),
    );
    show(t);
    const card = root.querySelector(".subagent")!;
    expect(card.querySelector(".subagent-type")!.textContent).toBe("general-purpose");
    expect(card.querySelector(".subagent-chip")!.textContent).toBe("background");
    expect(card.querySelector(".subagent-task")!.textContent).toBe("Fix the nets");
  });

  it("running without what it does: Running and the time since its call", () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", AGENT));
    show(t, { now: () => Date.parse(at(1)) + 5000 });
    const card = root.querySelector(".subagent")!;
    expect(card.querySelector(".subagent-status .pulse-dot")).not.toBeNull();
    expect(card.querySelector(".subagent-state")!.textContent).toBe("Running");
    expect(card.querySelector(".subagent-activity")).toBeNull();
    expect(card.querySelector(".subagent-stats")!.textContent).toBe("5s");
  });

  it("running with its task as what it does: Running, not the task again", () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", AGENT));
    // After a call of a tool without its own words (an MCP tool) the CLI sends the task itself.
    t.apply(live([{ task_id: "a1", description: AGENT.description, activity: AGENT.description, duration_ms: 1000, call_id: "ag" }]));
    show(t);
    const card = root.querySelector(".subagent")!;
    expect(card.querySelector(".subagent-state")!.textContent).toBe("Running");
    expect(card.querySelector(".subagent-activity")).toBeNull();
  });

  it("failed with its error, stopped, in the background", () => {
    const t = new Timeline();
    t.apply(call(1, "e", "Agent", AGENT));
    t.apply(failure(2, "e", "4", "The subagent crashed"));
    t.apply(call(3, "st", "Agent", AGENT));
    t.apply(failure(4, "st", "[Request interrupted by user for tool use]"));
    t.apply(call(5, "bg", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(answer(6, "bg", "Async agent launched successfully.\nagentId: a1"));
    show(t);
    const [failed, stopped, background] = root.querySelectorAll(".subagent:not(.subagent-end)");
    expect(failed.classList.contains("subagent-failed")).toBe(true);
    expect(failed.querySelector(".subagent-status .mark-error")).not.toBeNull();
    expect(failed.querySelector(".subagent-state")!.textContent).toBe("Failed");
    expect(failed.querySelector(".subagent-error")!.textContent).toBe("The subagent crashed");
    expect(stopped.classList.contains("subagent-stopped")).toBe(true);
    expect(stopped.querySelector(".subagent-status")!.textContent).toBe("Stopped");
    expect(background.classList.contains("subagent-background")).toBe(true);
    expect(background.querySelector(".subagent-status")!.textContent).toBe("In background");
    expect(background.querySelector(".subagent-chip")!.textContent).toBe("background");
  });

  it("done: a check and its run time; the head opens the prompt", async () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", AGENT));
    t.apply(result(254, "ag"));
    show(t);
    const card = root.querySelector(".subagent")!;
    expect(card.classList.contains("subagent-done")).toBe(true);
    expect(card.querySelector(".subagent-status .mark-ok")).not.toBeNull();
    expect(card.querySelector(".subagent-state")!.textContent).toBe("Done · 4m 13s");
    expect(card.querySelector(".subagent-chip")).toBeNull();
    expect(card.querySelector(".tool-row-body")).toBeNull();
    const head = card.querySelector<HTMLButtonElement>(".subagent-head")!;
    await act(async () => head.click());
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(card.querySelector(".tool-row-body")).toBeNull();
    expect(card.querySelector(".subagent-prompt")!.textContent).toBe("Fix the nets.");
  });

  it("opens the prompt as Markdown, not the arguments and the result", async () => {
    const t = new Timeline();
    const prompt = "## Plan\n\n- fix the **nets**\n- run the tests";
    t.apply(call(1, "ag", "Agent", { ...AGENT, prompt, model: "opus", run_in_background: true }));
    t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a1"));
    show(t);
    const card = root.querySelector(".subagent")!;
    expect(card.querySelector(".subagent-prompt")).toBeNull();
    await act(async () => card.querySelector<HTMLButtonElement>(".subagent-head")!.click());
    const text = card.querySelector(".subagent-prompt")!;
    expect(text.querySelector("h2")!.textContent).toBe("Plan");
    expect([...text.querySelectorAll("li")].map((l) => l.textContent)).toEqual(["fix the nets", "run the tests"]);
    expect(text.querySelector("strong")!.textContent).toBe("nets");
    expect(card.querySelector(".label")).toBeNull();
    expect(card.querySelector(".tool-row-body")).toBeNull();
    expect(card.textContent).not.toContain("agentId");
    // The other arguments in a muted line; the type and the background there too, for the screens
    // the head leaves them out on (styles.css).
    expect(card.querySelector(".subagent-args")!.className).toBe("subagent-args");
    expect(card.querySelector(".subagent-args")!.textContent).toBe(
      'subagent_type: "general-purpose", run_in_background: true, model: "opus"',
    );
    expect(card.querySelector(".subagent-args-type")!.textContent).toBe('subagent_type: "general-purpose", ');
    expect(card.querySelector(".subagent-args-bg")!.textContent).toBe("run_in_background: true, ");
    expect(card.querySelector(".subagent-prompt-cut")).toBeNull();
  });

  it("opens a background call with no other arguments to a line of its type and background, shown on a phone only", async () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
    show(t);
    const card = root.querySelector(".subagent")!;
    await act(async () => card.querySelector<HTMLButtonElement>(".subagent-head")!.click());
    const line = card.querySelector(".subagent-args")!;
    expect(line.className).toBe("subagent-args subagent-args-phone");
    expect(line.textContent).toBe('subagent_type: "general-purpose", run_in_background: true');
    expect(card.querySelector(".subagent-args-bg")!.textContent).toBe("run_in_background: true");
  });

  it("opens a prompt that is cut with a note, and one with only its type in a line shown on a narrow screen alone", async () => {
    const t = new Timeline();
    const preview = '{"description":"Fix","subagent_type":"general-purpose","prompt":"# Start\\n\\nthe tex';
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 1;
        e.ts = at(1);
        e.payload = { call_id: "ag", tool: "Agent", args_preview: preview };
      }),
    );
    show(t);
    const card = root.querySelector(".subagent")!;
    await act(async () => card.querySelector<HTMLButtonElement>(".subagent-head")!.click());
    expect(card.querySelector(".subagent-prompt h1")!.textContent).toBe("Start");
    expect(card.querySelector(".subagent-prompt")!.textContent).toContain("the tex");
    expect(card.querySelector(".subagent-prompt-cut")!.textContent).toBe("The prompt is cut: the rest is not shown.");
    expect(card.querySelector(".subagent-args-lone")!.textContent).toBe('subagent_type: "general-purpose"');
  });

  it("opens the arguments and the result of a call without a prompt", async () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", { description: "Fix", subagent_type: "general-purpose" }));
    t.apply(result(254, "ag"));
    show(t);
    const card = root.querySelector(".subagent")!;
    await act(async () => card.querySelector<HTMLButtonElement>(".subagent-head")!.click());
    expect([...card.querySelectorAll(".label")].map((l) => l.textContent)).toEqual(["Arguments", "Result"]);
    expect(card.querySelector(".subagent-prompt")).toBeNull();
  });

  it("ends with a card at its notification, by its call or by the agentId of its launch, not at the launch's result", async () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a52af2b436ded4cea (internal ID)"));
    t.apply(call(3, "rs", "Agent", { ...AGENT, description: "Check the board", run_in_background: true }));
    t.apply(answer(4, "rs", "Async agent launched successfully.\nagentId: b11 (internal ID)"));
    t.apply(notification(61, "ag", "completed", "a52af2b436ded4cea", "## Report\n\nThe nets are **fixed**."));
    // After a restart the CLI reports a subagent cut off by it without its call.
    t.apply(notification(124, undefined, "failed", "b11", "Agent \"Check the board\" failed"));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => (b.kind === "subagent-end" ? [b.kind, b.call?.payload.call_id, b.end.seq] : b.kind))).toEqual([
      "subagent",
      "subagent",
      ["subagent-end", "ag", 61],
      ["subagent-end", "rs", 124],
    ]);
    show(t);
    const [done, failed] = root.querySelectorAll(".subagent-end");
    expect(done.classList.contains("subagent-done")).toBe(true);
    expect(done.getAttribute("aria-label")).toBe("Subagent ended");
    expect(done.querySelector(".subagent-label")!.textContent).toBe("Agent finished:");
    expect(done.querySelector(".subagent-icon .mark-ok")).not.toBeNull();
    expect(done.querySelector(".subagent-task")!.textContent).toBe(AGENT.description);
    expect(done.querySelector(".subagent-state")!.textContent).toBe("done");
    expect(done.querySelector(".subagent-stats")!.textContent).toBe("1m 0s");
    expect(done.querySelector(".subagent-end-peek")!.textContent).toBe("Report The nets are fixed.");
    expect(failed.classList.contains("subagent-failed")).toBe(true);
    expect(failed.querySelector(".subagent-icon .mark-error")).not.toBeNull();
    expect(failed.querySelector(".subagent-task")!.textContent).toBe("Check the board");
    expect(failed.querySelector(".subagent-state")!.textContent).toBe("failed");
    expect(failed.querySelector(".subagent-stats")!.textContent).toBe("2m 1s");
    // Not a "Background task" line as well.
    expect(root.querySelector(".line-system-task_notification")).toBeNull();
    // The head opens the whole text as Markdown.
    const head = done.querySelector<HTMLButtonElement>(".subagent-head")!;
    await act(async () => head.click());
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(done.querySelector(".subagent-end-text h2")!.textContent).toBe("Report");
    expect(done.querySelector(".subagent-end-text strong")!.textContent).toBe("fixed");
    expect(done.querySelector(".subagent-end-peek")).toBeNull();
  });

  it("one that ran in the foreground ends with a card at its result: done with its text, failed with the error, stopped", () => {
    const t = new Timeline();
    t.apply(call(1, "ok", "Agent", AGENT));
    // The CLI's trailer after the subagent's report: its id and what it spent.
    t.apply(
      answer(
        254,
        "ok",
        "Fixed the nets.\nagentId: a1 (use SendMessage with to: 'a1', summary: '<5-10 word recap>' to continue this agent)\n" +
          "<usage>subagent_tokens: 158597\ntool_uses: 12\nduration_ms: 253000</usage>",
      ),
    );
    t.apply(call(255, "e", "Agent", AGENT));
    t.apply(failure(256, "e", "4", "The subagent crashed"));
    t.apply(call(257, "st", "Agent", AGENT));
    t.apply(failure(258, "st", "[Request interrupted by user for tool use]"));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => (b.kind === "subagent-end" ? [b.kind, b.end.seq] : b.kind))).toEqual([
      "subagent",
      ["subagent-end", 254],
      "subagent",
      ["subagent-end", 256],
      "subagent",
      ["subagent-end", 258],
    ]);
    show(t);
    const [done, failed, stopped] = root.querySelectorAll(".subagent-end");
    expect(done.classList.contains("subagent-done")).toBe(true);
    expect(done.querySelector(".subagent-stats")!.textContent).toBe("4m 13s");
    expect(done.querySelector(".subagent-end-peek")!.textContent).toBe("Fixed the nets.");
    expect(failed.classList.contains("subagent-failed")).toBe(true);
    expect(failed.querySelector(".subagent-state")!.textContent).toBe("failed");
    expect(failed.querySelector(".subagent-end-peek")!.textContent).toBe("The subagent crashed");
    expect(stopped.classList.contains("subagent-stopped")).toBe(true);
    expect(stopped.querySelector(".subagent-state")!.textContent).toBe("stopped");
    expect(stopped.querySelector('.subagent-icon [aria-label="stopped"]')).not.toBeNull();
  });

  it("a later end of the same call, a SendMessage that continued it, has no run time", () => {
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a1 (internal ID)"));
    t.apply(notification(61, "ag", "completed", "a1", "Fixed"));
    t.apply(notification(8041, undefined, "completed", "a1", "Fixed again"));
    show(t);
    const [first, again] = root.querySelectorAll(".subagent-end");
    // The start card, too, by the first end.
    expect(root.querySelector(".subagent:not(.subagent-end) .subagent-state")!.textContent).toBe("Done · 1m 0s");
    expect(first.querySelector(".subagent-stats")!.textContent).toBe("1m 0s");
    expect(again.querySelector(".subagent-end-peek")!.textContent).toBe("Fixed again");
    expect(again.querySelector(".subagent-stats")).toBeNull();
  });

  it("a phone keeps the token count and the run time of what a subagent spent, not the tool calls (SPEC 0.205)", () => {
    const draw = (a: { total_tokens?: number; tool_uses?: number }, ms?: number) => {
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() => render(<Stats cls="s" a={a} ms={ms} />, root));
      const s = root.querySelector(".s")!;
      return [s.textContent, onPhone(s)];
    };
    expect(draw({ total_tokens: 155300, tool_uses: 188 }, 253000)).toEqual(["155.3k tokens · 188 tools · 4m 13s", "155.3k · 4m 13s"]);
    expect(draw({ total_tokens: 155300, tool_uses: 188 })).toEqual(["155.3k tokens · 188 tools", "155.3k"]);
    expect(draw({ total_tokens: 155300 }, 253000)).toEqual(["155.3k tokens · 4m 13s", "155.3k · 4m 13s"]);
    expect(draw({ total_tokens: 155300 })).toEqual(["155.3k tokens", "155.3k"]);
    // The tool calls first: their separator goes with them.
    expect(draw({ tool_uses: 188 }, 253000)).toEqual(["188 tools · 4m 13s", "4m 13s"]);
    expect(draw({ tool_uses: 188 })).toEqual(["188 tools", ""]);
    expect(draw({}, 253000)).toEqual(["4m 13s", "4m 13s"]);
  });

  it("says what the subagent spent at its end, when its notification says (SPEC 0.181)", () => {
    const spent = (e: HqcEvent) => {
      (e.payload as any).usage = { total_tokens: 155300, tool_uses: 188, duration_ms: 253000 };
      return e;
    };
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
    t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a1 (internal ID)"));
    t.apply(spent(notification(61, "ag", "completed", "a1", "Fixed")));
    t.apply(spent(notification(8041, undefined, "completed", "a1", "Fixed again")));
    show(t);
    const [first, again] = root.querySelectorAll(".subagent-end");
    expect(first.querySelector(".subagent-stats")!.textContent).toBe("155.3k tokens · 188 tools · 1m 0s");
    // A later end has no run time from the call.
    expect(again.querySelector(".subagent-stats")!.textContent).toBe("155.3k tokens · 188 tools");
    // A phone: "Agent:" and the token count without the word, with the run time on the first end
    // (SPEC 0.205).
    expect(first.querySelector(".subagent-label")!.textContent).toBe("Agent finished:");
    expect(onPhone(first.querySelector(".subagent-label")!)).toBe("Agent:");
    expect(onPhone(first.querySelector(".subagent-stats")!)).toBe("155.3k · 1m 0s");
    expect(onPhone(again.querySelector(".subagent-stats")!)).toBe("155.3k");
  });

  it("a request for a call of the same batch keeps its call across a subagent's end card", () => {
    // Ask mode: the CLI runs the batch's calls together, so the request comes after the
    // subagent's result.
    const t = new Timeline();
    t.apply(call(1, "ag", "Agent", AGENT));
    t.apply(call(2, "sh", "Bash", { command: "cargo test" }));
    t.apply(answer(3, "ag", "Fixed."));
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 4;
        e.ts = at(4);
      }),
    );
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["subagent", "subagent-end", "approval"]);
    const request = blocks[2];
    expect(request.kind === "approval" && request.call?.payload.call_id).toBe("sh");
  });

  it("a request does not take a call whose result came before it: a subagent's own request", () => {
    // Ask mode: a subagent's request is in the feed, its call is not.
    const t = new Timeline();
    t.apply(call(1, "ls", "Bash", { command: "ls" }));
    t.apply(result(2, "ls"));
    t.apply(call(3, "ag", "Agent", AGENT));
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 4;
        e.ts = at(4);
      }),
    );
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "subagent", "approval"]);
    const [group, , request] = blocks;
    expect(group.kind === "tools" && group.rows.length).toBe(1);
    expect(request.kind === "approval" && request.call).toBeUndefined();
  });

  it("a command's or a Monitor's notification stays a Background task line", () => {
    const t = new Timeline();
    t.apply(call(1, "sh", "Bash", { command: "sleep 60", run_in_background: true }));
    t.apply(result(2, "sh"));
    t.apply(notification(61, "sh", "completed", "b1", 'Background command "sleep 60" completed (exit code 0)'));
    // A Monitor's event: its task only, no call nor status.
    t.apply(
      ev("event.system", (e) => {
        e.seq = 62;
        e.ts = at(62);
        e.payload = { text: 'Monitor event: "build log"', code: "task_notification", task_id: "bm1" };
      }),
    );
    show(t);
    expect(root.querySelector(".subagent-end")).toBeNull();
    expect(root.querySelectorAll(".line-system-task_notification")).toHaveLength(2);
  });

  describe("a SendMessage that resumed a stopped subagent", () => {
    const SEND = { to: "a2f248b", summary: "Re-run the checks", message: "Please **re-run** the checks." };
    const RESUMED = '{"success":true,"message":"Resuming agent a2f248b","resumedAgentId":"a2f248bcd2616e12c"}';
    const QUEUED = '{"success":true,"message":"Message queued for delivery to a2f248b"}';

    it("is a subagent card, as a message queued to a running one or sent inline is not", () => {
      const t = new Timeline();
      t.apply(call(1, "sm", "SendMessage", SEND));
      t.apply(answer(2, "sm", RESUMED));
      t.apply(call(3, "rv", "SendMessage", SEND));
      t.apply(answer(4, "rv", '{"success":true,"revivedAgentId":"a2f248bcd2616e12c"}'));
      t.apply(call(5, "q", "SendMessage", SEND));
      t.apply(answer(6, "q", QUEUED));
      t.apply(call(7, "in", "SendMessage", SEND));
      t.apply(answer(8, "in", "plain text answer"));
      const blocks = buildFeed(t.items(), t, "separate");
      expect(blocks.map((b) => b.kind)).toEqual(["subagent", "subagent", "tools"]);
      const [first] = blocks;
      expect(first.kind === "subagent" && [first.call.seq, first.result?.seq]).toEqual([1, 2]);
      const group = blocks[2];
      expect(group.kind === "tools" && group.rows.length).toBe(2);
      // Its result stands on its card: no row of its own.
      expect(state(t, "sm")).toEqual({ state: "background" });
    });

    it("is drawn as 'Agent resumed:' with the message's summary, no type and no chip, and opens the message as Markdown", () => {
      const t = new Timeline();
      t.apply(call(1, "sm", "SendMessage", SEND));
      t.apply(answer(2, "sm", RESUMED));
      show(t);
      const card = root.querySelector(".subagent")!;
      expect(card.querySelector(".subagent-label")!.textContent).toBe("Agent resumed:");
      expect(onPhone(card.querySelector(".subagent-label")!)).toBe("Agent:");
      expect(card.querySelector(".subagent-task")!.textContent).toBe(SEND.summary);
      expect(card.querySelector(".subagent-type")).toBeNull();
      expect(card.querySelector(".subagent-chip")).toBeNull();
      expect(card.querySelector(".subagent-state")!.textContent).toBe("In background");
      act(() => card.querySelector<HTMLButtonElement>(".subagent-head")!.click());
      expect(card.querySelector(".subagent-prompt strong")!.textContent).toBe("re-run");
      // The arguments' line of an Agent call (the `to` of the message among them) is not drawn.
      expect(card.querySelector(".subagent-args")).toBeNull();
    });

    it("runs while its row is listed, and ends with the notification of its call: a card at the call, wherever the launch is", () => {
      const t = new Timeline();
      t.apply(call(1, "sm", "SendMessage", SEND));
      t.apply(answer(2, "sm", RESUMED));
      t.apply(live([{ task_id: "a2f248bcd2616e12c", description: "Fix", duration_ms: 1000, call_id: "sm" }]));
      expect(state(t, "sm")?.state).toBe("running");
      t.apply(live([]));
      t.apply(notification(61, "sm", "completed", "a2f248bcd2616e12c", "All checks pass."));
      const blocks = buildFeed(t.items(), t, "separate");
      expect(blocks.map((b) => b.kind)).toEqual(["subagent", "subagent-end"]);
      const end = blocks[1];
      expect(end.kind === "subagent-end" && [end.call?.seq, end.end.seq, end.first]).toEqual([1, 61, true]);
      expect(state(t, "sm")).toEqual({ state: "done", ms: 60_000 });
      show(t);
      const card = root.querySelector(".subagent-end")!;
      expect(card.querySelector(".subagent-label")!.textContent).toBe("Agent finished:");
      expect(card.querySelector(".subagent-task")!.textContent).toBe(SEND.summary);
      expect(card.querySelector(".subagent-end-peek")!.textContent).toBe("All checks pass.");
      expect(root.querySelector(".line-system-task_notification")).toBeNull();
    });

    it("a subagent's notification whose call is not loaded is an end card with no task, one with no usage a task line", () => {
      const t = new Timeline();
      const usage = { total_tokens: 1000, tool_uses: 3, duration_ms: 90_000 };
      t.apply(
        ev("event.system", (e) => {
          e.seq = 5;
          e.ts = at(5);
          e.payload = { text: "Report body.", code: "task_notification", call_id: "gone", status: "completed", task_id: "a1", usage };
        }),
      );
      t.apply(notification(6, "other", "completed", "b1", "Background command done"));
      const blocks = buildFeed(t.items(), t, "separate");
      expect(blocks.map((b) => b.kind)).toEqual(["subagent-end", "task"]);
      show(t);
      const card = root.querySelector(".subagent-end")!;
      expect(card.querySelector(".subagent-label")!.textContent).toBe("Agent finished:");
      expect(card.querySelector(".subagent-task")).toBeNull();
      expect(card.querySelector(".subagent-stats")!.textContent).toBe("1.0k tokens · 3 tools · 1m 30s");
      expect(card.querySelector(".subagent-end-peek")!.textContent).toBe("Report body.");
    });

    it("a notification with only the agent's id ends the latest start of that agent before it, not the launch it resumed", () => {
      const t = new Timeline();
      t.apply(call(1, "ag", "Agent", { ...AGENT, run_in_background: true }));
      t.apply(answer(2, "ag", "Async agent launched successfully.\nagentId: a2f248bcd2616e12c"));
      t.apply(notification(10, "ag", "completed", "a2f248bcd2616e12c", "First run."));
      t.apply(call(20, "sm", "SendMessage", SEND));
      t.apply(answer(21, "sm", RESUMED));
      // After a restart the CLI reports the resumed agent stopped, without the call's id.
      t.apply(notification(50, undefined, "stopped", "a2f248bcd2616e12c", "Cut off."));
      const blocks = buildFeed(t.items(), t, "separate");
      expect(blocks.map((b) => b.kind)).toEqual(["subagent", "subagent-end", "subagent", "subagent-end"]);
      const [, first, , second] = blocks;
      expect(first.kind === "subagent-end" && [first.call?.payload.call_id, first.end.seq]).toEqual(["ag", 10]);
      expect(second.kind === "subagent-end" && [second.call?.payload.call_id, second.end.seq]).toEqual(["sm", 50]);
      expect(state(t, "sm")).toEqual({ state: "stopped", ms: 30_000 });
      expect(state(t, "ag")).toEqual({ state: "done", ms: 9_000 });
      show(t);
      const cards = [...root.querySelectorAll(".subagent-end")];
      expect(cards.map((c) => c.querySelector(".subagent-task")!.textContent)).toEqual([AGENT.description, SEND.summary]);
      expect(cards[1].querySelector(".subagent-state")!.textContent).toBe("stopped");
    });

    it("the notification of a message that was only queued stays a Background task line", () => {
      const t = new Timeline();
      t.apply(call(1, "q", "SendMessage", SEND));
      t.apply(answer(2, "q", QUEUED));
      // Its run's end carries `usage` as a subagent's does, yet its call is loaded and no subagent's.
      t.apply(
        ev("event.system", (e) => {
          e.seq = 61;
          e.ts = at(61);
          e.payload = {
            text: "Done.",
            code: "task_notification",
            call_id: "q",
            status: "completed",
            task_id: "a2f248bcd2616e12c",
            usage: { total_tokens: 1000, tool_uses: 3, duration_ms: 9000 },
          };
        }),
      );
      expect(buildFeed(t.items(), t, "separate").map((b) => b.kind)).toEqual(["tools", "task"]);
    });
  });

  it("script calls that follow each other fold into one line, one alone is a plain line", () => {
    const scriptCall = (seq: number, text: string) =>
      ev("event.system", (e) => {
        e.seq = seq;
        e.ts = at(seq);
        e.payload = { text, code: "script_call" };
      });
    const t = new Timeline();
    t.apply(scriptCall(1, "A live card's script called `mcp__a__x`: allowed once by the owner. Arguments: `{}`"));
    t.apply(scriptCall(2, "A live card's script called `mcp__a__y`: the session runs in Allow all. Arguments: `{}`"));
    t.apply(call(3, "c1", "Bash", { command: "ls" }));
    t.apply(result(4, "c1"));
    t.apply(scriptCall(5, "A script of the agent called `mcp__a__z`: the rule X. Arguments: `{}`"));
    show(t);
    const folds = root.querySelectorAll("details.line-system-script_call");
    expect(folds).toHaveLength(1);
    expect(folds[0].querySelector("summary")!.textContent).toContain("2 script calls");
    expect(folds[0].querySelectorAll(".line-system-script_call")).toHaveLength(2);
    // The third call stands alone after the Bash group: a line with the label, no fold.
    const lines = [...root.querySelectorAll(".line-system-script_call")].filter((l) => !l.closest("details"));
    expect(lines).toHaveLength(1);
    expect(lines[0].textContent).toContain("Script call");
  });

  it("a script call line does not split a group of calls: it stands right after it", () => {
    const t = new Timeline();
    t.apply(call(1, "c1", "Bash", { command: "ls" }));
    t.apply(result(2, "c1"));
    t.apply(
      ev("event.system", (e) => {
        e.seq = 3;
        e.ts = at(3);
        e.payload = { text: "A live card's script called `mcp__a__x`", code: "script_call" };
      }),
    );
    t.apply(call(4, "c2", "Bash", { command: "pwd" }));
    t.apply(result(5, "c2"));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "script-calls"]);
    expect(blocks[0].kind === "tools" && blocks[0].rows).toHaveLength(2);
    expect(blocks[1].kind === "script-calls" && blocks[1].events).toHaveLength(1);
  });

  it("a finished task's output file folds into its Background task line", () => {
    const t = new Timeline();
    t.apply(call(1, "sh", "Bash", { command: "cargo build", run_in_background: true }));
    t.apply(result(2, "sh"));
    t.apply(notification(61, "sh", "completed", "b1", 'Background command "cargo build" completed (exit code 0)'));
    t.apply(attachment(62, "b1.output"));
    const blocks = buildFeed(t.items(), t, "separate");
    // No block of its own: the line takes the file.
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "task"]);
    expect(blocks[1].kind === "task" && blocks[1].files.length).toBe(1);
    show(t);
    const fold = root.querySelector("details.line-system-task_notification")!;
    expect(fold.querySelector(".card-attachment .attachment-name")!.textContent).toBe("b1.output");
    // No card of its own beside the line, either.
    expect([...root.querySelectorAll(".card-attachment")]).toHaveLength(1);
  });

  it("an attachment that is no task's output keeps its card of its own", () => {
    const t = new Timeline();
    t.apply(call(1, "sh", "Bash", { command: "cargo build", run_in_background: true }));
    t.apply(result(2, "sh"));
    t.apply(notification(61, "sh", "completed", "b1", 'Background command "cargo build" completed (exit code 0)'));
    t.apply(attachment(62, "report.txt"));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "task", "item"]);
    expect(blocks[1].kind === "task" && blocks[1].files.length).toBe(0);
    show(t);
    expect(root.querySelector("details.line-system-task_notification .card-attachment")).toBeNull();
    expect(root.querySelectorAll(".card-attachment")).toHaveLength(1);
  });

  it("a folded output does not split the tool group it lands in", () => {
    const t = new Timeline();
    t.apply(call(1, "sh", "Bash", { command: "cargo build", run_in_background: true }));
    t.apply(result(2, "sh"));
    t.apply(notification(61, "sh", "completed", "b1", 'Background command "cargo build" completed (exit code 0)'));
    // The output is uploaded beside the session's loop, so it can land between the calls of
    // the next turn (SPEC §8.1).
    t.apply(call(62, "r1", "Read", { file_path: "a.txt" }));
    t.apply(attachment(63, "b1.output"));
    t.apply(call(64, "r2", "Read", { file_path: "b.txt" }));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools", "task", "tools"]);
    expect(blocks[2].kind === "tools" && blocks[2].rows.length).toBe(2);
  });
});

describe("messages", () => {
  it("shows an optimistic message and replaces it with the echo", () => {
    const t = new Timeline();
    t.addPending("op-1", "Run the tests");
    show(t);
    expect(root.querySelector(".msg-pending")!.textContent).toContain(
      "Run the tests",
    );
    // Being sent: a clock in the bubble where its time will stand, no line under the bubble.
    const pending = root.querySelector(".msg-pending")!;
    expect([...pending.children].map((c) => c.className)).toEqual(["msg-bubble"]);
    const clock = pending.querySelector(".msg-bubble")!.firstElementChild!;
    expect(clock.className).toBe("msg-time msg-sending");
    expect([clock.getAttribute("aria-label"), clock.getAttribute("title")]).toEqual(["Sending", "Sending"]);
    expect(clock.querySelector("svg.icon")).not.toBeNull();
    t.apply(ev("event.user.message"));
    show(t);
    expect(root.querySelector(".msg-pending")).toBeNull();
    expect(root.querySelectorAll(".msg-user")).toHaveLength(1);
  });

  it("offers resend for a message the hub did not accept", async () => {
    const t = new Timeline();
    t.addPending("op-9", "hi");
    t.failPending("op-9", "HTTP 502");
    const { actions } = show(t);
    // An alert box under the message: the mark, "Not sent" and the reason, then Retry and
    // Discard as buttons of one size.
    const alert = root.querySelector(".msg-failed .send-alert")!;
    expect(alert.getAttribute("role")).toBe("alert");
    // Not being sent any more: no clock in the bubble.
    expect(root.querySelector(".msg-sending")).toBeNull();
    expect(
      [...alert.children].map((c) => [c.className, c.textContent]),
    ).toEqual([
      ["send-alert-icon", ""],
      ["send-alert-text", "Not sentHTTP 502"],
      ["send-alert-acts", "RetryDiscard"],
    ]);
    expect(
      [...alert.querySelectorAll(".send-alert-acts button")].map((b) => b.className),
    ).toEqual(["btn btn-small btn-primary btn-resend", "btn btn-small btn-discard"]);
    await act(async () => buttonByText("Retry")!.click());
    expect(actions.resend).toHaveBeenCalledWith("op-9");
    await act(async () => buttonByText("Discard")!.click());
    expect(actions.discard).toHaveBeenCalledWith("op-9");
  });

  it("marks a failed delivery", () => {
    const t = new Timeline();
    t.apply(ev("event.user.message", (e) => (e.delivery = "failed")));
    show(t);
    expect(root.querySelector(".delivery-failed")).not.toBeNull();
    expect(t.hasFailedDelivery()).toBe(true);
  });

  it("puts the usage of a turn under its final answer, muted", () => {
    const t = new Timeline();
    t.apply(agentText(1, "All tests passed.", true));
    t.apply(
      ev("event.status", (e) => ((e.seq = 2), (e.payload = { state: "idle" }))),
    );
    t.apply(ev("event.usage", withSeq(3)));
    show(t);
    const meta = root.querySelector(".msg-final > .meta")!;
    expect(meta.querySelector(".usage")!.textContent).toBe(
      "10k (9k cached) → 340 tokens · $0.012 (45% - output)",
    );
    expect(root.querySelector(".line-usage")).toBeNull();
  });

  // The input is all the turn sent, what it read from the cache in brackets; the cost names the
  // part that made most of it, weighed by the usual ratios of the prices.
  it.each([
    [
      // 2.5 hours after the turn before: the first request found the cache expired and wrote
      // the conversation again, the second read the new cache.
      "a turn after the cache expired",
      { input_tokens: 4, output_tokens: 941, cache_read: 459016, cache_write: 403708, cost_usd: 3.3403032, cache_ttl_s: 3600 },
      "863k (459k cached) → 941 tokens · $3.340 (94% - uncached)",
    ],
    [
      "the turn after it",
      { input_tokens: 4, output_tokens: 7, cache_read: 431749, cache_write: 203, cost_usd: 0.0881298, cache_ttl_s: 3600 },
      "432k (432k cached) → 7 tokens · $0.088 (99% - cached input)",
    ],
    [
      // A write to a five-minute cache weighs 1.25 inputs, not 2: 98% at 2.
      "a write to a five-minute cache",
      { input_tokens: 4, output_tokens: 100, cache_write: 10000, cost_usd: 0.05, cache_ttl_s: 290 },
      "10k → 100 tokens · $0.050 (96% - uncached)",
    ],
    [
      // A background subagent spent most of the cost meanwhile: the turn's own tokens are cache
      // reads, the tokens behind the cost are output.
      "a cost that holds what a background subagent spent",
      { input_tokens: 4, output_tokens: 7, cache_read: 431749, cost_usd: 0.5, cost_tokens: { input: 200, output: 30000, cache_read: 431749, cache_write: 0 } },
      "432k (432k cached) → 7 tokens · $0.500 (78% - output)",
    ],
    ["a usage without a cost", { input_tokens: 1200, output_tokens: 340 }, "1.2k → 340 tokens"],
    // A Codex or ACP turn whose whole input came from the cache and that wrote nothing: its
    // `input_tokens` is 0 with the cache taken out, and the line is still drawn.
    ["a usage whose tokens are all in the cache", { input_tokens: 0, output_tokens: 0, cache_read: 800 }, "800 (800 cached) → 0 tokens"],
  ])("tells the input and the cost's largest part of %s", (_, payload, text) => {
    const t = new Timeline();
    t.apply(agentText(1, "Done.", true));
    t.apply(ev("event.usage", (e) => ((e.seq = 2), (e.payload = payload))));
    show(t);
    expect(root.querySelector(".msg-final .usage")!.textContent).toBe(text);
  });

  it("draws no line for a usage with the session's total only, and counts that total", () => {
    const t = new Timeline();
    t.apply(agentText(1, "All tests passed.", true));
    t.apply(ev("event.usage", withSeq(2)));
    // What a background subagent spent after the turn: no tokens, no cost of a turn.
    t.apply(
      ev(
        "event.usage",
        (e) => (
          (e.seq = 3),
          (e.payload = {
            input_tokens: 0,
            output_tokens: 0,
            session_cost_usd: 2.5,
          })
        ),
      ),
    );
    show(t);
    expect(root.querySelectorAll(".usage")).toHaveLength(1);
    expect(root.querySelector(".line-usage")).toBeNull();
    expect(t.usageTotals().cost).toBe(2.5);
  });

  it("counts the conversations before a /clear in the session's cost", () => {
    const at = (seq: number) =>
      `0199f3a2-7c10-7000-8000-0000000003${String(seq).padStart(2, "0")}`;
    const usage = (seq: number, total: number) =>
      ev("event.usage", (e) => {
        e.seq = seq;
        e.event_id = at(seq);
        e.payload = {
          input_tokens: 10,
          output_tokens: 5,
          cost_usd: 0.25,
          session_cost_usd: total,
        };
      });
    const cleared = (seq: number) =>
      ev("event.system", (e) => {
        e.seq = seq;
        e.event_id = at(seq);
        e.payload = { text: "Conversation cleared", code: "conversation_cleared" };
      });
    const history = [
      usage(1, 1.25),
      usage(2, 2.5),
      cleared(3),
      cleared(4),
      usage(5, 0.25),
      // The agent unloaded and resumed: the CLI goes on from the new transcript's total.
      usage(6, 0.75),
    ];
    const t = new Timeline();
    for (const e of history.slice(0, 4)) t.apply(e);
    expect(t.usageTotals().cost).toBe(2.5);
    for (const e of history.slice(4)) t.apply(e);
    expect(t.usageTotals().cost).toBe(3.25);
    // A chat opened again gets the newest events first, then the older ones.
    const reopened = new Timeline();
    for (const e of [...history].reverse()) reopened.apply(e);
    expect(reopened.usageTotals().cost).toBe(3.25);
  });

  it("counts the session's tokens as its cost: the latest total plus the last one before each /clear", () => {
    const at = (seq: number) =>
      `0199f3a2-7c10-7000-8000-0000000004${String(seq).padStart(2, "0")}`;
    const usage = (seq: number, tokens?: number) =>
      ev("event.usage", (e) => {
        e.seq = seq;
        e.event_id = at(seq);
        e.payload = { input_tokens: 10, output_tokens: 5, session_tokens: tokens };
      });
    const cleared = (seq: number) =>
      ev("event.system", (e) => {
        e.seq = seq;
        e.event_id = at(seq);
        e.payload = { text: "Conversation cleared", code: "conversation_cleared" };
      });
    const none = new Timeline();
    none.apply(usage(1));
    expect(none.usageTotals().tokens).toBeUndefined();
    const t = new Timeline();
    for (const e of [usage(1, 100), usage(2, 250)]) t.apply(e);
    expect(t.usageTotals().tokens).toBe(250);
    for (const e of [cleared(3), usage(4, 40)]) t.apply(e);
    expect(t.usageTotals().tokens).toBe(290);
  });

  it("draws the line of a usage with no tokens but a cost, as /compact's", () => {
    const t = new Timeline();
    t.apply(agentText(1, "All tests passed.", true));
    t.apply(ev("event.usage", withSeq(2)));
    t.apply(
      ev(
        "event.usage",
        (e) => (
          (e.seq = 3),
          (e.payload = {
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0014,
            session_cost_usd: 2.6,
          })
        ),
      ),
    );
    show(t);
    expect(root.querySelector(".line-usage")!.textContent).toContain("$0.001");
  });

  it("updates delivery from a delivery frame and from a copy the hub sent again", () => {
    const t = new Timeline();
    t.apply(
      ev(
        "event.user.message",
        (e) => ((e.delivery = "pending"), delete e.delivered_at),
      ),
    );
    // The same seq again (REST page and backlog overlap) is the same event; only its
    // delivery may be newer (a frame lost while the socket was down).
    t.apply(ev("event.user.message"));
    expect(t.events()).toHaveLength(1);
    expect(t.events()[0].delivery).toBe("delivered");
    t.apply(
      ev(
        "event.user.message",
        (e) => ((e.delivery = "pending"), delete e.delivered_at),
      ),
    );
    expect(t.events()[0].delivery).toBe("pending");
    const d = parseServerFrame(
      JSON.parse(readFileSync(join(WIRE, "client.delivery.json"), "utf8")),
    );
    if (d.type !== "delivery") throw new Error("not a delivery frame");
    t.applyDelivery(d);
    expect(t.events()[0]).toMatchObject({
      delivery: "delivered",
      delivered_at: d.delivered_at,
    });
    // A change for another event of the same seq is ignored.
    t.applyDelivery({ ...d, event_id: "other", delivery: "failed" });
    expect(t.events()[0].delivery).toBe("delivered");
  });

  it("shows the POST /input reply without moving lastSeq", () => {
    const t = new Timeline();
    t.apply(ev("event.system", withSeq(1)));
    t.addPending("op-1", "Run the tests");
    t.applyReply(ev("event.user.message", withSeq(5)));
    expect(t.items().some((i) => i.kind === "pending")).toBe(false);
    expect(t.lastSeq).toBe(1);
    t.apply(ev("event.user.message", withSeq(5)));
    expect(t.lastSeq).toBe(5);
    expect(t.events()).toHaveLength(2);
  });

  it("renders system as a line, status only for an error with a reason", () => {
    const t = new Timeline();
    const status = (seq: number, state: string, detail?: string) =>
      ev("event.status", (e) => {
        e.seq = seq;
        e.payload = detail === undefined ? { state } : { state, detail };
      });
    t.apply(status(1, "waiting", "approval requested"));
    t.apply(ev("event.system", withSeq(2)));
    t.apply(status(3, "idle"));
    t.apply(status(4, "running"));
    t.apply(status(5, "error"));
    t.apply(status(6, "error", "claude exited with code 1"));
    show(t);
    const lines = [...root.querySelectorAll(".line")].map((l) => l.textContent);
    expect(lines).toHaveLength(2);
    // session_created says when the session began (Main board).
    expect(lines[0]).toMatch(/^Session started today at \d\d:\d\d$/);
    expect(lines[1]).toBe("Error · claude exited with code 1");
    expect(t.events()).toHaveLength(6);
  });

  it("marks a call denied by the worker policy", () => {
    const t = new Timeline();
    t.apply(
      ev("event.system", (e) => {
        e.seq = 1;
        e.payload = {
          code: "policy_denied",
          text: "Denied by the worker's permission policy: Permission to use Bash with command git push has been denied.",
        };
      }),
    );
    show(t);
    const line = root.querySelector(".line-system-policy_denied")!;
    expect(line.textContent).toContain("Blocked by worker policy");
    expect(line.textContent).toContain("git push");
  });
});

describe("turn indicator (T13, T26): from the session state, no events of its own", () => {
  function draw(state: any, timeline = new Timeline()) {
    root = document.createElement("div");
    document.body.appendChild(root);
    act(() =>
      render(
        <ActivityLine state={state} timeline={timeline} now={() => NOW} />,
        root,
      ),
    );
    return root.querySelector(".live-agents-row");
  }

  it('running: "Main agent: Working" with a pulse, a row of the live block (SPEC 0.189)', () => {
    const line = draw("running")!;
    expect(line.textContent).toBe("Main agent: Working");
    expect(line.querySelector(".live-agents-kind")!.textContent).toBe("Main agent: ");
    expect(line.querySelector(".pulse-dot")).not.toBeNull();
    expect(line.getAttribute("role")).toBe("status");
    expect(line.parentElement!.tagName).toBe("LI");
  });

  it("running with an activity (SPEC 0.179): what the agent waits on instead", () => {
    const line = (activity: Activity, state: any = "running", t = new Timeline()) => {
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() =>
        render(
          <ActivityLine state={state} timeline={t} now={() => NOW} activity={activity} />,
          root,
        ),
      );
      const text = root.querySelector(".live-agents-row")?.textContent;
      render(null, root);
      return text;
    };
    const retry = { kind: "retrying", attempt: 3, max_retries: 10, retry_delay_ms: 7400 } as const;
    expect(line({ ...retry, error_status: 529 })).toBe("Main agent: Retrying 3/10 (529), next in 8 s");
    expect(line(retry)).toBe("Main agent: Retrying 3/10 (no response), next in 8 s");
    // The next attempt goes at once: no delay to count.
    expect(line({ ...retry, retry_delay_ms: 0 })).toBe("Main agent: Retrying 3/10 (no response)");
    // A wait for a limit (SPEC 0.418): with the reset time when the answer named it.
    const limit = { ...retry, max_retries: 300, error_status: 429 };
    expect(line({ ...limit, retry_delay_ms: 156_707 })).toBe("Main agent: Rate limit (429), next try in 2 min 37 s");
    const at = Math.floor(Date.now() / 1000) + 3600;
    expect(line({ ...limit, resets_at: at })).toBe(`Main agent: Usage limit, waiting · resets ${resetsLabel(at)}`);
    expect(line({ kind: "compacting" })).toBe("Main agent: Compacting the conversation…");
    expect(line({ kind: "thinking", estimated_tokens: 12340 })).toBe("Main agent: Thinking · 12.34k tokens");
    expect(line({ kind: "thinking", estimated_tokens: 840 })).toBe("Main agent: Thinking · 840 tokens");
    expect(line({ kind: "thinking", estimated_tokens: 0 })).toBe("Main agent: Thinking");
    // SPEC 0.400: a call that takes long to write.
    expect(line({ kind: "writing", tool: "Bash", estimated_tokens: 1240 })).toBe("Main agent: Writing a command · 1.24k tokens");
    expect(line({ kind: "writing", tool: "Write", estimated_tokens: 900 })).toBe("Main agent: Writing a file · 900 tokens");
    expect(line({ kind: "writing", tool: "Edit", estimated_tokens: 800 })).toBe("Main agent: Writing Edit · 800 tokens");
    expect(line({ kind: "writing", tool: "mcp__hqc__hqc_send", estimated_tokens: 150 })).toBe(
      "Main agent: Writing hqc_send (hqc) · 150 tokens",
    );
    // A running command keeps its own line; an approval waited for keeps its own.
    const t = new Timeline();
    t.apply(call(1, "b", "Bash", { command: "sleep 30" }));
    expect(line({ kind: "compacting" }, "running", t)).toContain("sleep 30");
    expect(line({ kind: "compacting" }, "waiting")).toBe("Main agent: Waiting for approval");
  });

  it("queued with an activity (SPEC 0.233): what the agent does, as a running row", () => {
    // Claude Code takes the input only after the auto-compaction it runs first: the input waits,
    // no turn is open, and the agent compacts.
    root = document.createElement("div");
    document.body.appendChild(root);
    act(() => render(<ActivityLine state="queued" timeline={new Timeline()} now={() => NOW} activity={{ kind: "compacting" }} />, root));
    const row = root.querySelector(".live-agents-row")!;
    expect(row.textContent).toBe("Main agent: Compacting the conversation…");
    expect(row.querySelector(".live-agents-dot-still")).toBeNull();
    expect(row.querySelector(".live-agents-lead-queued")).toBeNull();
    // Without one it is the waiting input's muted row.
    act(() => render(<ActivityLine state="queued" timeline={new Timeline()} now={() => NOW} />, root));
    const still = root.querySelector(".live-agents-row")!;
    expect(still.textContent).toBe("Main agent: Input queued");
    expect(still.querySelector(".live-agents-dot-still")).not.toBeNull();
    expect(still.querySelector(".live-agents-lead-queued")).not.toBeNull();
  });

  it("the thinking estimate runs up between the worker's reports, as in the VS Code tab", () => {
    let clock = NOW;
    const now = () => clock;
    const thinking = (n: number): Activity => ({ kind: "thinking", estimated_tokens: n });
    const text = () => root.querySelector(".live-agents-lead")!.textContent;
    const draw = (activity?: Activity) =>
      act(() => render(<ActivityLine state="running" timeline={new Timeline()} now={now} activity={activity} />, root));
    const wait = (ms: number) =>
      act(() => {
        clock += ms;
        vi.advanceTimersByTime(ms);
      });
    try {
      vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
      root = document.createElement("div");
      document.body.appendChild(root);
      // The first estimate is shown as it comes.
      draw(thinking(1000));
      expect(text()).toBe("Thinking · 1.00k tokens");
      // The next one, 2 s later, runs up from there over 2 s.
      wait(2000);
      draw(thinking(3000));
      expect(text()).toBe("Thinking · 1.00k tokens");
      wait(500);
      expect(text()).toBe("Thinking · 1.50k tokens");
      wait(500);
      expect(text()).toBe("Thinking · 2.00k tokens");
      // An estimate that comes mid-run starts from the number shown, over the time since the
      // last one (1 s).
      draw(thinking(4000));
      wait(500);
      expect(text()).toBe("Thinking · 3.00k tokens");
      wait(500);
      expect(text()).toBe("Thinking · 4.00k tokens");
      wait(5000);
      expect(text()).toBe("Thinking · 4.00k tokens");
      // Once the count is there, the 100 ms redraw stops.
      expect(vi.getTimerCount()).toBe(0);
      // A smaller one (a new thinking block) is shown at once, and so is the first after none.
      draw(thinking(200));
      expect(text()).toBe("Thinking · 200 tokens");
      expect(vi.getTimerCount()).toBe(0);
      draw(undefined);
      expect(text()).toBe("Working");
      wait(1000);
      draw(thinking(900));
      expect(text()).toBe("Thinking · 900 tokens");
      // The size of a call being written runs up the same way.
      draw(undefined);
      wait(2000);
      const writing = (n: number): Activity => ({ kind: "writing", tool: "Bash", estimated_tokens: n });
      draw(writing(100));
      wait(2000);
      draw(writing(300));
      wait(1000);
      expect(text()).toBe("Writing a command · 200 tokens");
    } finally {
      render(null, root);
      vi.useRealTimers();
    }
  });

  it('running with the last shell call unanswered: "Command: <command>" and its run time', () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Read", { file_path: "a.rs" }));
    t.apply(result(2, "a"));
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 3;
        e.ts = "2026-10-22T10:28:36Z";
        e.payload = {
          call_id: "b",
          tool: "Bash",
          args_preview: '{"command":"cd build && ctest"}',
        };
      }),
    );
    const line = draw("running", t)!;
    expect(line.querySelector(".live-agents-kind")!.textContent).toBe("Command: ");
    expect(line.querySelector(".live-agents-what")!.textContent).toBe(
      "Command: cd build && ctest",
    );
    expect(line.querySelector(".live-agents-stats")!.textContent).toBe("1m 24s");
    t.apply(result(4, "b"));
    render(null, root);
    expect(draw("running", t)!.textContent).toBe("Main agent: Working");
  });

  it("a shell command the agent described is told by its description", () => {
    const row = (args: object) => {
      const t = new Timeline();
      t.apply(call(1, "a", "Bash", args));
      const text = draw("running", t)!.querySelector(".live-agents-what")!.textContent;
      render(null, root);
      return text;
    };
    const script = "B=/private/tmp/bench\ncat > $B/modes.sh <<'EOF'\nrun\nEOF\nbash $B/modes.sh";
    expect(row({ command: script, description: "Time the viewer in four ways" })).toBe("Command: Time the viewer in four ways");
    expect(row({ command: script })).toBe("Command: B=/private/tmp/bench");
    expect(row({ command: script, description: " " })).toBe("Command: B=/private/tmp/bench");
  });

  it('a call younger than 2 s leaves the row at "Main agent: Working"', () => {
    const t = new Timeline();
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 1;
        e.ts = new Date(NOW - 500).toISOString();
        e.payload = {
          call_id: "a",
          tool: "Bash",
          args_preview: '{"command":"git status"}',
        };
      }),
    );
    const line = (at: number) => {
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() =>
        render(
          <ActivityLine
            state="running"
            timeline={t}
            now={() => at}
            foreground={["a"]}
            onBackground={vi.fn()}
          />,
          root,
        ),
      );
      return root.querySelector(".live-agents-row")!;
    };
    expect(line(NOW).textContent).toBe("Main agent: Working");
    render(null, root);
    const later = line(NOW + 1500);
    expect(later.querySelector(".live-agents-what")!.textContent).toBe("Command: git status");
    expect(later.querySelector(".live-agents-stats")!.textContent).toBe("2s");
  });

  it("a call that waited for a permission or an answer counts from the answer", () => {
    for (const kind of ["approval", "clarify"]) {
      const t = new Timeline();
      t.apply(
        ev("event.tool.call", (e) => {
          e.seq = 1;
          e.ts = new Date(NOW - 60_000).toISOString();
          e.payload = {
            call_id: "a",
            tool: "Bash",
            args_preview: '{"command":"git status"}',
          };
        }),
      );
      t.apply(ev(`event.${kind}.request`, withSeq(2)));
      t.apply(
        ev(`event.${kind}.response`, (e) => {
          e.seq = 3;
          e.ts = new Date(NOW - 500).toISOString();
        }),
      );
      expect(draw("running", t)!.textContent).toBe("Main agent: Working");
      render(null, root);
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() => render(<ActivityLine state="running" timeline={t} now={() => NOW + 4500} />, root));
      expect(root.querySelector(".live-agents-stats")!.textContent).toBe("5s");
      render(null, root);
    }
  });

  it("an answer to a subagent does not restart the time of the agent's own call", () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "make" }));
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 2;
        e.payload.subagent = { task_id: "t1", description: "Review" };
      }),
    );
    t.apply(
      ev("event.approval.response", (e) => {
        e.seq = 3;
        e.ts = new Date(NOW - 500).toISOString();
      }),
    );
    expect(draw("running", t)!.querySelector(".live-agents-stats")!.textContent).toBe("29m 59s");
  });

  it("names the call on a tick of its own, with no new event", () => {
    const t = new Timeline();
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 1;
        e.ts = new Date(NOW - 500).toISOString();
        e.payload = {
          call_id: "a",
          tool: "Bash",
          args_preview: '{"command":"cargo build"}',
        };
      }),
    );
    try {
      vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
      vi.setSystemTime(NOW);
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() => render(<ActivityLine state="running" timeline={t} />, root));
      expect(root.querySelector(".live-agents-row")!.textContent).toBe(
        "Main agent: Working",
      );
      act(() => void vi.advanceTimersByTime(2000));
      expect(root.querySelector(".live-agents-what")!.textContent).toBe(
        "Command: cargo build",
      );
    } finally {
      render(null, root);
      vi.useRealTimers();
    }
  });

  it("names an MCP tool as the feed does, its arguments after it, paths relative to the session's folder", () => {
    const line = (tool: string, args: object) => {
      const t = new Timeline();
      t.apply(call(1, "a", tool, args));
      if (root) render(null, root);
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() => render(<ActivityLine state="running" timeline={t} now={() => NOW} root="/w/hqc" />, root));
      return root.querySelector(".live-agents-what")!.textContent;
    };
    expect(line("mcp__probe-bench__move", { x: 90.7, y: 80.9 })).toBe("Main agent: Running move (probe-bench) x: 90.7, y: 80.9");
    expect(line("mcp__probe-bench__look", {})).toBe("Main agent: Running look (probe-bench)");
    expect(line("Read", { file_path: "/w/hqc/src/a.rs" })).toBe("Main agent: Running Read src/a.rs");
    expect(line("Bash", { command: "cat /w/hqc/Cargo.toml" })).toBe("Command: cat Cargo.toml");
  });

  it("a call before the last end of a turn is not the running one", () => {
    const t = new Timeline();
    t.applyAll([
      call(1, "a", "Bash", { command: "sleep 600" }),
      agentText(2, "Stopped.", true),
      ev("event.user.message", withSeq(3)),
    ]);
    expect(draw("running", t)!.textContent).toBe("Main agent: Working");
    render(null, root);
    t.apply(call(4, "b", "Bash", { command: "make" }));
    expect(draw("running", t)!.querySelector(".live-agents-what")!.textContent).toBe("Command: make");
  });

  describe("several calls made at once", () => {
    /** The row `at` seconds after `call`'s and `result`'s time origin. */
    const row = (t: Timeline, at: number, runtime?: string) => {
      if (root) render(null, root);
      root = document.createElement("div");
      document.body.appendChild(root);
      const now = Date.parse("2026-10-22T10:00:00Z") + at * 1000;
      act(() => render(<ActivityLine state="running" timeline={t} runtime={runtime} now={() => now} />, root));
      return [".live-agents-what", ".live-agents-stats"].map((s) => root.querySelector(s)!.textContent);
    };

    it("the row names the first without a result, not a later one that waits for it", () => {
      const t = new Timeline();
      t.applyAll([
        call(1, "a", "Bash", { command: "npm test" }),
        call(2, "b", "ToolSearch", { query: "select:x" }),
      ]);
      expect(row(t, 296)).toEqual(["Command: npm test", "4m 55s"]);
    });

    it("the next one counts from the result it waited for", () => {
      const t = new Timeline();
      t.applyAll([
        call(1, "a", "Bash", { command: "npm test" }),
        call(2, "b", "Bash", { command: "make" }),
        result(300, "a"),
      ]);
      expect(row(t, 301)).toEqual(["Main agent: Working", ""]);
      expect(row(t, 310)).toEqual(["Command: make", "10s"]);
    });

    it("a result of a later call does not move the start of the running one", () => {
      const t = new Timeline();
      t.applyAll([
        call(1, "a", "Bash", { command: "rg -c x" }),
        call(2, "b", "Read", { file_path: "a.rs" }),
        result(20, "b"),
      ]);
      expect(row(t, 31)).toEqual(["Command: rg -c x", "30s"]);
    });

    it("subagents run side by side: each counts from its own call, or from the command before them", () => {
      const agents = [
        call(2, "b", "Agent", { description: "Review" }),
        call(3, "c", "Agent", { description: "Security" }),
        result(300, "b"),
      ];
      const t = new Timeline();
      t.applyAll(agents);
      expect(row(t, 363)[1]).toBe("6m 0s");
      const after = new Timeline();
      after.applyAll([call(1, "a", "Bash", { command: "make" }), result(63, "a"), ...agents]);
      expect(row(after, 363)[1]).toBe("5m 0s");
    });

    it("a subagent's time goes on over the answer to a call beside it, a call's own restarts it", () => {
      const asked = (tool: string) => {
        const t = new Timeline();
        t.applyAll([
          call(1, "a", tool, { description: "Review" }),
          call(2, "b", "WebFetch", { url: "https://example.com" }),
          ev("event.approval.request", (e) => {
            e.seq = 3;
            e.payload.tool = "WebFetch";
          }),
          ev("event.approval.response", (e) => {
            e.seq = 4;
            e.ts = "2026-10-22T10:10:00Z";
          }),
        ]);
        return row(t, 661)[1];
      };
      expect(asked("Agent")).toBe("11m 0s");
      expect(asked("WebFetch")).toBe("1m 1s");
    });

    it.each(["codex", "acp"])("%s: a command left running does not hold the row, nor do its ends restart another's time", (runtime) => {
      const t = new Timeline();
      t.applyAll([
        call(1, "a", "Bash", { command: "npm run dev" }),
        call(2, "b", "Bash", { command: "make" }),
      ]);
      expect(row(t, 62, runtime)).toEqual(["Command: make", "1m 0s"]);
      t.apply(result(90, "a"));
      expect(row(t, 92, runtime)).toEqual(["Command: make", "1m 30s"]);
      const left = new Timeline();
      left.applyAll([
        call(1, "a", "Bash", { command: "npm run dev" }),
        call(2, "b", "Bash", { command: "make" }),
        result(30, "b"),
      ]);
      expect(row(left, 60, runtime)).toEqual(["Main agent: Working", ""]);
    });
  });

  it('a waiting hqc_ask (T32): "Main agent: Waiting for a reply from <session>" and its run time', () => {
    const t = new Timeline();
    t.apply(
      ev("event.tool.call", (e) => {
        e.seq = 1;
        e.ts = "2026-10-22T10:28:36Z";
        e.payload = {
          call_id: "q",
          tool: "mcp__hqc__hqc_ask",
          args_preview:
            '{"text":"Is the build green?","session":"hqc/build-bot"}',
        };
      }),
    );
    const line = draw("running", t)!;
    expect(line.querySelector(".live-agents-what")!.textContent).toBe(
      "Main agent: Waiting for a reply from hqc/build-bot",
    );
    expect(line.querySelector(".live-agents-stats")!.textContent).toBe("1m 24s");
    t.apply(result(2, "q"));
    render(null, root);
    expect(draw("running", t)!.textContent).toBe("Main agent: Working");
  });

  it('a call the runtime runs in the foreground: an icon button "Run in background", which moves it', () => {
    const t = new Timeline();
    t.apply(call(1, "toolu_a", "Bash", { command: "sleep 30" }));
    const moved = vi.fn();
    const line = (foreground: string[] | undefined) => {
      root = document.createElement("div");
      document.body.appendChild(root);
      act(() =>
        render(
          <ActivityLine
            state="running"
            timeline={t}
            now={() => NOW}
            foreground={foreground}
            onBackground={moved}
          />,
          root,
        ),
      );
      return root.querySelector<HTMLButtonElement>("button[aria-label='Run in background']");
    };
    // A running call the worker did not report as a foreground one: no button.
    expect(line(undefined)).toBeNull();
    render(null, root);
    expect(line(["toolu_b"])).toBeNull();
    render(null, root);
    const button = line(["toolu_b", "toolu_a"])!;
    expect(button.title).toBe("Run in background");
    expect(button.textContent).toBe("");
    expect(button.querySelector("svg")).not.toBeNull();
    act(() => button.click());
    expect(moved).toHaveBeenCalledWith("toolu_a");
  });

  it("queued and waiting: their line; waiting with its request on screen: none", () => {
    expect(draw("queued")!.textContent).toBe("Main agent: Input queued");
    render(null, root);
    expect(draw("waiting")!.textContent).toBe("Main agent: Waiting for approval");
    render(null, root);
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    expect(draw("waiting", t)).toBeNull();
  });

  it("a room's agent: its name leads the row in place of \"Main agent: \"", () => {
    root = document.createElement("div");
    document.body.appendChild(root);
    const t = new Timeline();
    t.apply(call(1, "a", "Bash", { command: "sleep 15" }));
    act(() =>
      render(
        <>
          <ActivityLine state="running" timeline={new Timeline()} name="Optimist" activity={{ kind: "thinking", estimated_tokens: 647 }} />
          <ActivityLine state="running" timeline={t} name="Pessimist" now={() => NOW} />
          <ActivityLine state="queued" timeline={new Timeline()} name="Realist" />
        </>,
        root,
      ),
    );
    expect([...root.querySelectorAll(".live-agents-what")].map((e) => e.textContent)).toEqual([
      "Optimist · Thinking · 647 tokens",
      "Pessimist · Command: sleep 15",
      "Realist · Input queued",
    ]);
  });

  it("activityShown: running, queued, or waiting with no open request", () => {
    const open = new Timeline();
    open.apply(ev("event.approval.request", withSeq(1)));
    expect(activityShown("running", new Timeline())).toBe(true);
    expect(activityShown("queued", new Timeline())).toBe(true);
    expect(activityShown("waiting", new Timeline())).toBe(true);
    expect(activityShown("waiting", open)).toBe(false);
    expect(activityShown("idle", new Timeline())).toBe(false);
  });

  it("nothing in other states", () => {
    for (const state of [
      "idle",
      "error",
      "archived",
      "worker_offline",
      "locked_vscode",
      "unknown",
    ]) {
      expect(draw(state)).toBeNull();
      render(null, root);
    }
  });
});

describe("worker's service session (T17, SPEC §10.2)", () => {
  const log = (seq: number, level: string, text: string) =>
    ev("event.system", (e) => {
      e.seq = seq;
      e.ts = "2026-10-22T10:00:07Z";
      e.payload = { text, code: "worker_log", level };
    });
  const workerRequest = (seq: number) =>
    ev("event.approval.request", (e) => {
      const r = raw("worker.worker.approval.request").payload;
      e.seq = seq;
      e.author = { kind: "system" };
      e.payload = {
        request_id: r.request_id,
        tool: r.kind,
        description: r.description,
        options: [
          { id: "once", label: "Allow", canonical: "once" },
          { id: "deny", label: "Deny", canonical: "deny" },
        ],
        expires_at: "2026-10-22T11:00:00Z",
      };
    });

  it("renders a log line with its time, level and text as is", () => {
    const t = new Timeline();
    t.apply(
      log(
        1,
        "warn",
        "hqc_worker::connection: hub connection lost: closed_by_hub *x*",
      ),
    );
    t.apply(log(2, "error", "outbox write failed"));
    show(t);
    const lines = [...root.querySelectorAll(".line-worker-log")];
    expect(lines).toHaveLength(2);
    expect(lines[0].classList.contains("level-warn")).toBe(true);
    expect(lines[0].querySelector(".log-level")!.textContent).toBe("warning");
    expect(lines[0].querySelector(".log-time")!.getAttribute("datetime")).toBe(
      "2026-10-22T10:00:07Z",
    );
    expect(lines[0].querySelector(".log-time")!.textContent).toMatch(
      /^\d\d:\d\d:\d\d$/,
    );
    // Not Markdown: underscores and stars stay.
    expect(lines[0].querySelector(".log-text")!.textContent).toBe(
      "hqc_worker::connection: hub connection lost: closed_by_hub *x*",
    );
    expect(lines[1].classList.contains("level-error")).toBe(true);
    expect(lines[1].querySelector(".log-level")!.textContent).toBe("error");
  });

  it("shows the confirmation of a new folder with once / deny, no text answer, and sends the answer", async () => {
    const t = new Timeline();
    t.apply(workerRequest(1));
    const { actions } = show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The worker asks for permission",
    );
    expect(root.querySelector(".perm-sub")!.textContent).toBe(
      "sessions in a new folder",
    );
    expect(root.querySelector(".perm-what")!.textContent).toBe(
      raw("worker.worker.approval.request").payload.description,
    );
    const buttons = optionButtons();
    expect(buttons.map((b) => b.childNodes[0].textContent)).toEqual([
      CANONICAL_LABELS.once,
      CANONICAL_LABELS.deny,
    ]);
    expect(buttonByText("Reply with text instead")).toBeUndefined();
    await act(async () => buttons[0].click());
    expect(actions.approve).toHaveBeenCalledWith(
      raw("worker.worker.approval.request").payload.request_id,
      "once",
    );
  });

  it("names an agent's move of its session in the header, outside the service session", () => {
    const t = new Timeline();
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 1;
        e.author = { kind: "system" };
        e.payload = {
          request_id: "move-1",
          tool: "hqc_move",
          description:
            "The agent asks to move this session into a new folder (made if you allow it):\n/w/foo",
          options: [
            { id: "once", label: "Allow", canonical: "once" },
            { id: "deny", label: "Deny", canonical: "deny" },
          ],
        };
      }),
    );
    show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The agent asks to move this session",
    );
    render(null, root);
    show(t, { system: true });
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The worker asks for permission",
    );
  });

  it("asks whether the session moves after its transcript (SPEC §9.2)", () => {
    const t = new Timeline();
    t.apply(
      ev("event.approval.request", (e) => {
        e.seq = 1;
        e.author = { kind: "system" };
        e.payload = {
          request_id: "follow-1",
          tool: "session.follow",
          description:
            "The transcript of this session is continued in /w/popcorn, of project popcorn, in environment work (its folder now, /w/home, is in environment default). Allowed, the session moves there, and its next start runs the agent there.",
          options: [
            { id: "once", label: "Allow", canonical: "once" },
            { id: "deny", label: "Deny", canonical: "deny" },
          ],
        };
      }),
    );
    show(t);
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "Move this session after its transcript?",
    );
    expect(root.querySelector(".perm-sub")!.textContent).toBe(
      "move after the transcript",
    );
  });

  it("an agent's publication: what it shows, the files and a Publish button, no hotkeys (SPEC 0.209)", async () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request.publish"));
    const rid = raw("event.approval.request.publish").payload.request_id;
    const { actions } = show(t, { hotkeyRequest: rid });
    // Even with the keys given to it, Enter does not publish (and Esc does not deny).
    await key("Enter");
    await key("Escape");
    expect(actions.approve).not.toHaveBeenCalled();
    expect(root.querySelector(".perm kbd")).toBeNull();
    expect(root.querySelector(".perm-title")!.textContent).toBe(
      "The agent asks to publish",
    );
    expect(root.querySelector(".perm-what")!.textContent).toBe(
      raw("event.approval.request.publish").payload.description,
    );
    const buttons = optionButtons();
    expect(buttons.map((b) => b.childNodes[0].textContent)).toEqual([
      "Publish",
      CANONICAL_LABELS.deny,
    ]);
    expect(buttonByText("Reply with text instead")).toBeUndefined();
    await act(async () => buttons[0].click());
    expect(actions.approve).toHaveBeenCalledWith(
      raw("event.approval.request.publish").payload.request_id,
      "once",
    );
  });

  it('"requests only" keeps the request cards only', () => {
    const t = new Timeline();
    t.apply(log(1, "warn", "a"));
    t.apply(workerRequest(2));
    t.apply(log(3, "error", "b"));
    const items = onlyRequests(t.items());
    expect(items).toHaveLength(1);
    expect(items[0].kind === "event" && items[0].event.type).toBe(
      "approval.request",
    );
  });
});

describe("fork of a transcript (T20, SPEC §9.3)", () => {
  it("draws session_forked as a warning line with an icon", () => {
    const forked = raw("worker.mirror.event.forked").payload.event;
    const t = new Timeline();
    t.apply(
      ev("event.system", (e) => {
        e.seq = 1;
        e.payload = forked.payload;
      }),
    );
    show(t);
    const line = root.querySelector(".line-system-session_forked")!;
    expect(line.classList.contains("line-warning")).toBe(true);
    expect(line.querySelector(".warn-icon")!.getAttribute("aria-label")).toBe(
      "Warning",
    );
    expect(line.querySelector("b")!.textContent).toBe("Fork");
    expect(line.textContent).toContain("1 turn from hqc is not in its context");
    // Other system lines stay plain.
    render(null, root);
    const t2 = new Timeline();
    t2.apply(ev("event.system", withSeq(1)));
    show(t2);
    expect(root.querySelector(".line-warning")).toBeNull();
  });
});

describe("the feed like the Claude Code tab", () => {
  const system = (seq: number, code: string, text: string) =>
    ev("event.system", (e) => {
      e.seq = seq;
      e.payload = { code, text };
    });

  it("folds a background task's notification into a line with its whole text as the peek", () => {
    const t = new Timeline();
    t.apply(
      system(
        1,
        "task_notification",
        'Background command "npm test" completed (exit code 0)\nAll 12 suites passed',
      ),
    );
    show(t);
    const fold = root.querySelector("details.line-system-task_notification")!;
    expect(fold.querySelector("summary .fold-label")!.textContent).toBe(
      "Background task ·",
    );
    expect(fold.querySelector("summary .fold-peek")!.textContent).toBe(
      'Background command "npm test" completed (exit code 0) All 12 suites passed',
    );
    expect(fold.querySelector(".fold-text")!.textContent).toBe(
      'Background command "npm test" completed (exit code 0)All 12 suites passed',
    );
    // Without an output file, nothing after the text.
    expect(fold.textContent!.endsWith("All 12 suites passed")).toBe(true);
    expect(root.querySelector(".msg-agent")).toBeNull();
  });

  it("a task's text of one line is shown whole, wrapping, on a plain line with no fold when there is no output file", () => {
    const text = 'Background command "Wait for the long build to finish and then print the whole log" completed (exit code 0)';
    const t = new Timeline();
    t.apply(system(1, "task_notification", text));
    show(t);
    expect(root.querySelector("details.line-system-task_notification")).toBeNull();
    const line = root.querySelector(".line-system-task_notification")!;
    expect(line.querySelector(".fold-label")!.textContent).toBe("Background task ·");
    expect(line.querySelector(".fold-peek")!.textContent).toBe(text);
    // Whole: the class that lets it wrap (styles.css), not the cut one.
    expect(line.querySelector(".fold-peek-whole")).not.toBeNull();
    expect(line.querySelector(".fold-text")).toBeNull();
    // Its gutter mark is no fold's chevron.
    expect(root.querySelector(".feed-mark-fold")).toBeNull();
  });

  it("a task's text of one line with an output file folds, and open shows the file without the text again", () => {
    const t = new Timeline();
    t.apply(
      ev("event.system", (e) => {
        e.seq = 1;
        e.payload = { text: 'Background command "x" completed (exit code 0)', code: "task_notification", task_id: "b1" };
      }),
    );
    t.apply(
      ev("event.attachment", (e) => {
        e.seq = 2;
        e.payload = { artifact_id: "a-b1", kind: "text", name: "b1.output" };
      }),
    );
    show(t);
    const fold = root.querySelector("details.line-system-task_notification")!;
    expect(fold.querySelector("summary .fold-peek")!.textContent).toBe('Background command "x" completed (exit code 0)');
    expect(fold.querySelector(".fold-text")).toBeNull();
    expect(fold.querySelectorAll(".attachment")).toHaveLength(1);
    expect(root.querySelector(".feed-mark-fold")).not.toBeNull();
  });

  describe("the output file of a task", () => {
    const withOutput = (size: number, body: string | Error) => {
      const t = new Timeline();
      t.apply(
        ev("event.system", (e) => {
          e.seq = 1;
          e.payload = { text: "Background command done", code: "task_notification", task_id: "b1" };
        }),
      );
      t.apply(
        ev("event.attachment", (e) => {
          e.seq = 2;
          e.payload = { artifact_id: "a-b1", kind: "text", name: "b1.output" };
        }),
      );
      const text = vi.fn(async () => {
        if (body instanceof Error) throw body;
        return body;
      });
      const artifacts = {
        meta: vi.fn(async () => ({ id: "a-b1", name: "b1.output", kind: "text", size })),
        text,
      } as unknown as ChatActions["artifacts"];
      return { t, text, artifacts };
    };
    const shown = async (t: Timeline, artifacts: ChatActions["artifacts"]) => {
      show(t, { artifacts });
      await act(async () => {
        await new Promise((r) => setTimeout(r, 0));
      });
    };

    it("is shown as raw text, titled Output, when it is 4 KB or less", async () => {
      const { t, text, artifacts } = withOutput(35, "Background command done\n$ make\n");
      await shown(t, artifacts);
      const fold = root.querySelector("details.line-system-task_notification")!;
      expect(fold.querySelector(".md-code .md-code-lang")!.textContent).toBe("Output");
      expect(fold.querySelector(".md-code pre")!.textContent).toBe("Background command done\n$ make\n");
      expect(fold.querySelector(".md-code .btn-copy")).not.toBeNull();
      expect(fold.querySelector(".card-attachment")).toBeNull();
      expect(text).toHaveBeenCalledTimes(1);
    });

    it("stays the attachment's card, its text not loaded, when it is larger", async () => {
      const { t, text, artifacts } = withOutput(4 * 1024 + 1, "x");
      await shown(t, artifacts);
      const fold = root.querySelector("details.line-system-task_notification")!;
      expect(fold.querySelector(".md-code")).toBeNull();
      expect(fold.querySelector(".card-attachment .attachment-name")!.textContent).toBe("b1.output");
      expect(text).not.toHaveBeenCalled();
    });

    it("says it failed to load", async () => {
      const { t, artifacts } = withOutput(35, new Error("HTTP 500"));
      await shown(t, artifacts);
      expect(root.querySelector("details.line-system-task_notification .error-text")!.textContent).toBe(
        "Output failed to load: HTTP 500",
      );
    });
  });

  it("says how a task ended and what it spent", () => {
    const t = new Timeline();
    // A failed notification with `usage` whose call is loaded and is no subagent's (a workflow).
    t.apply(call(50, "wf", "Workflow", { name: "build" }));
    t.apply(
      ev("event.system.task_notification", (e) => {
        e.seq = 1;
        e.payload.call_id = "wf";
        e.payload.status = "failed";
      }),
    );
    t.apply(
      ev("event.system.task_notification", (e) => {
        e.seq = 2;
        e.event_id = "0199f3a2-7c10-7000-8000-0000000001d2";
        e.payload.status = "stopped";
        delete e.payload.usage;
      }),
    );
    t.apply(
      ev("event.system.task_notification", (e) => {
        e.seq = 3;
        e.event_id = "0199f3a2-7c10-7000-8000-0000000001d3";
        e.payload.status = "completed";
        delete e.payload.usage;
      }),
    );
    show(t);
    const folds = [...root.querySelectorAll(".line-system-task_notification")];
    expect(folds.map((f) => f.querySelector(".fold-label")!.textContent)).toEqual([
      "Background task failed ·",
      "Background task stopped ·",
      "Background task ·",
    ]);
    expect(folds.map((f) => f.querySelector(".fold-stats")?.textContent ?? null)).toEqual([
      "· 155.3k tokens · 188 tools · 4m 13s",
      null,
      null,
    ]);
    // A phone: the token count without the word, and the run time (SPEC 0.205).
    expect(onPhone(folds[0].querySelector(".fold-stats")!)).toBe("· 155.3k · 4m 13s");
  });

  it("peeks at a subagent's Markdown report without its marks and shows it open as Markdown", () => {
    const report =
      "### Summary\n**Asked:** close two findings in `redraw()`.\n\n- first fixed\n- second fixed";
    const t = new Timeline();
    t.apply(system(1, "task_notification", report));
    show(t);
    const fold = root.querySelector("details.line-system-task_notification")!;
    expect(fold.querySelector("summary .fold-peek")!.textContent).toBe(
      "Summary Asked: close two findings in redraw(). first fixed second fixed",
    );
    const body = fold.querySelector(".fold-text.md")!;
    expect(body.querySelector("h3")!.textContent).toBe("Summary");
    expect(body.querySelector("p strong")!.textContent).toBe("Asked:");
    expect(body.querySelector("p code")!.textContent).toBe("redraw()");
    expect([...body.querySelectorAll("ul li")].map((li) => li.textContent)).toEqual([
      "first fixed",
      "second fixed",
    ]);
  });

  it("draws the compaction of the context as a divider", () => {
    const t = new Timeline();
    t.apply(system(1, "context_compacted", "Context compacted"));
    show(t);
    const line = root.querySelector(".line.line-system-context_compacted")!;
    expect(line.textContent).toBe("Context compacted");
    expect(root.querySelector("details.line-system-context_compacted")).toBeNull();
  });

  it("folds the summary of a compaction under a Context compacted line", () => {
    const summary =
      "This session is being continued from a previous conversation.\n\nSummary:\n1. Tests pass";
    const t = new Timeline();
    t.apply(system(1, "context_compacted", summary));
    show(t);
    const fold = root.querySelector("details.line-fold.line-system-context_compacted")!;
    expect(fold.querySelector("summary .fold-label")!.textContent).toBe("Context compacted");
    expect(fold.querySelector("summary .fold-peek")).toBeNull();
    const body = fold.querySelector(".fold-text.md")!;
    expect([...body.querySelectorAll(":scope > p")].map((p) => p.textContent)).toEqual([
      "This session is being continued from a previous conversation.",
      "Summary:",
    ]);
    expect(body.querySelector("ol li")!.textContent).toBe("Tests pass");
    expect(root.querySelector(".line.line-system-context_compacted")).toBeNull();
  });

  it("says how a compaction came and what it freed when the runtime did (SPEC 0.179)", () => {
    const t = new Timeline();
    t.apply(ev("event.system.context_compacted"));
    t.apply(
      ev("event.system.context_compacted", (e) => {
        e.seq = 45;
        e.payload = { code: "context_compacted", text: "Context compacted", trigger: "manual", pre_tokens: 9000 };
      }),
    );
    show(t);
    expect(
      root.querySelector("details.line-system-context_compacted summary .fold-label")!.textContent,
    ).toBe("Context compacted · auto · 153k tokens freed");
    expect(root.querySelector(".line.line-system-context_compacted")!.textContent).toBe(
      "Context compacted · manual",
    );
  });

  it("hides what a retraction takes back, also when it loads after the retraction (SPEC 0.179)", () => {
    const refused = ev("event.agent.message", (e) => {
      e.seq = 1;
      e.event_id = "0199f3a2-7c10-7000-8000-0000000001aa";
      e.payload = { text: "I can't help with that.", final: false };
    });
    const call1 = call(2, "toolu_r", "Bash", { command: "ls" });
    const retraction = ev("event.retraction", (e) => {
      e.seq = 4;
      e.payload.event_ids = [refused.event_id, call1.event_id];
    });
    const t = new Timeline();
    t.apply(refused);
    t.apply(call1);
    t.apply(ev("event.system", (e) => {
      e.seq = 3;
      e.payload = { code: "model_refusal_fallback", text: "claude-opus-5-5 → claude-sonnet-5" };
    }));
    t.apply(retraction);
    t.apply(agentText(5, "Here it is.", true));
    show(t);
    expect(root.textContent).not.toContain("I can't help with that.");
    expect(root.querySelector(".tool-group")).toBeNull();
    expect(root.textContent).toContain("claude-opus-5-5 → claude-sonnet-5");
    expect(root.textContent).toContain("Here it is.");
    // An older page brought after the retraction: still hidden.
    const late = new Timeline();
    late.apply(retraction);
    late.apply(refused);
    expect(late.events().map((e) => e.seq)).toEqual([]);
  });

  it("shows a reply Claude Code wrote itself as an error-style service line, not a message", () => {
    const t = new Timeline();
    t.apply(
      ev("event.agent.message", (e) => {
        e.seq = 1;
        e.payload = { text: "Credit balance is too low", final: true, runtime: true };
      }),
    );
    show(t);
    const line = root.querySelector(".line.line-system.line-runtime")!;
    expect(line.textContent).toBe("Credit balance is too low");
    expect(root.querySelector(".msg-agent")).toBeNull();
  });

  it("shows an answer an interrupt cut off muted, marked interrupted after its time", () => {
    const t = new Timeline();
    t.apply(ev("event.agent.message.interrupted"));
    t.apply(agentText(44, "All done.", true));
    show(t);
    const [cut, whole] = [...root.querySelectorAll(".msg-agent")];
    expect(cut.classList.contains("msg-interrupted")).toBe(true);
    expect(cut.querySelector(".msg-time .interrupted")!.textContent).toBe(" · interrupted");
    expect(whole.classList.contains("msg-interrupted")).toBe(false);
    expect(whole.querySelector(".interrupted")).toBeNull();
  });

  const clarify = () =>
    ev("event.clarify.request", (e) => {
      e.seq = 1;
      e.payload.questions[0].header = "Focus";
      e.payload.questions[0].option_descriptions = [
        "axum + Postgres hub work",
        "",
      ];
      e.payload.questions[1].header = "Checks";
    });
  const type = (field: HTMLInputElement, value: string) =>
    act(() => {
      field.value = value;
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });

  it("shows a question's header and each option's description under its label", () => {
    const t = new Timeline();
    t.apply(clarify());
    show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    expect(qs[0].querySelector("legend .question-header")!.textContent).toBe(
      "Focus",
    );
    expect(qs[0].querySelector("legend .question-text")!.textContent).toBe(
      "Which area should I focus on first?",
    );
    const choices = [...qs[0].querySelectorAll(".choice:not(.choice-other)")];
    expect(
      choices.map((c) => c.querySelector(".choice-label")!.textContent),
    ).toEqual(["Hub", "Worker"]);
    expect(choices[0].querySelector(".choice-desc")!.textContent).toBe(
      "axum + Postgres hub work",
    );
    expect(choices[1].querySelector(".choice-desc")).toBeNull();
    // Checkboxes for a multi question, Other among them; a question without options has
    // its text field only.
    expect(qs[1].querySelectorAll("input[type=checkbox]")).toHaveLength(4);
    expect(qs[2].querySelector(".question-header")).toBeNull();
    expect(qs[2].querySelector(".choice-other")).toBeNull();
  });

  it("sends the text of Other as the answer, for a multi question beside the checked labels", async () => {
    const t = new Timeline();
    t.apply(clarify());
    const { actions } = show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    const hub = () => root.querySelector<HTMLInputElement>('input[value="Hub"]')!;
    await act(() => hub().click());
    // Typing into Other chooses it in place of Hub.
    await type(
      qs[0].querySelector<HTMLInputElement>(".choice-other input[type=text]")!,
      "Both, hub first",
    );
    expect(hub().checked).toBe(false);
    expect(
      qs[0].querySelector<HTMLInputElement>(".choice-other input[type=radio]")!
        .checked,
    ).toBe(true);
    await act(() =>
      root.querySelector<HTMLInputElement>('input[value="clippy"]')!.click(),
    );
    await type(
      qs[1].querySelector<HTMLInputElement>(".choice-other input[type=text]")!,
      "miri",
    );
    await type(qs[2].querySelector<HTMLInputElement>("input[type=text]")!, "no");
    await act(async () =>
      root
        .querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!
        .click(),
    );
    expect(actions.answer).toHaveBeenCalledWith("req-2", {
      q1: "Both, hub first",
      q2: ["clippy", "miri"],
      q3: "no",
    });
  });

  it("an answered question shows a typed answer in Other", () => {
    const t = new Timeline();
    t.apply(clarify());
    t.apply(
      ev("event.clarify.response", (e) => {
        e.seq = 2;
        e.payload.answers = { q1: "Both, hub first", q2: ["fmt", "miri"] };
      }),
    );
    show(t);
    const qs = root.querySelectorAll(".card-clarify fieldset");
    const other = (i: number, sel: string) =>
      qs[i].querySelector<HTMLInputElement>(`.choice-other ${sel}`)!;
    expect(other(0, "input[type=radio]").checked).toBe(true);
    expect(other(0, "input[type=text]").value).toBe("Both, hub first");
    expect(
      qs[1].querySelector<HTMLInputElement>('input[value="fmt"]')!.checked,
    ).toBe(true);
    expect(other(1, "input[type=checkbox]").checked).toBe(true);
    expect(other(1, "input[type=text]").value).toBe("miri");
  });

  // SPEC 0.199: the options' previews, plain text in `<pre>`, never rendered.
  const MARKUP = "<b>Look</b> | Theme: [Dark v]";
  const previewed = () =>
    ev("event.clarify.request.preview", (e) => {
      e.seq = 1;
      e.payload.questions[0].option_previews[0] = MARKUP;
    });
  const TABS = raw("event.clarify.request.preview").payload.questions[0]
    .option_previews[1];
  const phoneMedia = () =>
    vi.stubGlobal("matchMedia", (media: string) => ({
      matches: true,
      media,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
  const radio = (v: string) =>
    root.querySelector<HTMLInputElement>(`input[value="${v}"]`)!;
  const labelOf = (v: string) => radio(v).closest("label")!;

  it("on a desktop shows beside the options the preview pointed at, else the chosen, else the first one that has one", async () => {
    const t = new Timeline();
    t.apply(previewed());
    show(t);
    const split = root.querySelector(".card-clarify fieldset .question-split")!;
    expect([...split.children].map((c) => c.className)).toEqual([
      "question-choices",
      "question-preview",
    ]);
    expect(
      split.querySelectorAll(".question-choices .choice:not(.choice-other)"),
    ).toHaveLength(3);
    // Every preview stays in the one cell, so the column keeps its height; exactly the
    // current one is visible, the others hidden from the eye and from a screen reader.
    const pres = () => [
      ...split.querySelectorAll<HTMLElement>(".question-preview > pre.choice-preview"),
    ];
    const visible = () => {
      expect(pres().map((p) => p.textContent)).toEqual([MARKUP, TABS]);
      for (const p of pres())
        expect(p.getAttribute("aria-hidden") === "true").toBe(
          p.style.visibility === "hidden",
        );
      return pres()
        .filter((p) => p.style.visibility !== "hidden")
        .map((p) => p.textContent);
    };
    // The first one that has a preview; its markup is text.
    expect(visible()).toEqual([MARKUP]);
    expect(pres()[0].querySelector("b")).toBeNull();
    const pointer = (v: string, type: string) =>
      act(() => void labelOf(v).dispatchEvent(new MouseEvent(type)));
    await pointer("Tabs", "mouseenter");
    expect(visible()).toEqual([TABS]);
    // The pointer leaves the option for the preview column: the preview stays, to be scrolled.
    await pointer("Tabs", "mouseleave");
    expect(visible()).toEqual([TABS]);
    // The option under the pointer has no preview: none is visible.
    await pointer("One page", "mouseenter");
    expect(visible()).toEqual([]);
    // The Other row and leaving the question let the pointed option go.
    const enter = (el: Element, type: string) =>
      act(() => void el.dispatchEvent(new MouseEvent(type)));
    await enter(split.querySelector(".choice-other")!, "mouseenter");
    expect(visible()).toEqual([MARKUP]);
    await pointer("Tabs", "mouseenter");
    await enter(split, "mouseleave");
    expect(visible()).toEqual([MARKUP]);
    await act(() => radio("Tabs").click());
    expect(visible()).toEqual([TABS]);
    await act(() => void radio("Sidebar").dispatchEvent(new FocusEvent("focus")));
    expect(visible()).toEqual([MARKUP]);
    // Focus moving into the preview keeps the option; elsewhere it lets it go.
    await act(
      () =>
        void radio("Sidebar").dispatchEvent(
          new FocusEvent("blur", { relatedTarget: pres()[0] }),
        ),
    );
    expect(visible()).toEqual([MARKUP]);
    await act(() => void radio("Sidebar").dispatchEvent(new FocusEvent("focus")));
    await act(() => void radio("Sidebar").dispatchEvent(new FocusEvent("blur")));
    expect(visible()).toEqual([TABS]);
    expect(root.querySelectorAll(".question-choices .choice-preview")).toHaveLength(0);
  });

  it("on a phone opens the chosen option's preview under it, as text", async () => {
    phoneMedia();
    try {
      const t = new Timeline();
      t.apply(previewed());
      show(t);
      const q = root.querySelector(".card-clarify fieldset")!;
      expect(q.querySelector(".question-split")).toBeNull();
      expect(q.querySelector(".choice-preview")).toBeNull();
      const pre = () => q.querySelectorAll("pre.choice-preview");
      await act(() => radio("Sidebar").click());
      expect(pre()).toHaveLength(1);
      expect(pre()[0].previousElementSibling).toBe(labelOf("Sidebar"));
      expect(pre()[0].textContent).toBe(MARKUP);
      expect(pre()[0].querySelector("b")).toBeNull();
      await act(() => radio("Tabs").click());
      expect(pre()).toHaveLength(1);
      expect(pre()[0].previousElementSibling).toBe(labelOf("Tabs"));
      expect(pre()[0].textContent).toBe(TABS);
      await act(() => radio("One page").click());
      expect(pre()).toHaveLength(0);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("draws no preview block for a question without previews, on a desktop or a phone", async () => {
    const none = () => {
      expect(root.querySelector(".choice-preview")).toBeNull();
      expect(root.querySelector(".question-split")).toBeNull();
      expect(
        [...root.querySelectorAll(".card-clarify fieldset")].map((f) => f.className),
      ).toEqual(["question", "question", "question"]);
    };
    const t = new Timeline();
    t.apply(clarify());
    show(t);
    await act(() => radio("Hub").click());
    none();
    render(null, root);
    phoneMedia();
    try {
      show(t);
      await act(() => radio("Hub").click());
      none();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  // The worker writes `args_preview` as compact JSON with the keys sorted (serde_json).
  const approvalFor = (seq: number, tool: string) =>
    ev("event.approval.request", (e) => {
      e.seq = seq;
      e.payload.request_id = `req-${seq}`;
      e.payload.tool = tool;
      e.payload.description = "/Users/me/work/hqc/src/main.rs";
      delete e.payload.policy_hint;
      delete e.payload.rule_suggestions;
    });
  const rawCall = (seq: number, tool: string, args_preview: string) =>
    ev("event.tool.call", (e) => {
      e.seq = seq;
      e.payload = { call_id: `c${seq}`, tool, args_preview };
    });

  it("shows an Edit as a diff of old_string and new_string", () => {
    const t = new Timeline();
    t.apply(
      call(1, "c1", "Edit", {
        file_path: "/Users/me/work/hqc/src/main.rs",
        new_string: "fn main() {\n    run();\n}",
        old_string: "fn main() {\n    todo!();\n}",
        replace_all: false,
      }),
    );
    t.apply(approvalFor(2, "Edit"));
    show(t);
    const diff = root.querySelector(".perm-change .md-code-diff")!;
    expect(diff.querySelector("pre")!.textContent).toBe(
      " fn main() {\n-    todo!();\n+    run();\n }",
    );
    expect(
      [...diff.querySelectorAll(".diff-del")].map((l) => l.textContent),
    ).toEqual(["-    todo!();"]);
    expect(
      [...diff.querySelectorAll(".diff-add")].map((l) => l.textContent),
    ).toEqual(["+    run();"]);
    expect(root.querySelector(".perm-cut")).toBeNull();
  });

  it("shows each edit of a MultiEdit and the content of a Write", () => {
    const t = new Timeline();
    t.apply(
      call(1, "c1", "MultiEdit", {
        edits: [
          { new_string: "a2", old_string: "a1" },
          { new_string: "b2", old_string: "---\nb1", replace_all: true },
        ],
        file_path: "/x/y.md",
      }),
    );
    t.apply(approvalFor(2, "MultiEdit"));
    t.apply(call(3, "c3", "Write", { content: "line 1\nline 2", file_path: "/x/z.md" }));
    t.apply(approvalFor(4, "Write"));
    show(t);
    const cards = [...root.querySelectorAll(".perm")];
    expect(cards).toHaveLength(2);
    const edits = [...cards[0].querySelectorAll(".perm-change .md-code")];
    expect(edits.map((d) => d.querySelector("pre")!.textContent)).toEqual([
      "-a1\n+a2",
      "----\n-b1\n+b2",
    ]);
    expect(
      edits.map((d) => d.querySelector(".md-code-lang")!.textContent),
    ).toEqual(["Edit 1 of 2", "Edit 2 of 2"]);
    // A removed `---` line is a removed line, not a file header.
    expect(edits[1].querySelector(".diff-file")).toBeNull();
    expect(edits[1].querySelectorAll(".diff-del")).toHaveLength(2);
    const content = cards[1].querySelector(".perm-change .md-code")!;
    expect(content.classList.contains("md-code-diff")).toBe(false);
    expect(content.querySelector(".md-code-lang")!.textContent).toBe("Content");
    expect(content.querySelector("pre")!.textContent).toBe("line 1\nline 2");
  });

  it("shows what a preview cut at 4 KB has and says it is cut", () => {
    const full = JSON.stringify({
      file_path: "/x/y.ts",
      new_string: "fixed();",
      old_string: "old line\n".repeat(600),
      replace_all: false,
    });
    const t = new Timeline();
    t.apply(rawCall(1, "Edit", full.slice(0, 4096)));
    t.apply(approvalFor(2, "Edit"));
    show(t);
    const pre = root.querySelector(".perm-change pre")!.textContent!;
    expect(pre.startsWith("-old line\n-old line\n")).toBe(true);
    expect(pre.endsWith("\n+fixed();")).toBe(true);
    expect(root.querySelector(".perm-cut")!.textContent).toBe(
      "The preview is cut at 4 KB: the rest of the change is not shown.",
    );
  });

  it("makes a path relative to the session's folder only where the path starts", () => {
    expect(relativePaths("/backup/home/u/p/f.rs", "/home/u/p")).toBe("/backup/home/u/p/f.rs");
    expect(
      relativePaths("cat /home/u/p/a.rs '/home/u/p/b c' --out=/home/u/p/o", "/home/u/p/"),
    ).toBe("cat a.rs 'b c' --out=o");
    expect(relativePaths("/home/u/p/f.rs", "/home/u/p")).toBe("f.rs");
  });

  it("reads a JSON preview cut anywhere: an open string ends, a dangling key goes", () => {
    expect(cutJson('{"a":"x\\')).toEqual({ value: { a: "x" }, cut: true });
    expect(cutJson('{"a":"x\\u00')).toEqual({ value: { a: "x" }, cut: true });
    expect(cutJson('{"a":"x\\\\')).toEqual({ value: { a: "x\\" }, cut: true });
    expect(cutJson('{"edits":[{"new_string":"ab","old_st')).toEqual({
      value: { edits: [{ new_string: "ab" }] },
      cut: true,
    });
    expect(cutJson('{"a":1,"b":tru')).toEqual({ value: { a: 1 }, cut: true });
    expect(cutJson('{"a":"x",')).toEqual({ value: { a: "x" }, cut: true });
    expect(cutJson('{"a":"x"}')).toEqual({ value: { a: "x" }, cut: false });
    expect(cutJson("not json")).toBeUndefined();
  });

  it("writes a call's arguments as indented JSON without the outer braces, the lines of a string under its key", () => {
    const args = {
      description: "Wait",
      n: 2,
      ok: true,
      none: null,
      tags: ["a", { b: [] }],
      empty: {},
      prompt: 'one\n\ntwo "q"\\n',
    };
    expect(argsText(JSON.stringify(args))).toEqual({
      text: [
        '"description": "Wait",',
        '"n": 2,',
        '"ok": true,',
        '"none": null,',
        '"tags": [',
        '  "a",',
        "  {",
        '    "b": []',
        "  }",
        "],",
        '"empty": {},',
        '"prompt": "one',
        "",
        '  two \\"q\\"\\\\n"',
      ].join("\n"),
      cut: false,
    });
    // A string that ends with a line break: its closing quote stays under the key.
    expect(argsText('{"a":"x\\n"}')).toEqual({ text: '"a": "x\n  "', cut: false });
    // Cut at 4 KB: as far as it goes.
    expect(argsText('{"prompt":"a\\nb')).toEqual({ text: '"prompt": "a\n  b"', cut: true });
    // No field: no text. Only an object loses its brackets.
    expect(argsText("{}")).toEqual({ text: "", cut: false });
    expect(argsText('["a"]')).toEqual({ text: '[\n  "a"\n]', cut: false });
    expect(argsText("not json")).toBeUndefined();
  });

  it("a call without arguments opens with no Arguments section", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "mcp__curator__list_tabs", {}));
    t.apply(result(2, "a"));
    show(t);
    await act(async () => root.querySelector<HTMLButtonElement>(".tool-group-head")!.click());
    const row = root.querySelector(".tool-row")!;
    expect([...row.querySelectorAll(".label")].map((l) => l.textContent)).toEqual(["Result"]);
    expect(row.textContent).not.toContain("{}");
  });

  it("the group's header: its tools, or its one call; MCP tools by name and server, paths relative to the session's folder", async () => {
    const t = new Timeline();
    t.apply(call(1, "a", "Read", { file_path: "/Users/me/work/hqc/src/main.rs" }));
    t.apply(result(2, "a"));
    t.apply(
      call(3, "b", "mcp__plugin_chrome-devtools-mcp_chrome-devtools__take_screenshot", {
        filePath: "/tmp/s.png",
      }),
    );
    t.apply(result(4, "b"));
    t.apply(
      call(5, "c", "Bash", {
        command: "cat /Users/me/work/hqc/Cargo.toml /Users/me/work/hqc-old/x",
      }),
    );
    t.apply(result(6, "c"));
    t.apply(agentText(7, "Next.", false));
    t.apply(call(8, "d", "mcp__gitea__list_issues", { query: "label:bug" }));
    t.apply(result(9, "d"));
    show(t, { workspaceRoot: "/Users/me/work/hqc" });
    const [g, g2] = [...root.querySelectorAll(".tool-group")];
    expect(g.querySelector(".tool-group-head .tool-peek")!.textContent).toBe(
      "(Read, chrome-devtools/take_screenshot, Bash)",
    );
    expect(g2.querySelector(".tool-group-head .tool-peek")!.textContent).toBe(
      "list_issues (gitea) label:bug",
    );
    await act(async () =>
      g.querySelector<HTMLButtonElement>(".tool-group-head")!.click(),
    );
    const rows = [...g.querySelectorAll(".tool-row summary")];
    expect(rows[0].querySelector(".tool-line")!.textContent).toBe("src/main.rs");
    expect(rows[1].querySelector(".tool-name")!.textContent).toBe(
      "take_screenshot (chrome-devtools)",
    );
    expect(rows[2].querySelector(".tool-line")!.textContent).toBe(
      "cat Cargo.toml /Users/me/work/hqc-old/x",
    );
  });

  it("shows the user's own message as typed: no Markdown, line breaks kept", () => {
    const text = "**not bold** and `code`\n- not a list";
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = text;
        e.payload.artifact_ids = [];
      }),
    );
    t.addPending("op-2", "_still_ typed");
    show(t);
    const [sent, pending] = [...root.querySelectorAll(".msg-user .msg-bubble")];
    expect(sent.querySelector(".msg-text")!.textContent).toBe(text);
    expect(pending.querySelector(".msg-text")!.textContent).toBe("_still_ typed");
    expect(root.querySelector(".msg-user strong, .msg-user em, .msg-user li, .msg-user code")).toBeNull();
  });

  const REPOSITORY = "https://github.com/DrZlo13/hqc";
  /** The links of the owner's message `text`: what each is labelled and what it opens. */
  function ownLinks(text: string, repository?: string): [string, string][] {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = text;
        e.payload.artifact_ids = [];
      }),
    );
    show(t, { repository });
    const msg = root.querySelector(".msg-user .msg-text")!;
    expect(msg.textContent).toBe(text);
    const links = [...msg.querySelectorAll("a")];
    for (const a of links) {
      expect([a.target, a.rel, a.title]).toEqual(["_blank", "noopener noreferrer", a.getAttribute("href")]);
    }
    return links.map((a) => [a.textContent!, a.getAttribute("href")!]);
  }

  it("links the addresses of the user's message, labelled as typed, without what closes the sentence", () => {
    expect(ownLinks("See HTTPS://not.this and https://Example.com/a_(b). Not javascript:alert(1)")).toEqual([
      ["https://Example.com/a_(b)", "https://example.com/a_(b)"],
    ]);
  });

  it("leaves a long run of closing brackets after an address out of it", () => {
    const tail = ").".repeat(100_000);
    expect(ownLinks(`https://a.example/b_(c)${tail}`)).toEqual([["https://a.example/b_(c)", "https://a.example/b_(c)"]]);
  });

  it("links `#123` of the user's message to the issue of the folder's repository", () => {
    expect(ownLinks("#12, (#3) and #123456\n#7: fix", REPOSITORY)).toEqual([
      ["#12", `${REPOSITORY}/issues/12`],
      ["#3", `${REPOSITORY}/issues/3`],
      ["#123456", `${REPOSITORY}/issues/123456`],
      ["#7", `${REPOSITORY}/issues/7`],
    ]);
  });

  it("leaves the quotes and the dots around an address out of it", () => {
    expect(ownLinks("см. «https://a.example/x», “https://b.example/y”…")).toEqual([
      ["https://a.example/x", "https://a.example/x"],
      ["https://b.example/y", "https://b.example/y"],
    ]);
  });

  it("leaves `#` inside a word, a path, an entity or a longer number as text", () => {
    expect(ownLinks("C#12 a/b#12 #12345678 &#123; ##12 #012 #12a фикс#12", REPOSITORY)).toEqual([]);
  });

  it("does not link `#12` inside an address, and links addresses and numbers in their order", () => {
    expect(ownLinks("#1 https://a.example/x?q=(#12 #2", REPOSITORY)).toEqual([
      ["#1", `${REPOSITORY}/issues/1`],
      ["https://a.example/x?q=(#12", "https://a.example/x?q=(#12"],
      ["#2", `${REPOSITORY}/issues/2`],
    ]);
  });

  it("leaves `#12` as text without a repository, and inside a quote", () => {
    expect(ownLinks("look at #12")).toEqual([]);
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "text\n> #12 https://a.example\ntext";
        e.payload.artifact_ids = [];
      }),
    );
    show(t, { repository: REPOSITORY });
    expect(root.querySelector(".msg-user .msg-text a")).toBeNull();
  });

  it("links `#12` in a message being sent", () => {
    const t = new Timeline();
    t.addPending("op-2", "merge #12");
    show(t, { repository: REPOSITORY });
    expect(root.querySelector(".msg-pending .msg-text a")!.getAttribute("href")).toBe(`${REPOSITORY}/issues/12`);
  });

  it("shows a run of '>' lines in the user's message as one quote block, with one line break around it", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "before\n\n> one\n> two\n>\n> three\n\nafter > not a quote\nlast";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    const text = root.querySelector(".msg-user .msg-text")!;
    // The fourth node is the message's buttons, at the end of its text.
    expect([...text.childNodes].slice(0, 3).map((n) => n.nodeName)).toEqual(["#text", "BLOCKQUOTE", "#text"]);
    expect(text.childNodes[0].textContent).toBe("before\n");
    expect((text.childNodes[1] as HTMLElement).className).toBe("msg-quote");
    expect(text.childNodes[1].textContent).toBe("one\ntwo\n\nthree");
    expect(text.childNodes[2].textContent).toBe("\nafter > not a quote\nlast");
  });

  it("puts no line break after a quote that ends the message, nor around the one that starts it", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "> first\n\nmiddle\n\n> last\n\n";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    const text = root.querySelector(".msg-user .msg-text")!;
    // The first quote stands above the time, not in the text.
    expect([...text.childNodes].slice(0, 2).map((n) => n.nodeName)).toEqual(["#text", "BLOCKQUOTE"]);
    expect(text.childNodes[0].textContent).toBe("middle\n");
    expect((text.childNodes[1] as HTMLElement).className).toBe("msg-quote");
    // Nothing between the quote and the buttons at the end.
    expect(text.childNodes[2]?.nodeName).not.toBe("#text");
  });

  it("shows a quote that starts a message above the time, full width, and the rest of the text after it", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "> one\n> two\n\n\nthe rest";
        e.payload.artifact_ids = [];
      }),
    );
    t.addPending("op-2", "> pending quote\n\npending rest");
    show(t);
    const [sent, pending] = [...root.querySelectorAll(".msg-user .msg-bubble")];
    const lead = sent.firstElementChild as HTMLElement;
    expect(lead.className).toBe("msg-quote msg-quote-lead");
    expect(lead.getAttribute("role")).toBe("button");
    expect(lead.getAttribute("tabindex")).toBe("0");
    expect(lead.textContent).toBe("one\ntwo");
    expect(lead.nextElementSibling!.classList.contains("msg-time")).toBe(true);
    const text = sent.querySelector(".msg-text")!;
    expect(text.querySelector(".msg-quote")).toBeNull();
    expect(text.firstChild!.textContent).toBe("the rest");
    // A message being sent: the quote above its clock.
    const plead = pending.firstElementChild as HTMLElement;
    expect(plead.className).toBe("msg-quote msg-quote-lead");
    expect(plead.nextElementSibling!.className).toBe("msg-time msg-sending");
    expect(pending.querySelector(".msg-text")!.textContent).toBe("pending rest");
  });

  it("puts every quote the message starts with above the time, the blank lines between them too", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "> first\n\n> second\n\nthe reply";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    const bubble = root.querySelector(".msg-user .msg-bubble")!;
    const leads = [...bubble.children].filter((c) => c.classList.contains("msg-quote-lead"));
    expect(leads.map((q) => q.textContent)).toEqual(["first", "second"]);
    expect(leads[1].nextElementSibling!.classList.contains("msg-time")).toBe(true);
    const text = bubble.querySelector(".msg-text")!;
    expect(text.querySelector(".msg-quote")).toBeNull();
    expect(text.firstChild!.textContent).toBe("the reply");
  });

  it("a quote in the middle or at the end of a message stays inline, beside the text", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "text\n> mid\ntext";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    expect(root.querySelector(".msg-user .msg-quote-lead")).toBeNull();
    expect(root.querySelector(".msg-user .msg-text > .msg-quote")).not.toBeNull();
  });

  it("a message that is only a quote keeps its buttons", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "> only a quote";
        e.payload.artifact_ids = [];
      }),
    );
    t.apply(
      ev("event.approval.response.message", (e) => ((e.seq = 2), (e.payload.message = "> a quoted answer"))),
    );
    show(t);
    const bubble = root.querySelector(".msg-user:not(.msg-answer) .msg-bubble")!;
    expect(bubble.querySelector(".msg-quote-lead")!.textContent).toBe("only a quote");
    expect(bubble.querySelector(".msg-text .msg-tail button[aria-label]")).not.toBeNull();
    const answer = root.querySelector(".msg-user.msg-answer .msg-bubble")!;
    expect(answer.querySelector(".msg-quote-lead")!.textContent).toBe("a quoted answer");
    expect(answer.querySelector(".msg-text .msg-tail button[aria-label]")).not.toBeNull();
  });

  it("is a quote only as `Quote` writes it: '> text' or a bare '>'; '>>> x' and an indented '> x' stay text", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = ">>> x\n  > y\n>z";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    expect(root.querySelector(".msg-user .msg-quote")).toBeNull();
    expect(root.querySelector(".msg-user .msg-text")!.textContent).toContain(">>> x\n  > y\n>z");
  });

  it("a quote is a button of the keyboard: Enter and Space press it, other keys do not", () => {
    const t = new Timeline();
    t.apply(
      ev("event.user.message", (e) => {
        e.payload.text = "> quoted\n\nwhy";
        e.payload.artifact_ids = [];
      }),
    );
    show(t);
    const quote = root.querySelector<HTMLElement>(".msg-user .msg-quote")!;
    expect(quote.getAttribute("role")).toBe("button");
    expect(quote.getAttribute("tabindex")).toBe("0");
    const clicks = vi.fn();
    quote.addEventListener("click", clicks);
    const press = (key: string) => {
      const k = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      quote.dispatchEvent(k);
      return k.defaultPrevented;
    };
    expect(press("Enter")).toBe(true);
    expect(press(" ")).toBe(true);
    expect(press("a")).toBe(false);
    expect(clicks).toHaveBeenCalledTimes(2);
  });

  it("drawingBlock names the block that draws an event inside another's: a thinking row, a request's call, a reply's question", () => {
    const mk = (seq: number, type: string, payload: object) =>
      parseEvent({ session_id: "s", event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, "0")}`, seq, ts: "2026-10-24T18:00:00Z", author: { kind: "agent", id: "s" }, type, payload });
    const call = (seq: number, id: string, tool = "Read") => mk(seq, "tool.call", { call_id: id, tool, args_preview: "{}" });
    const t = new Timeline();
    t.apply(call(1, "c1"));
    t.apply(mk(2, "agent.thinking", { text: "hm" }));
    t.apply(call(3, "c2"));
    t.apply(call(4, "c3", "Bash"));
    t.apply(mk(5, "approval.request", { request_id: "r1", tool: "Bash", description: "run", options: [] }));
    t.apply(mk(6, "agent.message", { text: "between", final: true }));
    const blocks = buildFeed(t.items(), t, "folded");
    const kinds = blocks.map((b) => b.kind);
    expect(kinds).toEqual(["tools", "approval", "agent"]);
    // Folded, the thinking row is inside the group of calls that starts at seq 1, the request's call in its card.
    expect(drawingBlock(blocks, 2)).toBe(0);
    expect(drawingBlock(blocks, 3)).toBe(0);
    expect(drawingBlock(blocks, 4)).toBe(1);
    expect(drawingBlock(blocks, 5)).toBe(1);
    expect(drawingBlock(blocks, 6)).toBe(2);
    expect(drawingBlock(blocks, 99)).toBeUndefined();
    // The result of the allowed call, which holds an edit's changed lines, is in the card too.
    t.apply(mk(7, "approval.response", { request_id: "r1", option_id: "allow_once", by: "user" }));
    t.apply(mk(8, "tool.result", { call_id: "c3", error: false, result_preview: "ok" }));
    expect(drawingBlock(buildFeed(t.items(), t, "folded"), 8)).toBe(1);
    // A reply's question is drawn in the reply's block (as well as in its own).
    const r = new Timeline();
    r.apply(mk(10, "peer.message", { from_session_id: "other", text: "what?", mode: "ask", artifact_ids: [] }));
    r.apply(mk(11, "agent.message", { text: "this", final: true, in_reply_to: r.events()[0].event_id }));
    const reply = buildFeed(r.items(), r, "separate").filter((b) => b.kind === "reply-to");
    expect(reply).toHaveLength(1);
    expect(drawingBlock(reply, 10)).toBe(0);
    expect(drawingBlock(reply, 11)).toBe(0);
    // A side answer is drawn in its question's block.
    const q = new Timeline();
    q.apply(mk(20, "side.question", { text: "q?" }));
    q.apply(mk(21, "side.answer", { question: q.events()[0].event_id, text: "a" }));
    const sides = buildFeed(q.items(), q, "separate");
    expect(drawingBlock(sides, 21, q.events()[0].event_id)).toBe(0);
    expect(drawingBlock(sides, 21)).toBeUndefined();
  });

  it("drawingBlock gives an event that two blocks hold to the one that starts at it: a reply's result, a foreground subagent's report", () => {
    const mk = (seq: number, type: string, payload: object) =>
      parseEvent({ session_id: "s", event_id: `0199f3a2-7c10-7000-8000-${String(seq).padStart(12, "0")}`, seq, ts: "2026-10-24T18:00:00Z", author: { kind: "agent", id: "s" }, type, payload });
    const t = new Timeline();
    t.apply(mk(1, "tool.call", { call_id: "a", tool: "hqc_ask", args_preview: '{"session":"other","text":"what?"}' }));
    t.apply(mk(2, "tool.result", { call_id: "a", error: false, result_preview: '{"from":"other","reply":"the reply"}' }));
    t.apply(mk(3, "tool.call", { call_id: "b", tool: "Agent", args_preview: '{"description":"d","prompt":"p"}' }));
    t.apply(mk(4, "tool.result", { call_id: "b", error: false, result_preview: "the report" }));
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["sent", "reply-from", "subagent", "subagent-end"]);
    expect([1, 2, 3, 4].map((seq) => drawingBlock(blocks, seq))).toEqual([0, 1, 2, 3]);
  });

});

// An answer the hub took closes the card at once, before the response event comes over the
// socket (SPEC 0.187).
describe("an answered request closes before its event", () => {
  const session = (api: Partial<Api>) => {
    const socket = { subscribe: () => () => {} } as unknown as HubSocket;
    return new ChatSession(api as Api, socket, "s1");
  };

  it("a clarify card closes when its Answer resolved", async () => {
    const s = session({ clarify: vi.fn(async () => ({})) as never });
    s.timeline.apply(ev("event.clarify.request", withSeq(1)));
    const { draw } = show(s.timeline, {
      answer: (id, a, action) => s.answer(id, a, action),
    });
    for (const v of ["Worker", "clippy"]) await act(async () => void root.querySelector<HTMLInputElement>(`input[value="${v}"]`)!.click());
    const text = root.querySelector<HTMLInputElement>(".card-clarify fieldset:nth-of-type(3) input[type=text]")!;
    await act(() => {
      text.value = "no";
      text.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!.click());
    await act(async () => {});
    draw();
    expect(root.querySelector(".card-clarify button")).toBeNull();
    expect(root.querySelector(".card-clarify.is-closed")).not.toBeNull();
  });

  it("a permission card shows its outcome when its Allow resolved", async () => {
    const s = session({ approve: vi.fn(async () => ({})) as never });
    s.timeline.apply(ev("event.approval.request", withSeq(1)));
    const { draw } = show(s.timeline, {
      approve: (id, o, m) => s.approve(id, o, m),
    });
    await act(async () => optionButtons()[0].click());
    await act(async () => {});
    draw();
    expect(optionButtons()).toHaveLength(0);
    expect(root.querySelector(".perm-done-row .outcome")!.textContent).toContain("allowed");
  });

  it("a 409 on Answer leaves no error and the card shows the outcome of the refreshed page", async () => {
    const response = ev("event.clarify.response", withSeq(2));
    const api = {
      clarify: vi.fn(async () => {
        throw new ApiError(409, "the request is already closed", "request_closed");
      }),
      eventsBefore: vi.fn(async () => ({ events: [response], invalid: [], maxSeq: 2, minSeq: 2, count: 1 })),
    };
    const s = session(api as never);
    s.timeline.apply(ev("event.clarify.request", withSeq(1)));
    const { draw } = show(s.timeline, { answer: (id, a, action) => s.answer(id, a, action) });
    for (const v of ["Worker", "clippy"]) await act(async () => void root.querySelector<HTMLInputElement>(`input[value="${v}"]`)!.click());
    const text = root.querySelector<HTMLInputElement>(".card-clarify fieldset:nth-of-type(3) input[type=text]")!;
    await act(() => {
      text.value = "no";
      text.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => root.querySelector<HTMLButtonElement>(".card-clarify button[type=submit]")!.click());
    await act(async () => {});
    draw();
    expect(root.querySelector(".card-clarify .error-text")).toBeNull();
    expect(root.querySelector(".card-clarify.is-closed")).not.toBeNull();
  });

  it("a 409 applies only the event that closed the request: the rest of the page waits for the socket", async () => {
    const request = ev("event.clarify.request", withSeq(1));
    const later = ev("event.agent.message", withSeq(3));
    const api = {
      clarify: vi.fn(async () => {
        throw new ApiError(409, "the request is already closed", "request_closed");
      }),
      eventsBefore: vi.fn(async () => ({
        events: [ev("event.clarify.response", withSeq(2)), later],
        invalid: [],
        maxSeq: 3,
        minSeq: 2,
        count: 2,
      })),
    };
    const s = session(api as never);
    s.timeline.apply(request);
    await s.answer("req-2", {});
    expect(s.timeline.requestFate("req-2").response).toBeDefined();
    expect(s.timeline.lastSeq).toBe(1);
    expect(s.timeline.events().some((e) => e.seq === 3)).toBe(false);
  });

  it("a 409 without the closing event in the page stays an error", async () => {
    const request = ev("event.clarify.request", withSeq(1));
    const api = {
      clarify: vi.fn(async () => {
        throw new ApiError(409, "the request is already closed", "request_closed");
      }),
      eventsBefore: vi.fn(async () => ({ events: [ev("event.agent.message", withSeq(2))], invalid: [], maxSeq: 2, minSeq: 2, count: 1 })),
    };
    const s = session(api as never);
    s.timeline.apply(request);
    await expect(s.answer("req-2", {})).rejects.toMatchObject({ code: "request_closed" });
    expect(s.timeline.requestFate("req-2").response).toBeUndefined();
  });

  it("the local answer is dropped when the hub's event comes, and not kept after it", () => {
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    t.markAnswered("req-1", { request_id: "req-1", option_id: "allow" });
    expect(t.answeredLocally()).toBe(true);
    expect(t.openRequests()).toHaveLength(0);
    t.apply(ev("event.approval.response", withSeq(2)));
    expect(t.answeredLocally()).toBe(false);
    t.markAnswered("req-1", { request_id: "req-1", option_id: "allow" });
    expect(t.answeredLocally()).toBe(false);
  });

  it("two presses in one tick send one request", async () => {
    const approve = vi.fn(() => new Promise<void>(() => {}));
    const t = new Timeline();
    t.apply(ev("event.approval.request", withSeq(1)));
    show(t, { approve });
    await act(async () => {
      const b = optionButtons()[0];
      b.click();
      b.click();
    });
    expect(approve).toHaveBeenCalledTimes(1);
  });
});

// `/goal` (SPEC 0.218): the timeline's fold, the feed and the lines of the runtime's checks.
describe("goal", () => {
  const goalEvent = (seq: number, state: string, extra: Record<string, unknown> = {}, text = "x") =>
    ev("event.system.goal", (e) => {
      e.seq = seq;
      e.event_id = `0199f3a2-7c10-7000-8000-0000000004${String(seq).padStart(2, "0")}`;
      e.payload = { text, code: "goal", goal: { condition: "tests pass", state, ...extra } };
    });
  const cleared = (seq: number) =>
    ev("event.system", (e) => {
      e.seq = seq;
      e.event_id = `0199f3a2-7c10-7000-8000-0000000004${String(seq).padStart(2, "0")}`;
      e.payload = { text: "Conversation cleared", code: "conversation_cleared" };
    });
  const fold = (...evs: HqcEvent[]) => {
    const t = new Timeline();
    for (const e of evs) t.apply(e);
    return t.goal();
  };

  it("folds the goal over its events: set, each check, the end", () => {
    expect(fold()).toBeNull();
    expect(fold(goalEvent(1, "set"))).toEqual({ condition: "tests pass", checks: 0 });
    expect(
      fold(goalEvent(1, "set"), goalEvent(2, "unmet", { reason: "1 test fails" }), goalEvent(3, "unmet", { reason: "2 tests fail" })),
    ).toEqual({ condition: "tests pass", checks: 2, reason: "2 tests fail" });
    // A check whose `set` is on a page not loaded still starts the goal.
    expect(fold(goalEvent(2, "unmet", { reason: "r" }))).toEqual({ condition: "tests pass", checks: 1, reason: "r" });
    for (const end of ["met", "failed", "cleared"]) {
      expect(fold(goalEvent(1, "set"), goalEvent(2, "unmet"), goalEvent(3, end))).toBeNull();
    }
    // A new goal after the end starts from no checks and no reason.
    expect(fold(goalEvent(1, "set"), goalEvent(2, "unmet", { reason: "r" }), goalEvent(3, "cleared"), goalEvent(4, "set"))).toEqual({
      condition: "tests pass",
      checks: 0,
    });
    // `/clear` starts a conversation that has no goal.
    expect(fold(goalEvent(1, "set"), goalEvent(2, "unmet"), cleared(3))).toBeNull();
    // A compaction writes the active goal's `set` again: its checks stay; another condition starts anew.
    expect(fold(goalEvent(1, "set"), goalEvent(2, "unmet", { reason: "r" }), goalEvent(3, "set"))).toEqual({
      condition: "tests pass",
      checks: 1,
      reason: "r",
    });
    expect(fold(goalEvent(1, "set"), goalEvent(2, "unmet", { reason: "r" }), goalEvent(3, "set", { condition: "lint is clean" }))).toEqual({
      condition: "lint is clean",
      checks: 0,
    });
  });

  it("draws no block for a goal set or cleared and keeps a group of calls together past it", () => {
    const call = (seq: number) =>
      ev("event.tool.call", (e) => {
        e.seq = seq;
        e.payload.call_id = `c${seq}`;
      });
    const t = new Timeline();
    for (const e of [call(1), goalEvent(2, "set"), call(3), goalEvent(4, "cleared")]) t.apply(e);
    const blocks = buildFeed(t.items(), t, "separate");
    expect(blocks.map((b) => b.kind)).toEqual(["tools"]);
    expect((blocks[0] as any).rows).toHaveLength(2);
    const shown = new Timeline();
    shown.apply(goalEvent(1, "unmet"));
    expect(buildFeed(shown.items(), shown, "separate")).toHaveLength(1);
  });

  it("draws a goal's end and each check that failed as the runtime's terminal does", () => {
    const t = new Timeline();
    t.apply(goalEvent(1, "met", { checks: 3, duration_ms: 55000, tokens: 918 }, "Goal achieved"));
    t.apply(goalEvent(2, "unmet", {}, "Goal not yet met… continuing"));
    t.apply(goalEvent(3, "failed", { reason: "The build is still red." }, "Goal could not be achieved"));
    t.apply(goalEvent(4, "met", {}, "Goal achieved"));
    show(t);
    const lines = [...root.querySelectorAll(".line-system-goal")];
    expect(lines).toHaveLength(4);
    expect(lines[0].textContent).toBe("Goal achieved (55s · 3 checks · 918 tokens)");
    expect(lines[0].classList.contains("line-goal-met")).toBe(true);
    expect(lines[0].querySelector(".goal-note")).not.toBeNull();
    expect(lines[1].textContent).toBe("Goal not yet met… continuing");
    expect(lines[1].classList.contains("line-goal-unmet")).toBe(true);
    expect(lines[2].classList.contains("line-warning")).toBe(true);
    expect(lines[2].querySelector(".warn-icon")).not.toBeNull();
    expect(lines[2].textContent).toBe("Goal could not be achieved" + "The build is still red.");
    expect(lines[2].querySelector(".goal-reason")!.textContent).toBe("The build is still red.");
    // What the runtime did not say is left out.
    expect(lines[3].textContent).toBe("Goal achieved");
  });
});

describe("a Workflow's card (SPEC §6, since 0.415)", () => {
  const SCRIPT = "export const meta = {\n  name: 'review',\n  description: 'Review the changes',\n}\n";
  const launched = (seq: number) =>
    ev("event.tool.result", (e) => {
      e.seq = seq;
      e.ts = "2026-10-22T10:00:02Z";
      e.payload = {
        call_id: "toolu_01Flow",
        result_preview: "Workflow launched in background. Task ID: wg2gtpkim\nSummary: Stop probe",
        error: false,
      };
    });
  const started = () => {
    const t = new Timeline();
    t.apply(call(1, "toolu_01Flow", "Workflow", { script: SCRIPT }));
    return t;
  };
  const running = () => {
    const t = started();
    t.apply(launched(2));
    t.apply(ev("event.subagents.live.workflow"));
    t.liveAgentsAt = NOW;
    return t;
  };
  const card = () => root.querySelector('section[aria-label="Workflow"]')!;
  const status = () => card().querySelector(".subagent-status")!.textContent;
  const marks = (row: Element) => row.querySelector('[role="img"]')!.getAttribute("aria-label");
  const phases = () =>
    [...card().querySelectorAll(".wf-phase")].map((r) => [
      marks(r),
      r.querySelector(".wf-name")!.textContent,
      r.querySelector(".wf-count")!.textContent,
      r.querySelector(".subagent-stats")!.textContent,
    ]);
  const agents = () =>
    [...card().querySelectorAll(".wf-agent")].map((r) => [
      marks(r),
      r.querySelector(".wf-name")!.textContent,
      r.querySelector(".wf-what")!.textContent,
      r.querySelector(".subagent-stats")!.textContent,
    ]);
  const click = (sel: string) => act(() => void card().querySelector<HTMLButtonElement>(sel)!.click());

  it("is a block of its own in place of the call's row", () => {
    const t = started();
    t.apply(call(3, "b", "Read", { file_path: "a.txt" }));
    expect(buildFeed(t.items(), t, "separate").map((b) => b.kind)).toEqual(["workflow", "tools"]);
  });

  it("running, closed: the phase it is in, its counts and a line per phase, ticking", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      let clock = NOW;
      show(running(), { now: () => clock });
      expect(root.querySelector(".tool-group")).toBeNull();
      expect(card().classList.contains("subagent-running")).toBe(true);
      expect(card().querySelector(".subagent-label")!.textContent).toBe("Workflow:");
      expect(card().querySelector(".subagent-task")!.textContent).toBe("Review the changed files");
      expect(card().querySelector(".wf-words")!.textContent).toBe("Verify · 2 of 4 agents done");
      expect(card().querySelector(".subagent-status .subagent-stats")!.textContent).toBe(
        "248.4k tokens · 61 tools · 2m 40s",
      );
      expect(phases()).toEqual([
        ["done", "Review", "2 of 2 agents", "1m 12s"],
        ["running", "Verify", "0 of 2 agents", "52s"],
      ]);
      expect(agents()).toEqual([]);
      await act(async () => {
        clock += 2000;
        vi.advanceTimersByTime(1000);
      });
      expect(phases()[1][3]).toBe("54s");
      expect(phases()[0][3]).toBe("1m 12s");
    } finally {
      vi.useRealTimers();
    }
  });

  it("open: each phase's agents, then the script and result behind a button", () => {
    show(running());
    click(".subagent-head");
    expect(agents()).toEqual([
      ["done", "review:bugs", "", "61.2k · 1m 12s"],
      ["error", "review:security", "API error 529", "12.4k · 21s"],
      ["running", "verify:bugs", "Bash: cargo test", "22.3k · 52s"],
      ["not started", "verify:docs", "", ""],
    ]);
    expect(card().querySelector(".tool-row-body")).toBeNull();
    expect(card().querySelector(".wf-script")!.textContent).toBe("Script and result");
    click(".wf-script");
    expect(card().querySelector(".tool-row-body")!.textContent).toContain("Review the changes");
  });

  it("without phases shows two lines closed and its agents open", () => {
    const t = started();
    t.apply(
      ev("event.subagents.live.workflow", (e) => {
        e.payload.agents[0].workflow = { phases: [], agents: [{ label: "one", state: "running", start_ms: 1, duration_ms: 1000 }] };
      }),
    );
    show(t);
    expect(card().querySelector(".wf-words")!.textContent).toBe("0 of 1 agent done");
    expect(card().querySelector(".wf-list")).toBeNull();
    click(".subagent-head");
    expect(agents()).toEqual([["running", "one", "", "1s"]]);
  });

  it("done: its run time, what the notification's usage says and its last phases; the notification stays a line", () => {
    const t = started();
    t.apply(launched(2));
    t.apply(
      ev("event.system.workflow_notification", (e) => {
        e.seq = 61;
        e.ts = "2026-10-22T10:02:41Z";
        e.payload.status = "completed";
        e.payload.usage = { total_tokens: 33_257, tool_uses: 2, duration_ms: 12_784 };
        e.payload.workflow.agents[1].state = "done";
      }),
    );
    expect(buildFeed(t.items(), t, "separate").map((b) => b.kind)).toEqual(["workflow", "task"]);
    show(t);
    expect(card().classList.contains("subagent-done")).toBe(true);
    expect(card().querySelector(".subagent-task")!.textContent).toBe("Stop probe");
    expect(status()).toBe("Done · 2m 40s33.3k tokens · 2 tools");
    expect(phases()).toEqual([["done", "Work", "2 of 2 agents", "1s"]]);
  });

  it("stopped: its phases and agents are marked stopped", () => {
    const t = started();
    t.apply(ev("event.system.workflow_notification"));
    show(t);
    expect(status()).toBe("Stopped");
    expect(phases()).toEqual([["stopped", "Work", "1 of 2 agents", "1s"]]);
    click(".subagent-head");
    expect(agents().map((a) => a[0])).toEqual(["done", "stopped"]);
  });

  it("stopped with an agent still queued: its phase is stopped, not unstarted", () => {
    const t = started();
    t.apply(
      ev("event.system.workflow_notification", (e) => {
        e.payload.workflow = {
          phases: ["Work", "After"],
          agents: [
            { label: "one", phase: 0, state: "done", start_ms: 1, duration_ms: 1000 },
            { label: "two", phase: 0, state: "queued" },
            { label: "three", phase: 0, state: "running", activity: "Bash: sleep 60", start_ms: 1, duration_ms: 1000 },
          ],
        };
      }),
    );
    show(t);
    expect(phases()).toEqual([
      ["stopped", "Work", "1 of 3 agents", "1s"],
      ["not started", "After", "", ""],
    ]);
    click(".subagent-head");
    expect(agents()[2]).toEqual(["stopped", "three", "", "1s"]);
  });

  it("a phase whose every agent failed has the cross", () => {
    const t = started();
    t.apply(
      ev("event.subagents.live.workflow", (e) => {
        for (const a of e.payload.agents[0].workflow.agents) if (a.phase === 0) a.state = "failed";
      }),
    );
    show(t);
    expect(phases()[0][0]).toBe("error");
  });

  it("before a result waits for permission while its request is open, and is stopped once its turn ended", () => {
    const asked = (seq: number, call_id?: string) =>
      ev("event.approval.request", (e) => {
        e.seq = seq;
        e.payload.tool = "Workflow";
        e.payload.call_id = call_id;
        delete e.payload.subagent;
        delete e.payload.approver;
      });
    const states = () => [...root.querySelectorAll('section[aria-label="Workflow"] .subagent-status')].map((s) => s.textContent);
    const t = started();
    t.apply(asked(2));
    show(t);
    expect(states()).toEqual(["Waiting for permission"]);

    // The request of the next turn's Workflow is not that of the one its lost turn left behind.
    const lost = started();
    lost.apply(
      ev("event.agent.message", (e) => {
        e.seq = 2;
        e.payload.final = true;
      }),
    );
    lost.apply(call(3, "toolu_02Flow", "Workflow", { script: SCRIPT }));
    lost.apply(asked(4));
    render(null, root);
    show(lost);
    expect(states()).toEqual(["Stopped", "Waiting for permission"]);

    // Two of one batch: the request names its call.
    const both = started();
    both.apply(call(2, "toolu_02Flow", "Workflow", { script: SCRIPT }));
    both.apply(asked(3, "toolu_02Flow"));
    render(null, root);
    show(both);
    expect(states()).toEqual([expect.stringMatching(/^Running/), "Waiting for permission"]);
  });

  it("with no progress known says it is in the background and opens to the script and result", () => {
    const t = started();
    t.apply(launched(2));
    show(t);
    expect(status()).toBe("In background");
    expect(card().querySelector(".subagent-task")!.textContent).toBe("Stop probe");
    expect(card().querySelector(".wf-list")).toBeNull();
    click(".subagent-head");
    expect(card().querySelector(".wf-script")).toBeNull();
    expect(card().querySelector(".tool-row-body")).not.toBeNull();
  });

  it("is titled by its script's description before a result, and failed by an error result", () => {
    const t = started();
    show(t);
    expect(card().querySelector(".subagent-task")!.textContent).toBe("Review the changes");
    const refused = started();
    refused.apply(result(2, "toolu_01Flow", true));
    render(null, root);
    show(refused);
    expect(card().classList.contains("subagent-failed")).toBe(true);
  });

  it("its notification is a line, not a subagent's end, when the call is not loaded", () => {
    const t = new Timeline();
    t.apply(
      ev("event.system.workflow_notification", (e) => {
        e.payload.status = "completed";
        e.payload.usage = { total_tokens: 1, tool_uses: 1, duration_ms: 1 };
      }),
    );
    expect(buildFeed(t.items(), t, "separate").map((b) => b.kind)).toEqual(["task"]);
  });
});
