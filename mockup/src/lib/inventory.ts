import type { Task } from "../components/Briefing";

export type Item = {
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
export const types = {
  Available: (item: Item) => !item.missing,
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
export type Group = { key: string; title: string; files: Item[]; task?: Task };
function inventory(items: Item[], tasks: Task[]) {
  const byId = new Map(tasks.map((task) => [task.id, task]));
  const groups = new Map<string, Group>();
  for (const file of items) {
    const hits = file.refs.filter((id) => byId.has(id));
    const task = hits.length === 1 ? byId.get(hits[0]) : undefined;
    const key = task ? "task/" + task.id : "folder/" + file.group;
    const group: Group = groups.get(key) ?? {
      key,
      title: task?.display?.title || task?.title || file.group,
      task,
      files: [],
    };
    group.files.push(file);
    groups.set(key, group);
  }
  return [...groups.values()];
}

export function selectFiles(
  items: Item[],
  tasks: Task[],
  term: string,
  type: keyof typeof types,
  scope: string,
  refs: Set<string>,
) {
  const needle = term.toLowerCase().trim();
  const scoped = items.filter((item) => !scope || item.refs.some((r) => refs.has(r)));
  const matches = inventory(scoped, tasks).map((group) => {
    const all = [group.title, group.task?.title, group.task?.id].join(" ").toLowerCase().includes(needle);
    const files = all
      ? group.files
      : group.files.filter((item) =>
          [item.path, item.group, item.answer, item.caption, ...item.refs].join(" ").toLowerCase().includes(needle),
        );
    return { ...group, files };
  });
  const results = matches.flatMap((group) => group.files);
  const groups = matches
    .flatMap((group) => {
      const files = group.files.filter(types[type]);
      if (!files.length) return [];
      const rank = files.some((f) => f.approved)
        ? 0
        : files.some((f) => !f.missing && f.kind === "image")
          ? 1
          : files.some((f) => !f.missing)
            ? 2
            : 3;
      const title =
        !group.task && files.length === 1 && files[0].kind === "html" && files[0].title.toLowerCase() !== "index"
          ? files[0].caption || files[0].title
          : group.title;
      return [
        {
          ...group,
          title,
          files,
          refs: [...new Set(files.flatMap((f) => f.refs))],
          rank,
          updated: Math.max(...files.map((f) => f.updated)),
        },
      ];
    })
    .sort((a, b) => a.rank - b.rank || b.updated - a.updated);
  return { groups, results };
}
