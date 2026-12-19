import { PinProvider } from "./components/Pins";
import { WorkerStrip } from "@/components/WorkerStrip";
import { DialogClose } from "@/components/ui/dialog";
import { Answers, useAnswers } from "@/questions/state";
import { Questions, Summary } from "@/questions/Questions";
import { Island } from "@/questions/Island";
import { triage } from "@/questions/triage";
import { CircleHelp, Activity, Ellipsis, Clock3 } from "lucide-react";
import { ProjectSwitcher, Fleet } from "./components/ProjectSwitcher";
import { FeatureFiles } from "./components/FeatureFiles";
import { type Feed, type Snapshot, isAutomatedSystemMessage, time, sourceName, words } from "./lib/snapshot";
import { Releases } from "./components/Releases";
import { Operations, handoffAction } from "./components/Operations";
import { Rotation } from "./components/Rotation";
import { Requests } from "./components/Requests";
import { Messages } from "./components/Messages";
import { Dashboard } from "./components/Overview";
import { SummaryPage } from "./components/SummaryPage";
import { Tracker } from "./components/WorkViews";
import { StudiesPage } from "./studies/StudiesPage";
import type { BriefingsDayResponse } from "./lib/summary";
import type { StudiesListResponse } from "./lib/studies";
import { DetailDialog } from "./components/DetailDialog";
import { Suggestions } from "@/components/Suggestions";
import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { OwnerContext, OwnerDialog, PROXY_AUTH_TOKEN, api, editor, type Action, type Editor } from "@/components/Owner";
import { Input } from "@/components/ui/input";
import {
  LayoutDashboard,
  Newspaper,
  ListChecks,
  GitPullRequest,
  BookOpen,
  MessageSquareText,
  Files,
  Images,
  Plus,
  Radio,
  RefreshCw,
} from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { CoordinatorIcon } from "./components/OrcSprite";
import { WorkerIcon } from "@/components/WorkerIcon";
import "@/index.css";
import { Appearance, restoreTheme } from "@/appearance/Appearance";

restoreTheme();

const current = () => Math.floor(Date.now() / 1000);
const stale = (at: number | null, now: number) => at === null || at - now > 30 || now - at > 240;
const SILENT_MIN_GAP_MS = 1200;

function feedStatusLabel(signal: string, liveAction?: string | null): string {
  if (signal === "running") {
    const action = liveAction?.trim();
    return action || "Working";
  }
  if (signal === "idle") return "Idle";
  const text = words(signal);
  return text ? text[0].toUpperCase() + text.slice(1) : text;
}

function Session({ feed, now, main }: { feed: Feed; now: number; main: boolean }) {
  const signal = stale(feed.observed_at, now) ? "stale" : feed.signal;
  const active = signal === "running" || signal === "idle";
  const statusLabel = feedStatusLabel(signal, feed.liveAction);
  return (
    <li className="flex min-w-0 items-center gap-2 border-b py-3">
      {active && main ? (
        <CoordinatorIcon signal={signal} />
      ) : active ? (
        <WorkerIcon state={signal === "running" ? "running" : "held"} label={statusLabel} />
      ) : (
        <span className="grid h-12 w-14 shrink-0 place-items-center text-muted-foreground">
          <Radio size={18} />
        </span>
      )}
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="truncate text-xs font-medium" title={feed.source}>
            {main ? "Coordinator" : sourceName(feed.source)}
          </span>
          <Badge
            size="sm"
            variant={signal === "running" ? "success-light" : signal === "idle" ? "secondary" : "warning-light"}
            className="max-w-full min-w-0"
            title={statusLabel}
          >
            <span className="truncate">{statusLabel}</span>
          </Badge>
        </div>
        <p className="mt-1 text-xs text-muted-foreground tabular">
          {main && <span className="block">{sourceName(feed.source)}</span>}
          {feed.position.toLocaleString()} captured
          {feed.backlog
            ? " · Import incomplete"
            : feed.activity_at && (
                <span className="mt-1 block" title={time(feed.activity_at)}>
                  Active{" "}
                  {new Date(feed.activity_at * 1000).toLocaleTimeString("en-GB", {
                    hour: "2-digit",
                    minute: "2-digit",
                  })}
                </span>
              )}
        </p>
      </div>
    </li>
  );
}

