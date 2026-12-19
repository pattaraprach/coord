import { createContext, useContext, useEffect, useRef, useState } from "react";
import { api, authHeaders } from "@/components/Owner";
import type { Navigate } from "@/components/Briefing";
import { MANUAL_CHOICE_KEY, isManualChoiceKey } from "@/lib/domain-constants";
import type { Item } from "@/lib/inventory";

export type Card = { key: string; benefit: string; cost: string };
export type Question = {
  ref: string;
  revision: string;
  updated: string;
  title: string;
  body: string;
  kind: "q" | "look" | "later";
  choices: [string, string][];
  external?: { keys: string[]; url: string | null; report?: string };
  rec: string;
  why: string;
  refs: string[];
  prs?: string;
  owner_coordinator?: string | null;
  owner_coordinator_session?: string | null;
  images: { id: string | null; caption: string; remote?: boolean }[];
  comparison?: { cards: Card[]; source: "Asker" };
  explainer?: unknown;
};
export type Tracked = {
  batch: string;
  ref: string;
  question: Question;
  stage: string;
  receiptOnly?: boolean;
  reviewOutcome?: { reference: string; head: string; pr: string; at: number };
  choice: string;
  note: string;
  flag: string | null;
  history: { at: number; stage: string; detail: string }[];
  notices: { token: string; state: string; at: number }[];
};
type Data = {
  target: string;
  checked: number;
  error: string;
  warning?: string;
  approvals?: { ref: string; pr: string; head: string; url: string }[];
  questions: Question[];
  history: Tracked[];
};
export type Draft = {
  key: string;
  note: string;
  revision: string;
  updated: string;
  saved: boolean;
  target: string;
};
export type Catalog = { items: Item[]; references: Record<string, string[]> };
export { MANUAL_CHOICE_KEY };
export const isManualChoice = isManualChoiceKey;
export const options = (q: Question): [string, string][] =>
  q.kind === "look"
    ? [
        ["ok", "Looks good"],
        ["change", "Request changes"],
      ]
    : q.choices;
export const meaning = (q: Question, key: string) =>
  isManualChoice(key) ? "Manual reply" : (options(q).find(([k]) => k === key)?.[1] ?? key);
const empty: Data = { target: "", checked: 0, error: "", questions: [], history: [] };
const read = (key: string): Record<string, Draft> => {
  try {
    return JSON.parse(sessionStorage.getItem(key) ?? "{}");
  } catch {
    return {};
  }
};
export function parseSseEventName(frame: string): string | null {
  let name: string | null = null;
  for (const line of frame.split(/\r?\n/)) {
    if (line.startsWith("event:")) {
      name = line.slice(6).trim();
    }
  }
  return name;
}

