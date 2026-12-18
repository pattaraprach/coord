import { expandRefs, selectFiles, types, type Group, type Item } from "@/lib/inventory";
import { time, type Task } from "./Briefing";
import { DetailDialog } from "./DetailDialog";
import { useEffect, useRef, useState } from "react";
import { BadgeCheck, FileCode, Image, X, RefreshCw, Search, FolderOpen } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { api, authHeaders } from "./Owner";

type Catalog = {
  references: Record<string, string[]>;
  items: Item[];
  warnings: string[];
  roots: Record<string, string>;
};
const label = (item: Item) => item.caption || item.path.split("/").at(-1) || item.title;
function locationOf(item: Item, roots: Catalog["roots"]) {
  const [prefix, ...rest] = item.path.split("/");
  return [roots[prefix] ?? prefix, ...rest].join("/");
}

function usePreview(file: Item, token: string, enabled: boolean) {
  const [url, setUrl] = useState<string>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
    setUrl(undefined);
    if (!enabled || file.missing) return;
    const controller = new AbortController();
    let src: string | undefined;
    async function load() {
      const res = await fetch("./api/files/" + file.id, {
        headers: authHeaders(token),
        signal: controller.signal,
        cache: "no-store",
        redirect: "error",
      });
      if (!res.ok) throw Error("Unavailable");
      let blob = await res.blob();
      if (file.kind === "html") {
        const policy = `<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; form-action 'none'; base-uri 'none'">`;
        blob = new Blob([policy, blob], { type: "text/html" });
      }
      if (controller.signal.aborted) return;
      src = URL.createObjectURL(blob);
      setUrl(src);
    }
    void load().catch(() => {
      if (!controller.signal.aborted) setFailed(true);
    });
    return () => {
      controller.abort();
      if (src) URL.revokeObjectURL(src);
    };
  }, [file.id, file.kind, file.missing, token, enabled]);
  return { url, failed, setFailed };
}

export function Preview({ file, token, path }: { file: Item; token: string; path: string }) {
  const { url, failed, setFailed } = usePreview(file, token, true);
  return (
    <>
      <p className="mt-1 select-all text-xs text-muted-foreground">{path}</p>
      {file.kind === "html" && (
        <p className="mt-1 text-xs text-muted-foreground">
          Static preview · Scripts and external resources are disabled.
        </p>
      )}
      <div className="max-h-[75dvh] overflow-auto bg-muted">
        {failed ? (
          <p role="alert" className="p-6">
            File changed or unavailable. Refresh the list and try again.
          </p>
        ) : !url ? (
          <p className="p-6">Loading…</p>
        ) : file.kind === "html" ? (
          <iframe
            title={label(file)}
            src={url}
            sandbox=""
            referrerPolicy="no-referrer"
            className="h-[75dvh] w-full bg-white"
          />
        ) : (
          <img src={url} alt={label(file)} onError={() => setFailed(true)} className="mx-auto max-w-full" />
        )}
      </div>
    </>
  );
}

export function Cover({ file, token }: { file: Item; token: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [visible, setVisible] = useState(false);
  const [broken, setBroken] = useState(false);
  useEffect(() => {
    const node = ref.current;
    if (!node || file.kind !== "image" || file.missing) return;
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting), { rootMargin: "120px" });
    observer.observe(node);
    return () => observer.disconnect();
  }, [file.kind, file.missing]);
  const { url, failed } = usePreview(file, token, visible && file.kind === "image");
  const Icon = file.missing ? FolderOpen : file.kind === "html" ? FileCode : Image;
  return (
    <span
      ref={ref}
      className="relative flex aspect-[16/9] w-full items-center justify-center overflow-hidden rounded-lg border bg-muted/60 text-muted-foreground"
    >
      {url && !broken ? (
        <img src={url} alt="" onError={() => setBroken(true)} className="size-full object-cover object-top" />
      ) : (
        <span className="flex max-w-[90%] flex-col items-center gap-2 text-xs">
          <Icon className="size-6" />
          <span className="max-w-full truncate">
            {file.missing
              ? "Missing file"
              : failed || broken
                ? "Preview unavailable"
                : file.kind === "html"
                  ? label(file)
                  : "Image"}
          </span>
        </span>
      )}
    </span>
  );
}

