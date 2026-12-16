import { ChoiceDialog } from "./ChoiceDialog";
import { DetailDialog } from "./DetailDialog";
import { useEffect, useState } from "react";
import { BadgeCheck, Maximize2, FileCode, Image, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { api } from "./Owner";

type Item = {
  id: string;
  path: string;
  kind: "image" | "html";
  title: string;
  group: string;
  refs: string[];
  caption?: string;
  approved: boolean;
  updated: number;
  answer?: string;
  missing?: boolean;
};
type Catalog = {
  references: Record<string, string[]>;
  items: Item[];
  warnings: string[];
  roots: Record<string, string>;
};
const types = {
  All: () => true,
  Approved: (item: Item) => item.approved,
  Images: (item: Item) => item.kind === "image",
  HTML: (item: Item) => item.kind === "html",
  Mockups: (item: Item) => /mock[ -]?ups?|prototypes?|previews?/i.test(item.path + " " + item.group),
  Plans: (item: Item) =>
    item.kind === "html" &&
    /(?:^|\/|\b(?:work|project|implementation|release|rollout|delivery|migration|test)[-_ ])plans?(?:[-_ ./]|$)/i.test(
      item.path + " " + item.group,
    ),
  Missing: (item: Item) => item.missing,
};
const label = (item: Item) => item.caption || item.path.split("/").at(-1) || item.title;
function locationOf(item: Item, roots: Catalog["roots"]) {
  const [prefix, ...rest] = item.path.split("/");
  return [roots[prefix] ?? prefix, ...rest].join("/");
}

function Preview({ file, token, path }: { file: Item; token: string; path: string }) {
  const [url, setUrl] = useState<string>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    let src: string | undefined;
    async function load() {
      const res = await fetch("./api/files/" + file.id, {
        headers: { Authorization: "Bearer " + token },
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
  }, [file.id, file.kind, token]);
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

export function FeatureFiles({ token, filter }: { token: string; filter: string }) {
  const [catalog, setCatalog] = useState<Catalog | null>();
  const [error, setError] = useState(false);
  const [version, setVersion] = useState(0);
  const [term, setTerm] = useState("");
  const [scope, setScope] = useState(filter);
  const [type, setType] = useState<keyof typeof types>("All");
  const [limit, setLimit] = useState(20);
  useEffect(() => {
    if (!token) return;
    let active = true;
    setError(false);
    api<Catalog | null>(token, "files")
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
  const refs = new Set(scope.toUpperCase().split(/\s+/));
  for (const id of [...refs]) for (const ref of catalog.references[id] ?? []) refs.add(ref);
  const groups = new Map<string, Item[]>();
  for (const item of catalog.items) {
    if (scope && !item.refs.some((r) => refs.has(r))) continue;
    if (!types[type](item)) continue;
    const text = [item.path, item.group, item.answer, item.caption, ...item.refs].join(" ").toLowerCase();
    if (!text.includes(term.toLowerCase().trim())) continue;
    if (!groups.has(item.group)) groups.set(item.group, []);
    groups.get(item.group)!.push(item);
  }
  return (
    <section className="space-y-4">
      <header className="flex items-center justify-between gap-2">
        <h1 className="text-2xl font-semibold tracking-tight">Feature files</h1>
        <Button size="sm" variant="outline" onClick={() => setVersion(version + 1)}>
          Refresh files
        </Button>
      </header>
      <div className="flex flex-wrap items-center gap-2">
        <Input
          type="search"
          aria-label="Find a feature file"
          value={term}
          placeholder="Feature, task, PR or file…"
          className="min-w-44 flex-1 sm:max-w-xs"
          onChange={(e) => {
            setTerm(e.target.value);
            setLimit(20);
          }}
        />
        <ChoiceDialog
          title="File type"
          value={type}
          choices={(Object.keys(types) as (keyof typeof types)[]).map(
            (n) => [n, n === "All" ? "All files" : n] as const,
          )}
          onChange={(t) => {
            setType(t);
            setLimit(20);
          }}
        />
        {scope && (
          <Button size="sm" variant="outline" onClick={() => setScope("")}>
            Train {scope.split(" ")[0]} <X />
          </Button>
        )}
      </div>
      <p className="text-xs text-muted-foreground">
        Approved means the file matches the version named in the owner’s approval.
      </p>
      {catalog.warnings.map((w) => (
        <p role="alert" className="text-xs text-attention-ink" key={w}>
          {w}
        </p>
      ))}
      {!groups.size && (
        <p className="py-6 text-sm text-muted-foreground">
          {scope
            ? "No files linked to these references. Clear the train filter to search all files."
            : "No matching files."}
        </p>
      )}
      <div className="divide-y border-y">
        {[...groups].slice(0, limit).map(([group, files]) => {
          const approved = files.some((f) => f.approved);
          const refs = [...new Set(files.flatMap((f) => f.refs))];
          return (
            <DetailDialog
              key={group}
              title={group}
              trigger={
                <button
                  type="button"
                  className="w-full text-left flex cursor-pointer items-center gap-3 py-3 hover:bg-muted/40"
                >
                  <Maximize2 className="size-4 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1">
                    <span className="block text-sm font-medium [overflow-wrap:anywhere]" title={group}>
                      {group}
                    </span>
                    <span className="mt-1 block truncate text-xs text-muted-foreground">
                      {[
                        ...refs.slice(0, 4),
                        ...new Set(files.map((f) => (f.kind === "html" ? "HTML" : "Images"))),
                      ].join(" · ")}
                    </span>
                  </span>
                  {approved && (
                    <span className="inline-flex items-center gap-1 text-xs text-progress-ink">
                      <BadgeCheck className="size-4" />
                      Approved file
                    </span>
                  )}
                  <span className="text-xs text-muted-foreground">
                    {files.length} {files.length === 1 ? "file" : "files"}
                  </span>
                </button>
              }
            >
              <div className="divide-y">
                {files.map((f) => {
                  const Icon = f.kind === "image" ? Image : FileCode;
                  return (
                    <div key={f.id} className="py-3 [overflow-wrap:anywhere]">
                      <DetailDialog
                        title={label(f) + (f.approved ? " · Approved" : "")}
                        className="sm:max-w-[min(94vw,1500px)]"
                        disabled={f.missing}
                        trigger={
                          <button
                            type="button"
                            className="inline-flex cursor-pointer items-center gap-2 text-left text-[13px] font-medium hover:underline disabled:cursor-default disabled:no-underline"
                          >
                            <Icon className="size-4 shrink-0" />
                            {label(f)}
                            {f.approved && <span className="text-xs text-progress-ink">Approved</span>}
                            {f.missing && <span className="text-xs text-attention-ink">Missing</span>}
                          </button>
                        }
                      >
                        <Preview file={f} token={token} path={locationOf(f, catalog.roots)} />
                      </DetailDialog>
                      <p className="mt-1 select-all text-xs text-muted-foreground">{locationOf(f, catalog.roots)}</p>
                      {f.answer && <p className="mt-1 text-xs">Recorded answer · {f.answer}</p>}
                    </div>
                  );
                })}
              </div>
            </DetailDialog>
          );
        })}
      </div>
      {groups.size > limit && (
        <Button size="sm" variant="outline" onClick={() => setLimit(limit + 20)}>
          Show more
        </Button>
      )}
    </section>
  );
}
