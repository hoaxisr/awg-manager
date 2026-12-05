import type { PoolRes, PoolSample } from "../../data/pool.svelte";

const DAY = 86400;
const LEVELS = 6;

export function columns(samples: PoolSample[], now: number, n: number): (PoolSample | null)[] {
  const out: (PoolSample | null)[] = Array(n).fill(null);
  for (const s of samples) {
    const slot = Math.min(n - 1, Math.floor((s.at - (now - DAY)) / (DAY / n)));
    if (slot >= 0 && s.at <= now) out[slot] = s;
  }
  return out;
}

export function levels(cols: (PoolSample | null)[]): number[] {
  const values = cols.flatMap((c) => (c ? [c.entries] : []));
  const min = Math.min(...values);
  const span = Math.max(...values) - min;
  return cols.map((c) => {
    if (!c) return 0;
    return span === 0 ? LEVELS / 2 : 1 + Math.round(((c.entries - min) / span) * (LEVELS - 1));
  });
}

export function change(
  samples: PoolSample[],
  now: number,
  entries: number,
): { value: number; sinceStart: boolean } | null {
  if (samples.length < 2) return null;
  const first = samples[0];
  return { value: entries - first.entries, sinceStart: now - first.at < DAY - 600 };
}

export function groupRows(
  groups: PoolRes["groups"],
  names: ReadonlyMap<string, string>,
): { id: string; name: string; entries: number; share: number }[] {
  const known = groups.filter((g) => names.has(g.id)).sort((a, b) => b.entries - a.entries);
  const top = known[0]?.entries ?? 0;
  return known.map((g) => ({
    id: g.id,
    name: names.get(g.id)!,
    entries: g.entries,
    share: g.entries / top,
  }));
}
