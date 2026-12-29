import type { Edge } from './droppable';

/** Откуда и куда едет строка, брошенная у края другой; `null` — осталась на месте. Места — с нуля. */
export function dropPlace(keys: readonly unknown[], source: unknown, target: unknown, edge: Edge): { from: number; to: number } | null {
	const from = keys.indexOf(source);
	const before = keys.indexOf(target) + (edge === 'after' ? 1 : 0);
	const to = from < before ? before - 1 : before;
	return from === -1 || to === from ? null : { from, to };
}
