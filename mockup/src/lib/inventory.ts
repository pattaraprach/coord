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

export type MatchMode = "exact" | "related" | "none";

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

const REF_PATTERN =
  /(?:^|[^A-Za-z0-9])((?:ERP|ROY)-[1-9]\d*|W[1-9]\d*|#[1-9]\d*|PR-?[1-9]\d*|T[1-9]\d*[A-Za-z]?\.[1-9]\d*)(?=$|[^A-Za-z0-9])/gi;

const TASK_NON_W_REF_PATTERN =
  /(?:^|[^A-Za-z0-9])((?:ERP|ROY)-[1-9]\d*|#[1-9]\d*|PR-?[1-9]\d*|T[1-9]\d*[A-Za-z]?\.[1-9]\d*)(?=$|[^A-Za-z0-9])/gi;

const STOP_WORDS = new Set([
  "fix",
  "bug",
  "add",
  "update",
  "updated",
  "main",
  "staff",
  "page",
  "pages",
  "line",
  "lines",
  "when",
  "with",
  "from",
  "that",
  "this",
  "into",
  "after",
  "show",
  "shows",
  "only",
  "test",
  "tests",
  "testing",
  "make",
  "move",
  "use",
  "using",
  "used",
  "need",
  "needs",
  "check",
  "checks",
  "view",
  "form",
  "list",
  "item",
  "items",
  "work",
  "task",
  "tasks",
  "open",
  "close",
  "save",
  "edit",
  "new",
  "old",
  "all",
  "for",
  "the",
  "and",
  "not",
  "but",
  "are",
  "was",
  "has",
  "have",
  "can",
  "does",
  "non",
  "per",
  "via",
  "its",
  "out",
  "off",
  "set",
  "get",
  "run",
  "end",
  "top",
  "row",
  "rows",
  "col",
  "tab",
  "tabs",
  "box",
  "btn",
  "icon",
  "text",
  "data",
  "info",
  "more",
  "less",
  "also",
  "still",
  "same",
  "both",
  "each",
  "some",
  "must",
  "should",
  "could",
  "would",
  "change",
  "changes",
  "remove",
  "delete",
  "create",
  "clean",
  "cleanup",
  "restyle",
  "style",
  "styles",
  "layout",
  "design",
  "mockup",
  "mockups",
  "preview",
  "previews",
  "plan",
  "plans",
  "api",
  "err",
  "error",
  "errors",
  "warn",
  "state",
  "status",
  "field",
  "fields",
  "label",
  "labels",
  "button",
  "dialog",
  "modal",
  "panel",
  "table",
  "card",
  "cards",
  "header",
  "footer",
  "mobile",
  "desktop",
  "screen",
  "width",
  "height",
  "color",
  "order",
  "sort",
  "filter",
  "search",
  "sync",
  "auto",
  "default",
  "empty",
  "missing",
  "wrong",
  "broken",
  "issue",
  "issues",
  "review",
  "polish",
  "improve",
  "refactor",
  "support",
  "allow",
  "prevent",
  "ensure",
  "handle",
  "properly",
  "correctly",
  "instead",
  "before",
  "during",
  "without",
  "across",
  "under",
  "above",
  "below",
  "right",
  "left",
  "first",
  "last",
  "next",
  "back",
  "full",
  "part",
  "high",
  "low",
  "fast",
  "slow",
  "true",
  "false",
  "null",
  "none",
  "zero",
  "one",
  "two",
  "selector",
  "display",
  "render",
  "value",
  "values",
  "detail",
  "details",
  "section",
  "reports",
  "handoff",
  "html",
  "png",
  "jpg",
  "jpeg",
  "webp",
  "gif",
]);

const SHORT_DOMAIN_WORDS = new Set(["fx"]);

const BIGRAM_FILLERS = new Set(["the", "and", "for", "with", "from", "that", "this", "into", "not", "are", "was", "a", "an", "to", "of", "in", "on", "at", "is", "be", "or", "as"]);

const STRONG_SINGLE_TERMS = new Set([
  "itinerary",
  "itineraries",
  "voucher",
  "vouchers",
  "allotment",
  "allotments",
  "transfer",
  "transfers",
  "package",
  "packages",
  "quotation",
  "quotations",
  "proforma",
  "commission",
  "commissions",
  "surcharge",
  "surcharges",
  "manifest",
  "manifests",
  "concierge",
  "excursion",
  "excursions",
  "shuttle",
  "payroll",
  "disbursement",
  "reconciliation",
  "settlement",
  "airport",
]);

export function normalizeRefToken(raw: string): string {
  const token = raw.trim().toUpperCase();
  if (!token) return "";
  const pr = /^PR-?([1-9]\d*)$/.exec(token);
  if (pr) return "#" + pr[1];
  return token;
}

function extractPatternRefs(text: string, pattern: RegExp): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const re = new RegExp(pattern.source, pattern.flags);
  let match: RegExpExecArray | null;
  while ((match = re.exec(text)) !== null) {
    const normalized = normalizeRefToken(match[1]);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      out.push(normalized);
    }
  }
  return out;
}

