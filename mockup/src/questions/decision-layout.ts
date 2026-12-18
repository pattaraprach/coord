const MAX_HOLD_LINE_LENGTH = 220;
const HOLD_PATTERN =
  /\b(?:on hold|do not (?:release|merge|deploy)|requires? approval|blocked until|until you (?:test|approve))\b/i;

const ABBREVIATIONS = new Set([
  "e.g", "i.e", "vs", "etc", "approx", "dept", "est", "fig",
  "no", "nos", "ref", "refs", "rev", "st", "dr", "mr", "mrs", "ms",
  "inc", "ltd", "jr", "sr", "pr", "v",
]);

export type InlineNumberedList = {
  lead?: string;
  points: string[];
  tail?: string;
};

function findSentenceBoundary(text: string): number {
  let parenDepth = 0;
  let bracketDepth = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "(") { parenDepth++; continue; }
    if (ch === ")" && parenDepth > 0) { parenDepth--; continue; }
    if (ch === "[") { bracketDepth++; continue; }
    if (ch === "]" && bracketDepth > 0) { bracketDepth--; continue; }
    if (parenDepth > 0 || bracketDepth > 0) continue;
    if (ch !== "." && ch !== "!" && ch !== "?") continue;

    let end = i + 1;
    while (end < text.length && /['"”’)\]]/.test(text[end])) end++;
    if (end >= text.length || !/\s/.test(text[end])) continue;

    let next = end;
    while (next < text.length && /\s/.test(text[next])) next++;
    if (next >= text.length) continue;

    if (ch === ".") {
      const before = text.slice(0, i);
      const tokenMatch = before.match(/([A-Za-z](?:[A-Za-z.]*[A-Za-z])?)$/);
      if (tokenMatch) {
        const token = tokenMatch[1].toLowerCase();
        if (ABBREVIATIONS.has(token) || /^[a-z](?:\.[a-z])+$/.test(token)) continue;
      }
      if (/(?:^|\s)[A-Za-z]$/.test(before)) continue;
    }

    if (/[A-Z0-9#"'“‘]/.test(text[next])) return end;
  }
  return -1;
}

function findMarker(text: string, n: number, fromIndex: number): { index: number; end: number } | null {
  const prefix = n === 1 ? "(?:^|[\\s:—–-])" : "(?:^|[\\s;,—–-])";
  const re = new RegExp(`${prefix}\\(${n}\\)\\s+`, "g");
  re.lastIndex = fromIndex;
  const match = re.exec(text);
  if (!match) return null;
  const openParen = match[0].indexOf("(");
  return {
    index: match.index + openParen,
    end: match.index + match[0].length,
  };
}

function cleanNonFinalPoint(raw: string): { text: string; hadSemicolon: boolean } {
  const trimmed = raw.trim();
  const hadSemicolon = /;\s*(?:(?:and|or)\s*)?$/i.test(trimmed);
  const text = trimmed
    .replace(/(?:\s*[,;]\s*(?:(?:and|or)\s*)?|\s+(?:and|or))\s*$/i, "")
    .trim();
  return { text, hadSemicolon };
}

export function parseInlineNumberedList(paragraph: string): InlineNumberedList | null {
  const first = findMarker(paragraph, 1, 0);
  if (!first) return null;

  const markers: { index: number; end: number }[] = [first];
  let nextNum = 2;
  let cursor = first.end;
  while (true) {
    const found = findMarker(paragraph, nextNum, cursor);
    if (!found) break;
    if (nextNum === 2) {
      let better = markers[0];
      while (true) {
        const later = findMarker(paragraph, 1, better.end);
        if (!later || later.index >= found.index) break;
        better = later;
      }
      markers[0] = better;
    }
    markers.push(found);
    cursor = found.end;
    nextNum++;
  }

  if (markers.length < 2) return null;

  const rawLead = paragraph.slice(0, markers[0].index).trim();
  const points: string[] = [];
  let allSemicolon = true;
  let earlierHaveInternalBreak = false;

  for (let i = 0; i < markers.length - 1; i++) {
    const rawSegment = paragraph.slice(markers[i].end, markers[i + 1].index);
    const { text, hadSemicolon } = cleanNonFinalPoint(rawSegment);
    if (!text) return null;
    if (!hadSemicolon) allSemicolon = false;
    if (findSentenceBoundary(text) !== -1) earlierHaveInternalBreak = true;
    points.push(text);
  }

  const rawLast = paragraph.slice(markers[markers.length - 1].end).trim();
  if (!rawLast) return null;

  let lastPoint = rawLast;
  let tail: string | undefined;

  if (allSemicolon || !earlierHaveInternalBreak) {
    const boundary = findSentenceBoundary(rawLast);
    if (boundary !== -1) {
      const candidatePoint = rawLast.slice(0, boundary).trim();
      const candidateTail = rawLast.slice(boundary).trim();
      if (candidatePoint && candidateTail) {
        lastPoint = candidatePoint;
        tail = candidateTail;
      }
    }
  }

  lastPoint = lastPoint.replace(/;\s*$/, "").trim();
  if (!lastPoint) return null;
  points.push(lastPoint);

  return {
    lead: rawLead || undefined,
    points,
    tail,
  };
}

function parseStructuredReport(report: string[]): InlineNumberedList {
  for (let i = 0; i < report.length; i++) {
    const parsed = parseInlineNumberedList(report[i]);
    if (parsed && parsed.points.length >= 2) {
      const lead = [...report.slice(0, i), parsed.lead].filter(Boolean).join(" ") || undefined;
      const tailParts = [parsed.tail, ...report.slice(i + 1)].filter(Boolean);
      const tail = tailParts.length > 0 ? tailParts.join(" ") : undefined;
      return { lead, points: parsed.points, tail };
    }
  }

  const firstIdx = report.findIndex(line => /^\(1\)\s+\S/.test(line));
  if (firstIdx !== -1) {
    const points: string[] = [];
    let endIdx = firstIdx;
    while (endIdx < report.length) {
      const expected = points.length + 1;
      const match = report[endIdx].match(new RegExp(`^\\(${expected}\\)\\s+(.+)$`));
      if (!match) break;
      const cleaned = match[1].trim().replace(/;\s*$/, "").trim();
      if (!cleaned) break;
      points.push(cleaned);
      endIdx++;
    }
    if (points.length >= 2) {
      const lead = report.slice(0, firstIdx).join(" ").trim() || undefined;
      const tail = report.slice(endIdx).join(" ").trim() || undefined;
      return { lead, points, tail };
    }
  }

  return {
    lead: report[0],
    points: [],
    tail: undefined,
  };
}

export function decisionLayout(text: string) {
  const lines = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const prompts = lines.filter(line => /^(?:one choice|decision needed|question|decision|choice):\s*\S/i.test(line));
  const chosen = prompts.length === 1 ? prompts[0] : undefined;
  const prompt = chosen?.replace(/^[^:]+:\s*/, "");
  const builds = lines.filter(line => /^test build(?:\s|:)/i.test(line));
  const holds = lines.filter(line => line !== chosen && !builds.includes(line) &&
    line.length <= MAX_HOLD_LINE_LENGTH && HOLD_PATTERN.test(line));
  const report = lines.filter(line => line !== chosen && !builds.includes(line) && !holds.includes(line));
  const { lead, points, tail } = parseStructuredReport(report);
  const quote = prompt?.match(/^(.+?):\s*['“](.+)['”]$/);
  const isLong = text.length > 460 || lines.length > 3;
  const example = quote && /\brepeats?\b/i.test(quote[1]) ? quote[2] : undefined;
  return { prompt, example, lead, points, tail, report, builds, holds, isLong };
}

export function reportLine(line: string) {
  const match = line.match(/^([^:]{1,72}):\s+(.+)$/);
  if (!match) return { body: line };
  const [, heading, body] = match;
  const parts = body.split(/\s+Examples?:\s+/i);
  if (parts.length !== 2) return { heading, body };
  const examples = parts[1].split(/;\s+/).map(part =>
    part.match(/^(.*?)'([^']+)',? now (?:reads )?'([^']+)'\.?$/i)
  );
  if (!examples.length || examples.some(example => !example)) return { heading, body };
  return {
    heading,
    body: parts[0],
    changes: examples.flatMap(m => m ? [{ context: m[1], before: m[2], after: m[3] }] : []),
  };
}
