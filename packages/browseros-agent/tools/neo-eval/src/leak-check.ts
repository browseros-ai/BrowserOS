/**
 * The answer-key leak check: no rubric probe (`Benchmark.leakProbes`) may appear in anything the
 * model saw or wrote. It searches the conversation's own string values rather than its JSON, where
 * quotes, backslashes and newlines are escaped and a quoted requirement would never match. Tool
 * replies and tool-call arguments are JSON text, sometimes clipped mid-way or nested, so each string
 * is also searched with its JSON escapes undone, layer by layer. Whitespace runs count as one space
 * on both sides, so a requirement a page re-wrapped still matches.
 */

const JSON_ESCAPES: Record<string, string> = {
  '"': '"',
  '\\': '\\',
  '/': '/',
  b: '\b',
  f: '\f',
  n: '\n',
  r: '\r',
  t: '\t',
}
/** JSON nests rarely deeper than this in a tool reply: a script returning JSON text, inside Neo's reply. */
const UNESCAPE_LAYERS = 3

export function findLeaks(
  probes: string[],
  conversation: unknown[],
): { probes: number; found: number } {
  const text = squash(stringsIn(conversation, []).join('\n'))
  return {
    probes: probes.length,
    found: probes.filter((probe) => text.includes(squash(probe))).length,
  }
}

function stringsIn(value: unknown, out: string[]): string[] {
  if (typeof value === 'string') {
    out.push(value, ...unescapedLayers(value))
  } else if (Array.isArray(value)) {
    for (const item of value) stringsIn(item, out)
  } else if (value !== null && typeof value === 'object') {
    for (const item of Object.values(value)) stringsIn(item, out)
  }
  return out
}

function unescapedLayers(text: string): string[] {
  const layers: string[] = []
  let current = text
  for (let layer = 0; layer < UNESCAPE_LAYERS; layer++) {
    const next = current.replace(
      /\\(["\\/bfnrt])/g,
      (sequence, char: string) => JSON_ESCAPES[char] ?? sequence,
    )
    if (next === current) break
    layers.push(next)
    current = next
  }
  return layers
}

function squash(text: string): string {
  return text.replace(/\s+/g, ' ')
}