export function extractRefsFromText(text: string): string[] {
  return extractPatternRefs(text, REF_PATTERN);
}

export function taskScope(task: Task): string {
  const tokens: string[] = [];
  const seen = new Set<string>();
  const add = (raw?: string | null) => {
    if (!raw) return;
    const normalized = normalizeRefToken(raw);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      tokens.push(normalized);
    }
  };
  add(task.id);
  for (const pr of task.prs ?? []) add("#" + pr.n);
  for (const issue of task.issues ?? []) add(issue.identifier);
  add(task.decisionReview?.ref);
  const prose = [task.title, task.display?.title, task.next].filter(Boolean).join(" ");
  for (const ref of extractPatternRefs(prose, TASK_NON_W_REF_PATTERN)) add(ref);
  return tokens.join(" ");
}

function ownTaskRefs(task: Task): string[] {
  return taskScope(task).split(" ").filter(Boolean);
}

export function expandRefs(
  seed: Iterable<string>,
  references: Record<string, string[]> = {},
  tasks: Task[] = [],
): Set<string> {
  const expanded = new Set<string>();
  for (const raw of seed) {
    const token = normalizeRefToken(raw);
    if (token) expanded.add(token);
  }
  if (!expanded.size) return expanded;

  const normalizedGraph = new Map<string, string[]>();
  for (const [key, values] of Object.entries(references)) {
    const normKey = normalizeRefToken(key);
    if (!normKey) continue;
    normalizedGraph.set(
      normKey,
      values.map(normalizeRefToken).filter(Boolean),
    );
  }

  const taskClusters = tasks.map((task) => ownTaskRefs(task));

  for (let pass = 0; pass < 3; pass++) {
    const before = expanded.size;
    for (const token of [...expanded]) {
      for (const linked of normalizedGraph.get(token) ?? []) {
        expanded.add(linked);
      }
    }
    for (const cluster of taskClusters) {
      if (cluster.some((ref) => expanded.has(ref))) {
        for (const ref of cluster) expanded.add(ref);
      }
    }
    if (expanded.size === before) break;
  }
  return expanded;
}