const pages = [
  ["overview", "Overview", LayoutDashboard],
  ["summary", "Summary", Newspaper],
  ["questions", "Questions", CircleHelp],
  ["work", "Work", ListChecks],
  ["releases", "Releases", GitPullRequest],
  ["studies", "Studies", BookOpen],
  ["files", "Files", Images],
  ["requests", "Requests", Files],
  ["messages", "Messages", MessageSquareText],
  ["operations", "Operations", Activity],
] as const;
type Page = (typeof pages)[number][0];
const snapshot: Snapshot | string | null = JSON.parse(document.getElementById("snapshot")!.textContent!);
const online = snapshot === null;
function initialKey() {
  if (!online) return "";
  const key = location.hash.slice(1);
  if (key) history.replaceState(null, "", location.pathname);
  try {
    return key || sessionStorage.getItem("owner") || "";
  } catch {
    return key;
  }
}

const cachePrefix = "coord:board:v1:";
const cachePath = cachePrefix + location.pathname;

function cachedSnapshot(key: string): Snapshot | null {
  if (!key) return null;
  try {
    if (sessionStorage.getItem("owner") !== key) return null;
    const cached: Snapshot | null = JSON.parse(sessionStorage.getItem(cachePath) ?? "null");
    if (!cached) return null;
    const lists = [cached.feeds, cached.messages, cached.requests, cached.work, cached.relays, cached.suggestions, cached.links];
    return lists.every(Array.isArray) ? cached : null;
  } catch {
    return null;
  }
}

function remember(owner: string, data: Snapshot | null) {
  try {
    if (!data || sessionStorage.getItem("owner") !== owner) {
      for (const path of Object.keys(sessionStorage)) {
        if (path.startsWith(cachePrefix)) sessionStorage.removeItem(path);
      }
    }
    if (!data) {
      sessionStorage.removeItem("owner");
      return;
    }
    sessionStorage.setItem("owner", owner);
    sessionStorage.removeItem(cachePath);
    sessionStorage.setItem(cachePath, JSON.stringify(data));
  } catch {}
}

