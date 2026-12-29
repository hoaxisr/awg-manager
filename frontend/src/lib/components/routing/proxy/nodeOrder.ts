// Порядок узлов, который меняет человек: чем карточка «Узлы» это показывает. Без него порядка нет.
import type { Edge } from '$lib/dnd';

export interface NodeOrder {
	/** Ключи закреплённых: они идут первыми. */
	pinned: ReadonlySet<string>;
	/** Порядок пишется. */
	busy: boolean;
	/** `key` бросили у края `target`. Соседи — по всему списку, а не по видимым строкам. */
	onmove: (key: string, target: string, edge: Edge) => unknown;
	onfirst: (key: string) => void;
	/** Убрать из закреплённых. */
	onreturn: (key: string) => void;
	onreset: () => void;
}
