// Порядок узлов, который меняет человек: чем карточка «Узлы» это показывает и что уходит в запись при перестановке.
// Закреплённые идут первыми, так что они — начало списка.
import { dropPlace, type Edge } from '$lib/dnd';

export interface NodeOrder {
	/** Ключи закреплённых: они идут первыми. */
	pinned: ReadonlySet<string>;
	/** Порядок пишется или менять его пока нельзя. */
	busy: boolean;
	/** `key` бросили у края `target`. Соседи — по всему списку, а не по видимым строкам. */
	onmove: (key: string, target: string, edge: Edge) => unknown;
	onfirst: (key: string) => void;
	/** Убрать из закреплённых. */
	onreturn: (key: string) => void;
	onreset: () => void;
}

/**
 * `keys` — весь список по порядку, `pinned` — сохранённое. Перенос закрепляет всё от первого узла до нового места
 * перенесённого, прежние закреплённые ниже остаются.
 */
export function nodeOrderOf(keys: string[], pinned: string[], busy: boolean, save: (next: string[]) => Promise<unknown>): NodeOrder {
	const unpin = (key: string) => pinned.filter((k) => k !== key);
	return {
		pinned: new Set(pinned),
		busy,
		onmove: (key, target, edge) => {
			const place = dropPlace(keys, key, target, edge);
			if (!place) return null;
			const moved = keys.filter((k) => k !== key);
			moved.splice(place.to, 0, key);
			const head = moved.slice(0, place.to + 1);
			return save([...head, ...pinned.filter((k) => !head.includes(k))]);
		},
		onfirst: (key) => void save([key, ...unpin(key)]),
		onreturn: (key) => void save(unpin(key)),
		onreset: () => void save([]),
	};
}