function GalleryGroup({
  group,
  token,
  roots,
}: {
  group: Group & { refs: string[]; updated: number };
  token: string;
  roots: Catalog["roots"];
}) {
  const { files, title, refs, task } = group;
  const cover =
    files.find((f) => f.kind === "image" && !f.missing && !/mobile|phone/i.test(f.title)) ??
    files.find((f) => f.kind === "image" && !f.missing) ??
    files.find((f) => !f.missing) ??
    files[0];
  const approved = files.filter((f) => f.approved).length;
  const latest = group.updated;
  const ids = task ? [task.id, ...refs.filter((r) => r !== task.id)] : refs;
  return (
    <DetailDialog
      title={title}
      className="sm:max-w-4xl"
      trigger={
        <button
          type="button"
          className="flex min-w-0 cursor-pointer flex-col gap-2 rounded-lg text-left hover:text-blocked-ink focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Cover key={cover.id} file={cover} token={token} />
          <span className="flex w-full items-center gap-2 text-xs text-muted-foreground">
            <span className="truncate">
              {ids.slice(0, 2).join(" · ") || (cover.kind === "html" ? "HTML" : "Images")}
            </span>
            <span className="ml-auto shrink-0">
              {files.length} {files.length === 1 ? "file" : "files"}
            </span>
          </span>
          <span className="line-clamp-2 w-full text-sm font-medium leading-5 [overflow-wrap:anywhere]" title={title}>
            {title}
          </span>
          <span className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            {approved > 0 && (
              <span className="inline-flex items-center gap-1 text-progress-ink">
                <BadgeCheck className="size-3.5" />
                {approved} approved
              </span>
            )}
            {latest > 0 && time(latest)}
          </span>
        </button>
      }
    >
      <div className="grid grid-cols-1 gap-x-4 gap-y-6 pb-2 sm:grid-cols-2">
        {files.map((f) => (
          <DetailDialog
            key={f.id}
            title={label(f) + (f.approved ? " · Approved" : "")}
            className="sm:max-w-[min(94vw,1500px)]"
            disabled={f.missing}
            trigger={
              <button
                type="button"
                disabled={f.missing}
                className="flex min-w-0 cursor-pointer flex-col gap-1.5 text-left text-sm hover:underline disabled:cursor-default"
              >
                <Cover file={f} token={token} />
                <span className="font-medium [overflow-wrap:anywhere]">{label(f)}</span>
                <span className="text-xs text-muted-foreground">
                  {f.kind === "html" ? "HTML" : "Image"} · {f.missing ? "Missing" : time(f.updated)}{" "}
                  {f.approved && <span className="text-progress-ink"> · Approved</span>}
                </span>
                {f.answer && <span className="text-xs">Recorded answer · {f.answer}</span>}
                <span className="truncate w-full text-xs text-muted-foreground" title={locationOf(f, roots)}>
                  {f.path}
                </span>
              </button>
            }
          >
            <Preview file={f} token={token} path={locationOf(f, roots)} />
          </DetailDialog>
        ))}
      </div>
    </DetailDialog>
  );
}