function Board() {
  const [key, setKey] = useState(initialKey);
  const [data, setData] = useState(() => (typeof snapshot === "string" ? null : snapshot ?? cachedSnapshot(key)));
  const [loading, setLoading] = useState(online);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 4500);
    return () => window.clearTimeout(timer);
  }, [notice]);
  const [edit, setEdit] = useState<Editor>();
  const editRef = useRef<Editor | undefined>(edit);
  editRef.current = edit;
  const keyRef = useRef(key);
  keyRef.current = key;
  const [now, setNow] = useState(current);
  const [unreadSummary, setUnreadSummary] = useState(0);
  const [readyStudies, setReadyStudies] = useState(0);
  const [studyReaderMode, setStudyReaderMode] = useState(false);
  const [briefingsDay, setBriefingsDay] = useState<BriefingsDayResponse | null>(null);
  const [view, setView] = useState<{ page: Page; filter: string; nav: number }>({
    page: "overview",
    filter: "",
    nav: 0,
  });
  const go = (page: Page, filter = "") => {
    if (page !== "studies") setStudyReaderMode(false);
    setView((prev) => ({ page, filter, nav: prev.nav + 1 }));
    window.scrollTo(0, 0);
  };
  const latest = useRef(0);
  const latestManual = useRef(0);
  const manualInFlight = useRef(false);
  const silentInFlight = useRef(false);
  const lastSilentAt = useRef(0);
  const silentTimer = useRef<number | undefined>(undefined);
  const loadRef = useRef<(token: string, silentOnUnauthorized?: boolean, silent?: boolean) => Promise<void>>(
    async () => {},
  );
  const load = async (token: string, silentOnUnauthorized = false, silent = false) => {
    if (silent) {
      if (!token || document.hidden || editRef.current || document.querySelector('[role="dialog"]')) return;
      const nowMs = Date.now();
      const elapsed = nowMs - lastSilentAt.current;
      if (manualInFlight.current || silentInFlight.current || elapsed < SILENT_MIN_GAP_MS) {
        if (silentTimer.current === undefined) {
          const delay = Math.max(200, SILENT_MIN_GAP_MS - elapsed);
          silentTimer.current = window.setTimeout(() => {
            silentTimer.current = undefined;
            const currentKey = keyRef.current;
            if (currentKey) void loadRef.current(currentKey, false, true);
          }, delay);
        }
        return;
      }
      lastSilentAt.current = nowMs;
      silentInFlight.current = true;
    } else {
      if (silentTimer.current !== undefined) {
        window.clearTimeout(silentTimer.current);
        silentTimer.current = undefined;
      }
      manualInFlight.current = true;
      setLoading(true);
    }
    const request = ++latest.current;
    if (!silent) latestManual.current = request;
    try {
      const fresh = await api<Snapshot>(token, "board");
      if (request !== latest.current) return;
      if (silent && (document.hidden || editRef.current || document.querySelector('[role="dialog"]'))) return;
      const route = location.pathname.match(/^\/p\/([a-z][a-z0-9-]*)\/$/);
      if (route && fresh.workspace?.current !== route[1]) throw new Error("Project mismatch. Reopen the workspace.");
      remember(token, fresh);
      if (token !== keyRef.current) setKey(token);
      setNow(current());
      setData(fresh);
      setError("");
      if (!silent) {
        void api<BriefingsDayResponse>(token, "briefings")
          .then((res) => {
            if (request === latestManual.current) {
              setUnreadSummary(res.unread_today);
              setBriefingsDay(res);
            }
          })
          .catch(() => {});
        void api<StudiesListResponse>(token, "studies")
          .then((res) => {
            if (request === latestManual.current) {
              setReadyStudies(res.counts?.ready_for_review ?? 0);
            }
          })
          .catch(() => {});
      }
    } catch (e) {
      if (request !== latest.current) return;
      if (e instanceof Error && e.message === "Owner key required") {
        remember("", null);
        setKey("");
        setData(null);
        if (silentOnUnauthorized) {
          setError("");
          return;
        }
      }
      if (!silent) setError(e instanceof Error ? e.message : "Refresh failed.");
    } finally {
      if (silent) {
        silentInFlight.current = false;
      } else if (request === latestManual.current) {
        manualInFlight.current = false;
        setLoading(false);
      }
    }
  };
  loadRef.current = load;
  useEffect(() => {
    return () => {
      if (silentTimer.current !== undefined) {
        window.clearTimeout(silentTimer.current);
        silentTimer.current = undefined;
      }
    };
  }, []);
  const onBoardEvent = useCallback(() => {
    const currentKey = keyRef.current;
    if (currentKey) void loadRef.current(currentKey, false, true);
  }, []);
  const enabled = !!key && !!data?.questionsEnabled;
  const desk = useAnswers(enabled ? key : "", go, onBoardEvent);
  const queued = enabled && desk.queue.length > 0;
  const probedProxy = useRef(false);
  useEffect(() => {
    if (key && !latest.current) {
      void load(key);
    } else if (online && !key && !probedProxy.current) {
      probedProxy.current = true;
      void load(PROXY_AUTH_TOKEN, true);
    }
  }, [key]);
  const staticOverview = !online && view.page === "overview";
  useEffect(() => {
    const tick = window.setInterval(() => setNow(current()), 5000);
    const refreshVisible = () => {
      if (document.hidden || edit || document.querySelector('[role="dialog"]')) return;
      if (key) {
        void load(key);
        return;
      }
      if (
        staticOverview &&
        !window.scrollY &&
        !document.querySelector("input:focus, button:focus, a:focus") &&
        !document.querySelector("select")?.selectedIndex &&
        window.getSelection()?.isCollapsed !== false
      )
        location.reload();
    };
    const refresh = window.setInterval(refreshVisible, 60000);
    if (key) {
      document.addEventListener("visibilitychange", refreshVisible);
      window.addEventListener("online", refreshVisible);
    }
    return () => {
      window.clearInterval(tick);
      window.clearInterval(refresh);
      document.removeEventListener("visibilitychange", refreshVisible);
      window.removeEventListener("online", refreshVisible);
    };
  }, [key, edit, staticOverview]);
  const workspace = data?.workspace;
  const project = workspace?.projects.find((item) => item.id === workspace.current);
  useEffect(() => {
    if (project) document.title = project.name + " · Coord";
  }, [project]);
  if (typeof snapshot === "string") return <p>Build a private snapshot with scripts/watch and the --board option.</p>;
  if (!data && loading)
    return (
      <main className="grid min-h-[60vh] place-items-center">
        <p role="status" className="flex items-center gap-3 text-sm font-medium text-muted-foreground">
          <RefreshCw className="size-4 animate-spin" /> Loading workspace…
        </p>
      </main>
    );
  if (!data)
    return (
      <main className="mx-auto mt-[20vh] max-w-sm space-y-5 p-5">
        <h1 className="text-2xl font-semibold">Coord</h1>
        {error && <p role="alert">{error}</p>}
        {(error || !probedProxy.current) && (
          <Button onClick={() => void load(key || PROXY_AUTH_TOKEN, !key)}>Reload workspace</Button>
        )}
        {!key && (
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault();
              void load(String(new FormData(e.currentTarget).get("key")).trim());
            }}
          >
            <p className="text-sm text-muted-foreground">
              On your Mac, open <strong>Coord.command</strong> on the Desktop to sign in automatically.
              New tabs need a key to access private work and send decisions.
            </p>
            <label>
              Owner key
              <Input name="key" type="password" autoComplete="current-password" required />
            </label>
            <Button type="submit">Open workspace</Button>
          </form>
        )}
      </main>
    );
  const open = async (action: Action) => {
    try {
      setEdit(await editor(key, action));
      setError("");
      setNotice("");
    } catch {
      setError("Cannot open this record. Reload to check the connection.");
    }
  };
  const save = async (body: object) => {
    if (!edit) return;
    const result = await api<{ receipt?: number }>(key, edit.action.kind, body);
    setEdit(undefined);
    setNotice("Saved. " + (edit.action.kind === "capture" ? "Review the new message." : "No worker was launched."));
    if (edit.action.kind === "capture") go("messages");
    if (edit.action.kind === "resolve" || edit.action.kind === "link") go("requests");
    await load(key);
    if (edit.action.kind === "capture" && result.receipt) await open({ kind: "resolve", id: result.receipt });
  };
  const { page, filter, nav } = view;
  const { briefing, feeds, requests, messages, suggestions, links, work, relays } = data;
  const seen = new Set([...relays, ...suggestions.flatMap((t) => t.evidence.map((e) => e.receipt))]);
  const intake = data.operations?.intake;
  const pending =
    intake?.unresolved ??
    messages.filter((m) => !seen.has(m.id) && !isAutomatedSystemMessage(m.text)).length;
  const handoff = handoffAction(data.operations?.handoff?.state, data.rotation) || data.operations?.continuity?.problem;
  const trial = enabled && (page === "overview" || page === "questions") && data.questionsUntil &&
    data.questionsUntil <= (now + 3 * 3600) * 1000 ? data.questionsUntil : null;
  const counts = {
    overview: 0,
    summary: unreadSummary,
    questions: triage(desk.questions, desk.history).decide.length,
    files: 0,
    work: briefing?.latest?.nextSteps.length,
    releases: briefing?.tasks.flatMap((t) => t.prs).filter((pr) => pr.rawState === "open").length,
    studies: readyStudies,
    requests: (intake?.topics?.length ?? 0) + requests.filter((r) => !["fulfilled", "cancelled"].includes(r.status)).length,
    messages: pending,
    operations: handoff ? 1 : 0,
  };
  const overdue = work.filter((w) => w.due).length;
  const navigation = pages.filter(([id]) => id !== "questions" || enabled);
  const monitor = data.monitor;
  const watching = monitor?.watching ?? feeds.map((f) => f.source);
  const configured = feeds.find((feed) => feed.source === monitor?.coordinator);
  const live = (feed: Feed) => !stale(feed.observed_at, now) && (feed.signal === "running" || feed.signal === "idle");
  const coordinator = configured && live(configured)
    ? configured
    : feeds.find((feed) => watching.includes(feed.source) && live(feed)) ?? feeds.find(live) ?? configured;
  const coordinatorSignal = coordinator && (stale(coordinator.observed_at, now) ? "stale" : coordinator.signal);
  const coordinatorStatus = coordinatorSignal ? feedStatusLabel(coordinatorSignal, coordinator?.liveAction) : "";
  const previous = feeds.filter((f) => !watching.includes(f.source));
  const sessions = (
    <>
      <ul aria-label="Sessions">
        {watching.map((source) => {
          const feed = feeds.find((f) => f.source === source);
          return feed ? (
            <Session key={source} feed={feed} now={now} main={feed === coordinator && !data.rotation?.active} />
          ) : (
            <li key={source} className="py-2 text-xs text-attention-ink">
              {sourceName(source)} · Awaiting first check
            </li>
          );
        })}
      </ul>
      {!!previous.length && (
        <DetailDialog
          title="Earlier sessions"
          trigger={
            <button className="mt-2 text-xs text-muted-foreground hover:underline">
              Earlier sessions · {previous.length}
            </button>
          }
        >
          {previous.map((f) => (
            <p key={f.source} className="mt-2">
              {sourceName(f.source)} · {f.position} saved
            </p>
          ))}
        </DetailDialog>
      )}
    </>
  );
  return (
    <PinProvider key={workspace?.current ?? "local"} project={workspace?.current ?? "local"} defaults={briefing?.releasePlan?.pins}>
    <Answers.Provider value={enabled?desk:null}>
    <OwnerContext.Provider value={key ? { open, files: (id) => go("files", id), message: (id) => go("messages", "#" + id) } : null}>
      <div className={"coord-shell min-h-dvh md:grid md:grid-cols-[200px_minmax(0,1fr)]" + (page === "studies" && studyReaderMode ? " study-reader-mode" : "")}>
        <aside className="coord-sidebar border-b bg-sidebar md:sticky md:top-0 md:flex md:h-dvh md:flex-col md:overflow-auto md:border-r md:border-b-0">
          <div className="flex h-14 items-center justify-between px-5 md:h-16">
            <div className="wordmark flex items-center gap-2.5 text-lg font-semibold tracking-tight">
              <svg width="28" height="24" viewBox="0 0 28 24" fill="none" strokeWidth="2.4" aria-hidden>
                <circle cx="10" cy="12" r="8" stroke="currentColor" />
                <circle cx="18" cy="12" r="8" stroke="var(--brand)" />
              </svg>
              <span className={queued ? "max-[480px]:invisible" : undefined}>Coord</span>
            </div>
            {key && (
              <Button
                aria-label={project ? "Capture a message in " + project.name : "Capture a message"}
                className="size-11 md:size-8"
                variant="outline"
                size="icon-sm"
                onClick={() => void open({ kind: "capture" })}
              >
                <Plus />
              </Button>
            )}
          </div>
          {workspace && <ProjectSwitcher workspace={workspace} interactive={!!key && !edit} />}
          <nav
            aria-label="Workspace"
            className="coord-nav fixed inset-x-0 bottom-0 z-20 flex border-t bg-background px-2 pt-1 pb-[max(0.25rem,env(safe-area-inset-bottom))] md:static md:mt-3 md:flex-col md:gap-1 md:border-0 md:bg-transparent md:px-3 md:pb-2"
          >
            {navigation.map(([id, label, Icon], index) => (
              <button
                key={id}
                aria-current={page === id ? "page" : undefined}
                className={ (index >= 4 ? "hidden md:flex " : "flex ") + "relative min-w-0 flex-1 cursor-pointer flex-col items-center justify-center gap-1 rounded-lg px-1 py-2 text-[10px] sm:text-xs font-medium text-muted-foreground transition-colors hover:bg-muted aria-[current=page]:bg-accent aria-[current=page]:text-foreground md:flex-row md:justify-start md:gap-3 md:px-3 md:text-[13px]"}
                onClick={() => go(id)}
              >
                <Icon className="size-[17px]" strokeWidth={1.75} />
                {label}
                {!!counts[id] && (
                  <span className="absolute right-0 top-0 rounded bg-background px-1 text-[10px] font-medium text-foreground tabular md:static md:ml-auto md:bg-transparent md:text-xs md:font-normal md:text-muted-foreground">
                    {Number(counts[id]) > 999 ? "999+" : counts[id]}
                  </span>
                )}
              </button>
            ))}
            <DetailDialog
              title="More"
              trigger={<button aria-current={navigation.slice(4).some(([id]) => id === page) ? "page" : undefined}
                className="flex flex-1 flex-col items-center justify-center gap-1 rounded-lg text-[10px] font-medium md:hidden">
                <Ellipsis size={18} />More
              </button>}
            >
              {navigation.slice(4).map(([id, label, Icon]) => (
                <DialogClose key={id} onClick={() => go(id)} className="flex w-full items-center gap-3 border-b py-4 text-left">
                  <Icon size={18}/>{label}<span className="ml-auto tabular">{counts[id] || ""}</span>
                </DialogClose>
              ))}
            </DetailDialog>
          </nav>
          <div className="mt-auto hidden px-4 pb-5 md:block">
            {page !== "operations" && coordinatorSignal && (
              <button
                onClick={() => go("operations")}
                className="flex w-full min-w-0 items-center gap-2 border-b py-3 text-left"
                title={`Coordinator · ${coordinatorStatus}`}
              >
                {coordinatorSignal === "running" || coordinatorSignal === "idle"
                  ? <CoordinatorIcon signal={coordinatorSignal} />
                  : <Radio size={18} className="shrink-0" />}
                <span className="min-w-0 flex-1 text-xs font-medium">
                  Coordinator
                  <span className="block truncate text-muted-foreground" title={coordinatorStatus}>
                    {coordinatorStatus}
                  </span>
                </span>
              </button>
            )}
            <p className="mt-4 text-xs text-muted-foreground">{key ? "Private workspace" : "Read-only snapshot"}</p>
          </div>
        </aside>
        <main className="min-w-0 pb-16 md:pb-0">
          <header className="coord-top flex min-h-14 flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b px-4 py-2 text-xs text-muted-foreground md:px-6">
            <span className="text-sm font-semibold text-foreground">{pages.find(([id]) => id === page)?.[1]}</span>
            <div className={"order-last flex min-w-0 basis-full flex-wrap items-center gap-x-4 gap-y-1 empty:hidden xl:order-none xl:basis-auto xl:ml-2" + (queued ? " xl:max-w-[calc(50%-18rem)]" : "")}>
              {enabled && page === "overview" && <Summary />}
              {page === "overview" && handoff && (
                <button className="flex items-center gap-1 text-left text-exception-ink hover:underline" onClick={() => go("operations")}>
                  <Activity className="size-3.5 shrink-0" />{handoff}
                </button>
              )}
            </div>
            <div className="ml-auto flex items-center gap-2">
              {trial && (
                <DetailDialog title="Mac decision sync" trigger={
                  <button className="flex items-center gap-1 text-attention-ink hover:underline">
                    <Clock3 className="size-3.5" />
                    {trial <= now * 1000 ? "Sync paused" : "Sync until " + new Date(trial).toLocaleTimeString("en-GB", { timeZone:"Asia/Bangkok", hour:"2-digit", minute:"2-digit" })}
                  </button>
                }>
                  <p>Decision sync, sending and reminders {trial <= now * 1000 ? "paused" : "pause"} at {time(trial / 1000)} for this Mac trial.</p>
                </DetailDialog>
              )}
              {stale(data.checked_at, now) && (
                <Badge size="sm" variant="warning-light">
                  Stale
                </Badge>
              )}
              <span className={queued ? "sr-only" : "tabular max-xl:sr-only"}>{data.checked_at ? "Checked " + time(data.checked_at) : "No checks yet"}</span>
              <Button
                size="icon-sm"
                variant="ghost"
                aria-label="Refresh board"
                aria-busy={loading}
                disabled={loading}
                onClick={() => (key ? void load(key) : location.reload())}
              >
                <RefreshCw className={loading ? "animate-spin" : undefined} />
              </Button>
              <Appearance />
            </div>
          </header>
          {enabled&&<Island/>}
          <div className={"coord-page " + page}>
            {monitor?.missing && (
              <p role="alert" className="text-exception-ink">
                Coordinator ID unavailable. Conversation capture is paused for this source. Check the handoff file.
              </p>
            )}
            {error && (
              <p role="alert" className="text-exception-ink">
                {error}
              </p>
            )}
            {notice && (
              <p role="status" className="text-progress-ink">
                {notice}
              </p>
            )}
            {enabled&&page==="questions"&&<Questions/>}
            {page === "overview" && (
              <>
                <Dashboard data={data} now={now} go={go} briefingsDay={briefingsDay} />
                <WorkerStrip data={data} now={now} />
                {!briefing && <Button variant="outline" onClick={() => go("requests")}>Requests · {counts.requests} open</Button>}
              </>
            )}
            {page === "summary" && (
              <SummaryPage
                key={workspace?.current ?? "local"}
                token={key}
                projectName={project?.name}
                questionsEnabled={enabled}
                go={go}
                onUnreadChange={setUnreadSummary}
              />
            )}
            {page === "operations" && (
              <>
                <div className="flex flex-wrap gap-2 empty:hidden">
                  {!!overdue && <Button variant="outline" onClick={() => go("requests")}>{overdue} checks due</Button>}
                  {!!links.length && <Button variant="outline" onClick={() => go("requests", "follow")}>{links.length} possible follow-ups</Button>}
                  {!!briefing?.latest?.unmatched && <Button variant="outline" onClick={() => go("requests", "unmatched")}>{briefing.latest.unmatched} unmatched requests</Button>}
                  {!!pending && <Button variant="outline" onClick={() => go("messages", "unlinked")}>{pending} messages to sort</Button>}
                </div>
                {(workspace || !!data.dispatch?.hosts.length || !!data.operations?.workers?.length) && <Fleet dispatch={data.dispatch} workers={data.operations?.workers} now={now} />}
                {data.operations && (
                  <Operations data={data.operations} rotation={data.rotation} go={go} />
                )}
                {data.rotation && (
                  <Rotation
                    rotation={data.rotation}
                    operations={data.operations}
                    onRotate={
                      key
                        ? async (generation, policy, automatic) => {
                            if (automatic !== undefined) await api(key, "automatic", { generation, policy, enabled:automatic });
                            else if (policy) await api(key, "replace", { generation, policy });
                            else await api(key, "rotate", { generation });
                            await load(key);
                          }
                        : undefined
                    }
                  />
                )}
                <section><h2>Sessions</h2>{sessions}</section>
              </>
            )}
            {page === "releases" && (
              <Releases initial={filter} data={briefing} journey={data.ciJourney} token={key} go={go} />
            )}
            {page === "studies" && (
              <StudiesPage
                key={workspace?.current ?? "local"}
                token={key}
                initialFilter={filter}
                nav={nav}
                catalog={desk.catalog}
                go={go}
                readerMode={studyReaderMode}
                onReaderModeChange={setStudyReaderMode}
                onReadyCountChange={setReadyStudies}
              />
            )}
            {page === "work" &&
              (briefing ? (
                <Tracker key={`${page}:${filter}:${nav}`} data={briefing} initial={filter} />
              ) : (
                <p>Connect a workboard to see tasks and release evidence.</p>
              ))}
            {page === "files" && <FeatureFiles key={filter} token={key} filter={filter} tasks={briefing?.tasks} />}
            {page === "requests" && (
              <>
                {(requests.length > 0 || !suggestions.length) && <Requests {...data} />}
                {data.history.some((h) => h.reason) && (
                  <DetailDialog
                    title="Messages reviewed as no work"
                    trigger={<Button variant="outline">Messages reviewed as no work</Button>}
                  >
                    {data.history
                      .filter((h) => h.reason)
                      .map((h, i) => (
                        <p key={i} className="my-3 [overflow-wrap:anywhere]">
                          #{h.receipt} · {h.quote} · {h.reason}
                        </p>
                      ))}
                  </DetailDialog>
                )}
                <Suggestions
                  key={filter}
                  initial={filter}
                  links={links}
                  tasks={briefing?.tasks ?? []}
                  tracking={intake?.topics}
                  items={suggestions}
                  messages={messages}
                />
              </>
            )}
            {page === "messages" && <Messages key={filter} {...data} initial={filter} />}
          </div>
        </main>
      </div>
      {edit && (
        <OwnerDialog
          project={project?.name}
          edit={edit}
          requests={requests}
          save={save}
          close={() => setEdit(undefined)}
        />
      )}
    </OwnerContext.Provider>
    </Answers.Provider>
    </PinProvider>
  );
}
createRoot(document.getElementById("root")!).render(<Board />);
