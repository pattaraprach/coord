export function decisionLayout(text: string) {
  const lines = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const prompts = lines.filter(line => /^(?:one choice|decision needed|question|decision|choice):\s*\S/i.test(line));
  const chosen = prompts.length === 1 ? prompts[0] : undefined;
  const prompt = chosen?.replace(/^[^:]+:\s*/, "");
  const builds = lines.filter(line => /^test build(?:\s|:)/i.test(line));
  const holds = lines.filter(line => line !== chosen && !builds.includes(line) &&
    /\b(?:on hold|do not (?:release|merge|deploy)|requires? approval|blocked until|until you (?:test|approve))\b/i.test(line));
  const report = lines.filter(line => line !== chosen && !builds.includes(line) && !holds.includes(line));
  const quote = prompt?.match(/^(.+?):\s*['“](.+)['”]$/);
  const isLong = text.length > 460 || lines.length > 3;
  const example = quote && /\brepeats?\b/i.test(quote[1]) ? quote[2] : undefined;
  return { prompt, example, report, builds, holds, isLong };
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
