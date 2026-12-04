export type Point = { x: number; y: number };
export type Box = { left: number; top: number; right: number; bottom: number };

export const MARQUEE_THRESHOLD = 5;

export function boxOf(a: Point, b: Point): Box {
  return {
    left: Math.min(a.x, b.x),
    top: Math.min(a.y, b.y),
    right: Math.max(a.x, b.x),
    bottom: Math.max(a.y, b.y),
  };
}

export function touches(a: Box, b: Box): boolean {
  if (a.right <= a.left && a.bottom <= a.top) return false;
  if (b.right <= b.left || b.bottom <= b.top) return false;
  return a.left <= b.right && a.right >= b.left && a.top <= b.bottom && a.bottom >= b.top;
}

export function travelled(from: Point, to: Point, threshold = MARQUEE_THRESHOLD): boolean {
  return Math.abs(to.x - from.x) >= threshold || Math.abs(to.y - from.y) >= threshold;
}

export function marqueeSelection(
  base: readonly string[],
  hit: readonly string[],
  additive: boolean,
): string[] {
  if (!additive) return [...hit];
  const out = [...base];
  const seen = new Set(base);
  for (const id of hit) {
    if (!seen.has(id)) {
      seen.add(id);
      out.push(id);
    }
  }
  return out;
}

export function sameIds(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  const set = new Set(a);
  return b.every((id) => set.has(id));
}

export function edgeScroll(y: number, height: number, zone = 48, max = 24): number {
  if (y < zone) return -Math.ceil(((zone - Math.max(y, 0)) / zone) * max);
  if (y > height - zone) return Math.ceil(((Math.min(y, height) - (height - zone)) / zone) * max);
  return 0;
}