export function FeatureFiles({ token, filter, tasks = [] }: { token: string; filter: string; tasks?: Task[] }) {
  const [catalog, setCatalog] = useState<Catalog | null>();
  const [error, setError] = useState(false);
  const [version, setVersion] = useState(0);
  const [term, setTerm] = useState("");
  const [scope, setScope] = useState(filter);
  const [type, setType] = useState<keyof typeof types>("Available");
  const [limit, setLimit] = useState(20);
  useEffect(() => {
    if (!token) return;
    let active = true;
    setError(false);
    api<Catalog | null>(token, version > 0 ? "files?refresh=1" : "files")
      .then((result) => {
        if (active) setCatalog(result);
      })
      .catch(() => {
        if (active) setError(true);
      });
    return () => {
      active = false;
    };
  }, [token, version]);
  if (!token) return <p>Open the private Coord app to browse feature files.</p>;
  if (error)
    return (
      <p role="alert">
        Could not read feature files.{" "}
        <Button variant="outline" onClick={() => setVersion(version + 1)}>
          Retry
        </Button>
      </p>
    );
  if (!catalog) return <p>{catalog === null ? "No feature folders connected." : "Reading feature files…"}</p>;
  const refs = expandRefs(scope.split(/\s+/).filter(Boolean), catalog.references, tasks);
  const { groups, results, matchMode, matchedTerms } = selectFiles(
    catalog.items,
    tasks,
    term,
    type,
    scope,
    refs,
    catalog.references,
  );
  const totalAvailable = catalog.items.filter(types.Available).length;
  const scopeLabel = scope.trim().split(/\s+/)[0] || term.trim();
  return (
    <section className="space-y-4">
      <header className="flex items-center justify-between gap-2">
        <h1 className="text-xl font-semibold tracking-tight">
          Feature files <span className="text-muted-foreground">{groups.reduce((n, g) => n + g.files.length, 0)}</span>
        </h1>
        <Button size="sm" variant="outline" onClick={() => setVersion(version + 1)}>
          <RefreshCw />
          Refresh
        </Button>
      </header>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1">
          <Search className="absolute top-2.5 left-3 size-4 text-muted-foreground" />
          <Input
            type="search"
            aria-label="Find a feature file"
            value={term}
            placeholder="Search work, issues, PRs or files"
            className="pl-9"
            onChange={(e) => {
              setTerm(e.target.value);
              setLimit(20);
            }}
          />
        </div>
        {scope && (
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              setScope("");
              setLimit(20);
            }}
          >
            {scope.split(" ")[0]} <X />
          </Button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-1">
        {(Object.keys(types) as (keyof typeof types)[]).map((name) => (
          <button
            type="button"
            key={name}
            aria-pressed={name === type}
            className="cursor-pointer rounded-md px-2.5 py-1.5 text-xs font-medium text-muted-foreground hover:bg-muted aria-pressed:bg-foreground aria-pressed:text-background"
            onClick={() => {
              setType(name);
              setLimit(20);
            }}
          >
            {name} <span className="ml-1 tabular-nums opacity-80">{results.filter(types[name]).length}</span>
          </button>
        ))}
      </div>
      {type === "Approved" && (
        <p className="text-xs text-muted-foreground">
          Only files matching the exact version approved by the owner appear here.
        </p>
      )}
      {matchMode === "related" && groups.length > 0 && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
        >
          <span>
            No exact {scopeLabel} tag on disk — showing related files
            {matchedTerms.length > 0 && ` matching '${matchedTerms.join("', '")}'`}.{" "}
            {scope
              ? `Clear filter to see all ${totalAvailable} available files.`
              : `Clear search to see all ${totalAvailable} available files.`}
          </span>
          <Button
            size="sm"
            variant="ghost"
            className="h-auto px-2 py-0.5 text-xs"
            onClick={() => {
              setScope("");
              setTerm("");
              setLimit(20);
            }}
          >
            Clear filter
          </Button>
        </div>
      )}
      {catalog.warnings.map((w) => (
        <p role="alert" className="text-xs text-attention-ink" key={w}>
          {w}
        </p>
      ))}
      {!groups.length && (
        <p className="py-6 text-sm text-muted-foreground">
          {scope
            ? "No files linked to these references. Clear the work filter to search all files."
            : "No matching files."}
        </p>
      )}
      <div className="grid grid-cols-1 gap-x-5 gap-y-7 pb-4 sm:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
        {groups.slice(0, limit).map((group) => (
          <GalleryGroup key={group.key} group={group} token={token} roots={catalog.roots} />
        ))}
      </div>
      {groups.length > limit && (
        <Button size="sm" variant="outline" onClick={() => setLimit(limit + 20)}>
          Show more
        </Button>
      )}
    </section>
  );
}
