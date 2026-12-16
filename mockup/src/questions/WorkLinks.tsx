import { useContext, useState } from "react";
import { Images, MessageCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DetailDialog } from "@/components/DetailDialog";
import { Preview, Cover } from "@/components/FeatureFiles";
import type { Item } from "@/lib/inventory";
import { Answers } from "./state";

export function Gallery({
  files,
  token,
  title,
  inline = false,
}: {
  files: Item[];
  token: string;
  title: string;
  inline?: boolean;
}) {
  const [id, select] = useState("");
  const file = files.find((f) => f.id === id) ?? files[0];
  if (!file) return null;
  return (
    <DetailDialog
      title={title}
      className="sm:max-w-[92vw]"
      trigger={
        <button
          className={
            "my-1 inline-flex max-w-full cursor-pointer items-center gap-2 rounded-md border bg-background px-2 py-1 text-xs hover:bg-muted " +
            (inline ? "w-full flex-col pb-2 font-medium" : "")
          }
        >
          {inline ? (
            <span className="block w-full max-w-[520px]">
              <Cover token={token} file={file} />
            </span>
          ) : (
            <Images className="size-4" />
          )}
          {inline ? "View mockups" : "Mockups & plans"} · {files.length}
        </button>
      }
    >
      <div className="mb-2 flex max-h-28 flex-wrap gap-2 overflow-auto">
        {files.map((f, i) => (
          <Button
            key={f.id}
            size="sm"
            variant={f.id === file.id ? "default" : "outline"}
            onClick={() => select(f.id)}
          >
            <span className="max-w-56 truncate">
              {i + 1}. {f.caption || f.path.split("/").at(-1)}
            </span>
          </Button>
        ))}
      </div>
      <Preview key={file.id} file={file} token={token} path={file.path} />
    </DetailDialog>
  );
}
export function WorkLinks({ id, title }: { id: string; title: string }) {
  const ctx = useContext(Answers);
  if (!ctx) return null;
  const { questions, history, open, catalog, token } = ctx;
  const refs = new Set([id, ...(catalog?.references[id] ?? [])]);
  const files = catalog?.items.filter((f) => !f.missing && f.refs.some((r) => refs.has(r))) ?? [];
  const rows = [
    ...questions
      .filter((q) => q.refs.includes(id))
      .map((q) => ({ ref: q.ref, label: q.kind === "look" ? "Review" : "Question" })),
    ...history.filter((h) => h.question.refs.includes(id)).map((h) => ({ ref: h.ref, label: h.flag || h.stage })),
  ];
  return files.length || rows.length ? (
    <div className="flex flex-wrap items-center gap-2">
      <Gallery files={files} token={token} title={title} />
      {rows.map((r, i) => (
        <Button key={i} size="sm" variant="ghost" onClick={() => open(r.ref)}>
          <MessageCircle />
          {r.ref} · {r.label}
        </Button>
      ))}
    </div>
  ) : null;
}
