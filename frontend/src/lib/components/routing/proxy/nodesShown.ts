// Какие узлы показывает карточка «Узлы»: длинный список свёрнут, поиск ищет по всем.
import type { NodeItem } from './NodesCard.svelte';

/** Больше — список сворачивается. */
export const FOLD_OVER = 12;
/** Столько видно в свёрнутом. */
export const FOLDED = 10;

/** Работающий и выбранный видны и в свёрнутом. */
export function nodesShown(rows: NodeItem[], needle: string, all: boolean): NodeItem[] {
	const asked = needle.trim().toLocaleLowerCase();
	if (asked) return rows.filter((r) => r.name.toLocaleLowerCase().includes(asked));
	if (all || rows.length <= FOLD_OVER) return rows;
	return rows.filter((r, i) => i < FOLDED || r.carries || r.picked);
}