function normalizeSearchText(text: string): string {
  return text
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
    .toLowerCase()
    .replace(/[^a-z0-9#]+/g, " ")
    .trim();
}

function stemWord(word: string): string {
  if (word.length >= 6 && word.endsWith("ies")) return word.slice(0, -3) + "y";
  if (word.length >= 5 && word.endsWith("s") && !word.endsWith("ss")) return word.slice(0, -1);
  return word;
}

function extractDomainSignals(text: string): { keywords: string[]; slugs: string[] } {
  const stripped = text.replace(REF_PATTERN, " ");
  const rawWords = normalizeSearchText(stripped)
    .split(/\s+/)
    .filter((w) => w && !w.startsWith("#") && !/^\d+$/.test(w));

  const keywords: string[] = [];
  const seenKeywords = new Set<string>();
  for (const word of rawWords) {
    if (word.length < 3 && !SHORT_DOMAIN_WORDS.has(word)) continue;
    if (STOP_WORDS.has(word)) continue;
    if (!seenKeywords.has(word)) {
      seenKeywords.add(word);
      keywords.push(word);
    }
  }

  const slugs: string[] = [];
  const seenSlugs = new Set<string>();
  for (let i = 0; i < rawWords.length - 1; i++) {
    const a = rawWords[i];
    const b = rawWords[i + 1];
    if (BIGRAM_FILLERS.has(a) || (BIGRAM_FILLERS.has(b) && b !== "by")) continue;
    const aSignificant = (a.length >= 3 && !STOP_WORDS.has(a)) || SHORT_DOMAIN_WORDS.has(a);
    const bSignificant = (b.length >= 3 && !STOP_WORDS.has(b)) || SHORT_DOMAIN_WORDS.has(b);
    const aDomainVerbBy = b === "by" && aSignificant;
    const pairOk =
      (aSignificant && bSignificant) ||
      aDomainVerbBy ||
      (SHORT_DOMAIN_WORDS.has(a) && b.length >= 3) ||
      (a.length >= 3 && SHORT_DOMAIN_WORDS.has(b));
    if (!pairOk) continue;
    const slug = `${a}-${b}`;
    if (!seenSlugs.has(slug)) {
      seenSlugs.add(slug);
      slugs.push(slug);
    }
  }

  return { keywords, slugs };
}

function fileSignals(item: Item): { tokens: Set<string>; stemmed: Set<string>; slugText: string } {
  const combined = [item.path, item.group, item.title, item.caption].filter(Boolean).join(" ");
  const normalized = normalizeSearchText(combined);
  const words = normalized.split(/\s+/).filter(Boolean);
  const tokens = new Set(words);
  const stemmed = new Set(words.map(stemWord));
  const slugText = words.join("-");
  return { tokens, stemmed, slugText };
}

function matchRelatedFile(
  item: Item,
  keywords: string[],
  slugs: string[],
): { score: number; labels: string[] } | null {
  if (!keywords.length && !slugs.length) return null;
  const { tokens, stemmed, slugText } = fileSignals(item);

  const matchedSlugs: string[] = [];
  for (const slug of slugs) {
    const escaped = slug.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    if (new RegExp(`(?:^|-)${escaped}(?:$|-)`).test(slugText)) {
      matchedSlugs.push(slug.replaceAll("-", " "));
    }
  }

  const matchedKeywords: string[] = [];
  const matchedStrong: string[] = [];
  for (const kw of keywords) {
    const hit = tokens.has(kw) || stemmed.has(stemWord(kw));
    if (!hit) continue;
    matchedKeywords.push(kw);
    if (STRONG_SINGLE_TERMS.has(kw) || STRONG_SINGLE_TERMS.has(stemWord(kw))) {
      matchedStrong.push(kw);
    }
  }

  if (matchedSlugs.length > 0 || matchedKeywords.length >= 2 || matchedStrong.length > 0) {
    const score = matchedSlugs.length * 4 + matchedKeywords.length * 2 + matchedStrong.length;
    const labels = matchedSlugs.length > 0 ? matchedSlugs : matchedKeywords;
    return { score, labels };
  }
  return null;
}

function findRelatedAvailable(
  items: Item[],
  tasksForKeywords: Task[],
  fallbackText: string,
): { files: Item[]; labels: string[] } {
  const sourceText = tasksForKeywords.length
    ? tasksForKeywords.map((t) => [t.title, t.display?.title].filter(Boolean).join(" ")).join(" ")
    : fallbackText;
  const { keywords, slugs } = extractDomainSignals(sourceText);
  if (!keywords.length && !slugs.length) return { files: [], labels: [] };

  const scored: { item: Item; score: number; labels: string[] }[] = [];
  for (const item of items) {
    if (item.missing) continue;
    const match = matchRelatedFile(item, keywords, slugs);
    if (match) scored.push({ item, score: match.score, labels: match.labels });
  }
  scored.sort((a, b) => b.score - a.score || b.item.updated - a.item.updated);
  const labelSet = new Set<string>();
  for (const hit of scored) {
    for (const label of hit.labels) {
      labelSet.add(label);
      if (labelSet.size >= 3) break;
    }
    if (labelSet.size >= 3) break;
  }
  return {
    files: scored.map((entry) => entry.item),
    labels: [...labelSet],
  };
}

function findTasksByRefs(tasks: Task[], refs: Set<string>, primaryToken?: string): Task[] {
  if (primaryToken) {
    const exact = tasks.find((t) => normalizeRefToken(t.id) === primaryToken);
    if (exact) return [exact];
  }
  return tasks.filter((task) => ownTaskRefs(task).some((ref) => refs.has(ref)));
}

function inventory(items: Item[], tasks: Task[], references: Record<string, string[]> = {}) {
  const byId = new Map(tasks.map((task) => [normalizeRefToken(task.id), task]));
  const prToTaskIds = new Map<string, string[]>();
  for (const task of tasks) {
    const tid = normalizeRefToken(task.id);
    for (const pr of task.prs ?? []) {
      const prKey = "#" + pr.n;
      const list = prToTaskIds.get(prKey) ?? [];
      if (!list.includes(tid)) list.push(tid);
      prToTaskIds.set(prKey, list);
    }
  }
  const groups = new Map<string, Group>();
  for (const file of items) {
    const directHits = new Set<string>();
    for (const rawRef of file.refs) {
      const ref = normalizeRefToken(rawRef);
      if (byId.has(ref)) directHits.add(ref);
      for (const linked of references[ref] ?? []) {
        const norm = normalizeRefToken(linked);
        if (byId.has(norm)) directHits.add(norm);
      }
      for (const tid of prToTaskIds.get(ref) ?? []) {
        if (byId.has(tid)) directHits.add(tid);
      }
    }
    const hits = [...directHits];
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

function textMatchesNeedle(haystack: string, needle: string, needleWords: string[]): boolean {
  if (!needle) return true;
  const rawLower = haystack.toLowerCase();
  if (rawLower.includes(needle)) return true;
  const norm = normalizeSearchText(haystack);
  const normNeedle = needleWords.join(" ");
  if (normNeedle && norm.includes(normNeedle)) return true;
  if (needleWords.length > 1) {
    return needleWords.every((word) => norm.includes(word));
  }
  return false;
}

export function selectFiles(
  items: Item[],
  tasks: Task[],
  term: string,
  type: keyof typeof types,
  scope: string,
  refs: Set<string> = new Set(),
  references: Record<string, string[]> = {},
): {
  groups: (Group & { refs: string[]; rank: number; updated: number })[];
  results: Item[];
  matchMode: MatchMode;
  matchedTerms: string[];
} {
  const needle = term.toLowerCase().trim();
  const trimmedScope = scope.trim();
  const scopeTokens = trimmedScope ? trimmedScope.split(/\s+/).filter(Boolean) : [];
  const seedScope = [...scopeTokens, ...refs];
  const expandedScope = trimmedScope ? expandRefs(seedScope, references, tasks) : new Set<string>();

  let scopedItems: Item[] = items;
  let matchMode: MatchMode = "exact";
  let matchedTerms: string[] = [];

  if (trimmedScope) {
    const exactScoped = items.filter((item) =>
      item.refs.some((r) => expandedScope.has(normalizeRefToken(r))),
    );
    const hasAvailableExact = exactScoped.some((item) => !item.missing);
    if (hasAvailableExact) {
      scopedItems = exactScoped;
      matchMode = "exact";
    } else {
      const primaryToken = scopeTokens.length ? normalizeRefToken(scopeTokens[0]) : undefined;
      const scopedTasks = findTasksByRefs(tasks, expandedScope, primaryToken);
      const related = findRelatedAvailable(items, scopedTasks, trimmedScope);
      if (related.files.length > 0) {
        const seen = new Set(related.files.map((f) => f.id));
        const exactMissing = exactScoped.filter((f) => f.missing && !seen.has(f.id));
        scopedItems = [...related.files, ...exactMissing];
        matchMode = "related";
        matchedTerms = related.labels;
      } else {
        scopedItems = exactScoped;
        matchMode = exactScoped.length > 0 ? "exact" : "none";
      }
    }
  }

  const needleWords = needle ? normalizeSearchText(needle).split(/\s+/).filter(Boolean) : [];
  const termSeed: string[] = [];
  if (needle) {
    for (const ref of extractRefsFromText(term)) termSeed.push(ref);
    if (/^[1-9]\d*$/.test(needle)) termSeed.push("#" + needle);
    for (const task of tasks) {
      const taskText = [
        task.id,
        task.title,
        task.display?.title,
        ...(task.prs ?? []).map((p) => "#" + p.n),
        ...(task.issues ?? []).map((i) => i.identifier),
      ]
        .filter(Boolean)
        .join(" ");
      if (textMatchesNeedle(taskText, needle, needleWords)) {
        for (const ref of ownTaskRefs(task)) termSeed.push(ref);
      }
    }
  }
  const termRefs = needle ? expandRefs(termSeed, references, tasks) : new Set<string>();

  let matches = inventory(scopedItems, tasks, references).map((group) => {
    if (!needle) return group;
    const groupText = [
      group.title,
      group.task?.title,
      group.task?.display?.title,
      group.task?.id,
      ...(group.task?.prs ?? []).map((p) => "#" + p.n),
      ...(group.task?.issues ?? []).map((i) => i.identifier),
    ]
      .filter(Boolean)
      .join(" ");
    const all = textMatchesNeedle(groupText, needle, needleWords);
    const files = all
      ? group.files
      : group.files.filter((item) => {
          if (item.refs.some((r) => termRefs.has(normalizeRefToken(r)))) return true;
          const itemText = [item.path, item.group, item.title, item.answer, item.caption, ...item.refs]
            .filter(Boolean)
            .join(" ");
          return textMatchesNeedle(itemText, needle, needleWords);
        });
    return { ...group, files };
  });

  let results = matches.flatMap((group) => group.files);

  if (!trimmedScope && needle && !results.some((item) => !item.missing)) {
    const directTermRefs = extractRefsFromText(term);
    if (/^[1-9]\d*$/.test(needle)) directTermRefs.push("#" + needle);
    if (directTermRefs.length > 0) {
      const expandedQuery = expandRefs(directTermRefs, references, tasks);
      const queryTasks = findTasksByRefs(tasks, expandedQuery, normalizeRefToken(directTermRefs[0]));
      const related = findRelatedAvailable(items, queryTasks, "");
      if (related.files.length > 0) {
        const seen = new Set(related.files.map((f) => f.id));
        const existingMissing = results.filter((f) => f.missing && !seen.has(f.id));
        const combined = [...related.files, ...existingMissing];
        matches = inventory(combined, tasks, references);
        results = matches.flatMap((group) => group.files);
        matchMode = "related";
        matchedTerms = related.labels;
      }
    }
  }

  if (!results.length) {
    matchMode = "none";
  }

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

  return { groups, results, matchMode, matchedTerms };
}