export function useAnswers(token: string, go: Navigate, onBoardEvent?: () => void) {
  const storage = "coord.unsent.2/" + location.pathname;
  const [data, setData] = useState(empty),
    [drafts, setDrafts] = useState(() => read(storage));
  const [busy, lock] = useState(false),
    [error, warn] = useState(""),
    [offline, failed] = useState(false);
  const [catalog, files] = useState<Catalog>();
  const serial = useRef(0);
  const sending = useRef(false);
  const onBoardEventRef = useRef(onBoardEvent);
  onBoardEventRef.current = onBoardEvent;
  const [selected, select] = useState("");
  const [showReview, review] = useState(false);
  const [list, toggle] = useState(false);
  const [saved, persisted] = useState(true);
  useEffect(() => {
    if (!token) return;
    try {
      sessionStorage.setItem(storage, JSON.stringify(drafts));
      persisted(true);
    } catch {
      persisted(false);
    }
  }, [storage, token, drafts]);
  useEffect(() => {
    if (!token) return;
    let active = true;
    async function load() {
      if (sending.current) return;
      const n = ++serial.current;
      try {
        const d = await api<Data>(token, "questions");
        if (active && serial.current === n && d) {
          setData(d);
          failed(false);
        }
      } catch {
        if (active && serial.current === n) failed(true);
      }
    }
    const inventory = () =>
      void api<Catalog | null>(token, "files")
        .then((v) => {
          if (active && v) files(v);
        })
        .catch(() => {
          if (active) files(undefined);
        });
    const controller = new AbortController();
    let retry: number | undefined;
    let boardTimer: number | undefined;
    const scheduleBoardEvent = () => {
      if (!onBoardEventRef.current || boardTimer !== undefined) return;
      boardTimer = window.setTimeout(() => {
        boardTimer = undefined;
        if (active && !document.hidden) onBoardEventRef.current?.();
      }, 150);
    };
    async function listen() {
      try {
        const response = await fetch("./api/question-events", {
          headers: authHeaders(token),
          signal: controller.signal,
          cache: "no-store",
          redirect: "error",
        });
        if (!response.ok || !response.body) return;
        const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
        let buffer = "";
        while (active) {
          const { done, value } = await reader.read();
          if (done) break;
          const frames = (buffer + value).split(/\r?\n\r?\n/);
          buffer = frames.pop() ?? "";
          let refreshQuestions = false;
          let refreshBoard = false;
          for (const frame of frames) {
            const eventName = parseSseEventName(frame);
            if (eventName === "refresh") refreshQuestions = true;
            else if (eventName === "board") refreshBoard = true;
          }
          if (refreshBoard && active && !document.hidden) scheduleBoardEvent();
          if (refreshQuestions && active && !document.hidden) await load();
        }
      } catch {
        if (active && !document.hidden) await load();
      } finally {
        if (active) retry = window.setTimeout(listen, 10000);
      }
    }
    const visible = () => { if (!document.hidden) void load(); };
    document.addEventListener("visibilitychange", visible);
    void load();
    void listen();
    inventory();
    const timer = setInterval(() => void load(), 10000),
      index = setInterval(inventory, 120000);
    return () => {
      active = false;
      controller.abort();
      window.clearTimeout(retry);
      window.clearTimeout(boardTimer);
      document.removeEventListener("visibilitychange", visible);
      clearInterval(timer);
      clearInterval(index);
    };
  }, [token]);
  const { questions, history, target } = data;
  const get = (q: Question): Draft =>
    drafts[q.ref] ?? { key: "", note: "", saved: false, revision: q.revision, updated: q.updated, target };
  const valid = (q: Question) => {
    const d = get(q);
    return d.revision === q.revision && d.updated === q.updated && d.target === target;
  };
  const queue = questions.filter((q) => {
    const d = get(q);
    if (!valid(q) || d.saved) return false;
    if (isManualChoice(d.key)) return d.note.trim().length > 0;
    return (
      !q.external?.keys.includes(d.key) &&
      options(q).some(([k]) => k === d.key) &&
      !(
        q.kind === "look" &&
        ((d.key === "change" && !d.note.trim()) || (d.key === "ok" && q.images.some((i) => !i.id)))
      )
    );
  });
  const stale = Object.keys(drafts).filter(
    (ref) =>
      !questions.some((q) => q.ref === ref && valid(q)) &&
      !history.some(
        (h) => h.ref === ref && h.question.revision === drafts[ref].revision && h.stage !== "conflict",
      ),
  );
  function edit(q: Question, d: Partial<Draft>) {
    if (!sending.current) setDrafts((prev) => ({ ...prev, [q.ref]: { ...get(q), ...d } }));
  }
  function remove(ref: string) {
    if (!sending.current)
      setDrafts((prev) => {
        const next = { ...prev };
        delete next[ref];
        return next;
      });
  }
  function open(ref: string) {
    select(ref);
    review(false);
    toggle(false);
    go("questions");
  }
  const blocked = busy || offline || !!data.error || !target;
  async function submit(op: "refresh" | "send" | "verify", row?: Tracked) {
    if (sending.current || (op === "send" && (!queue.length || blocked))) return;
    sending.current = true;
    lock(true);
    warn("");
    serial.current++;
    const answers = queue.map((q) => {
      const d = get(q);
      return { ref: q.ref, revision: q.revision, updated: q.updated, key: d.key, note: d.note };
    });
    try {
      const update = await api<Data>(
        token,
        "questions",
        op === "send"
          ? { op, id: crypto.randomUUID(), target, answers }
          : op === "verify"
            ? { op, id: row?.batch, ref: row?.ref }
            : { op },
      );
      setData(update);
      failed(false);
      if (op === "send") {
        setDrafts((prev) => {
          const next = { ...prev };
          for (const q of queue) delete next[q.ref];
          return next;
        });
        open(queue[0].ref);
      }
    } catch {
      warn(
        op === "send"
          ? "Send not confirmed. Refresh and check the timeline before retrying."
          : "Unable to update. Refresh to retry.",
      );
      failed(true);
    } finally {
      sending.current = false;
      lock(false);
    }
  }
  return {
    token,
    go,
    data,
    questions,
    history,
    queue,
    stale,
    drafts,
    get,
    valid,
    edit,
    remove,
    submit,
    busy,
    blocked,
    selected,
    open,
    list,
    toggle,
    showReview,
    review,
    catalog,
    error:
      error ||
      data.error ||
      data.warning ||
      (offline
        ? "Cannot refresh questions. Sending paused."
        : !saved
          ? "Draft storage unavailable. Keep this tab open."
          : ""),
  };
}
export const Answers = createContext<ReturnType<typeof useAnswers> | null>(null);
export function useDesk() {
  const value = useContext(Answers);
  if (!value) throw Error("Private question view unavailable");
  return value;
}
