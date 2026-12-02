// Loose matching for the command palette: every character of the query must appear,
// in order, somewhere in the text. Runs, word starts and short strings score higher.

export interface Match {
  score: number;
  /** Offsets in `text` of the characters the query matched. */
  hits: number[];
}

export function fuzzy(query: string, text: string): Match | null {
  const q = query.toLowerCase();
  const t = text.toLowerCase();
  let from = 0;
  let score = 0;
  let run = 0;
  const hits: number[] = [];

  for (const ch of q) {
    if (ch === ' ') {
      score += run > 1 ? run : 0;
      run = 0;
      continue;
    }
    const at = t.indexOf(ch, from);
    if (at < 0) return null;
    if (at === from) run += 1;
    else {
      score += run > 1 ? run : 0;
      run = 1;
    }
    score += at === 0 || /[^\p{L}\p{N}]/u.test(t[at - 1]) ? 3 : 1;
    hits.push(at);
    from = at + 1;
  }
  score += run > 1 ? run : 0;
  score -= Math.max(0, text.length - 40) / 20;
  return { score, hits };
}

/** Split `text` into plain and highlighted pieces along `hits`, for rendering. */
export function pieces(text: string, hits: number[]): Array<{ text: string; hit: boolean }> {
  const set = new Set(hits);
  const out: Array<{ text: string; hit: boolean }> = [];
  let current = '';
  let currentHit = set.has(0);
  for (let i = 0; i < text.length; i++) {
    const hit = set.has(i);
    if (hit !== currentHit && current) {
      out.push({ text: current, hit: currentHit });
      current = '';
    }
    currentHit = hit;
    current += text[i];
  }
  if (current) out.push({ text: current, hit: currentHit });
  return out;
}
