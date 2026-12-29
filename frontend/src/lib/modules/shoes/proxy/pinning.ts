// Что закрепить после перестановки. Закреплённые идут первыми, так что они — начало списка.
import { dropPlace, type Edge } from '$lib/dnd';

/**
 * `key` бросили у края `target`: закрепляется всё от первого до его нового места, прежние ниже остаются.
 * `keys` — весь список по порядку; `null` — ничего не сдвинулось.
 */
export function pinnedAfterMove(keys: string[], pinned: string[], key: string, target: string, edge: Edge): string[] | null {
	const place = dropPlace(keys, key, target, edge);
	if (!place) return null;
	const moved = keys.filter((k) => k !== key);
	moved.splice(place.to, 0, key);
	const head = moved.slice(0, place.to + 1);
	return [...head, ...pinned.filter((k) => !head.includes(k))];
}

export const putFirst = (pinned: string[], key: string) => [key, ...unpin(pinned, key)];
export const unpin = (pinned: string[], key: string) => pinned.filter((k) => k !== key);
