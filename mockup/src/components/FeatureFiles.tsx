import { useEffect, useRef, useState } from "react";
import { BadgeCheck, ChevronRight, FileCode, Image, X } from "lucide-react";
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

function Preview({ file, token, path, close }: { file: Item; token: string; path: string; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [url, setUrl] = useState<string>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    dialog.current?.showModal();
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
    <dialog
      ref={dialog}
      aria-label={label(file)}
      onClose={close}
      className="fixed inset-0 m-auto w-[94vw] max-w-[1500px] rounded-xl border bg-background text-foreground shadow-xl backdrop:bg-black/40"
    >
      <div className="flex items-start justify-between gap-3 border-b p-4">
        <div className="min-w-0 [overflow-wrap:anywhere]">
          <h2 className="text-sm font-semibold">
            {label(file)} {file.approved && "· Approved"}
          </h2>
          <p className="mt-1 select-all text-xs text-muted-foreground">{path}</p>
          {file.kind === "html" && (
            <p className="mt-1 text-xs text-muted-foreground">
              Static preview · Scripts and external resources are disabled.
            </p>
          )}
        </div>
        <Button aria-label="Close preview" size="icon-sm" variant="ghost" onClick={close}>
          <X />
        </Button>
      </div>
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
    </dialog>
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
  const [selected, setSelected] = useState<Item>();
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
        <select
          className="h-8 rounded-lg border bg-background px-2 text-[13px]"
          aria-label="File type"
          value={type}
          onChange={(e) => {
            setType(e.target.value as keyof typeof types);
            setLimit(20);
          }}
        >
          {Object.keys(types).map((name) => (
            <option key={name} value={name}>
              {name === "All" ? "All files" : name}
            </option>
          ))}
        </select>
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
            <details key={group} className="group">
              <summary className="flex cursor-pointer list-none items-center gap-3 py-3 hover:bg-muted/40 [&::-webkit-details-marker]:hidden">
                <ChevronRight className="size-4 shrink-0 text-muted-foreground group-open:rotate-90" />
                <div className="min-w-0 flex-1">
                  <h2
                    className="truncate text-sm font-medium group-open:whitespace-normal group-open:[overflow-wrap:anywhere]"
                    title={group}
                  >
                    {group}
                  </h2>
                  <p className="mt-1 truncate text-xs text-muted-foreground">
                    {[...refs.slice(0, 4), ...new Set(files.map((f) => (f.kind === "html" ? "HTML" : "Images")))].join(
                      " · ",
                    )}
                  </p>
                </div>
                {approved && (
                  <span className="inline-flex items-center gap-1 text-xs text-progress-ink">
                    <BadgeCheck className="size-4" />
                    Approved file
                  </span>
                )}
                <span className="text-xs text-muted-foreground">
                  {files.length} {files.length === 1 ? "file" : "files"}
                </span>
              </summary>
              <div className="mb-3 ml-3 divide-y border-l pl-4 sm:ml-6">
                {files.map((f) => {
                  const Icon = f.kind === "image" ? Image : FileCode;
                  return (
                    <div key={f.id} className="py-3 [overflow-wrap:anywhere]">
                      <button
                        type="button"
                        className="inline-flex cursor-pointer items-center gap-2 text-left text-[13px] font-medium hover:underline disabled:cursor-default disabled:no-underline"
                        disabled={f.missing}
                        onClick={() => setSelected(f)}
                      >
                        <Icon className="size-4 shrink-0" />
                        {label(f)}
                        {f.approved && <span className="text-xs text-progress-ink">Approved</span>}
                        {f.missing && <span className="text-xs text-attention-ink">Missing</span>}
                      </button>
                      <p className="mt-1 select-all text-xs text-muted-foreground">{locationOf(f, catalog.roots)}</p>
                      {f.answer && <p className="mt-1 text-xs">Recorded answer · {f.answer}</p>}
                    </div>
                  );
                })}
              </div>
            </details>
          );
        })}
      </div>
      {groups.size > limit && (
        <Button size="sm" variant="outline" onClick={() => setLimit(limit + 20)}>
          Show more
        </Button>
      )}
      {selected && (
        <Preview
          file={selected}
          token={token}
          path={locationOf(selected, catalog.roots)}
          close={() => setSelected(undefined)}
        />
      )}
    </section>
  );
}
