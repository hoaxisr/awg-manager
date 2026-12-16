// Порядок карточек «Обзора» — личное удобство браузера, хранится в localStorage.
import { get } from 'svelte/store';
import { createPersistedStore } from '$lib/stores/persisted';

export type OverviewCardId = 'tunnels' | 'system' | 'traffic' | 'routing';

export const DEFAULT_ORDER: OverviewCardId[] = ['tunnels', 'system', 'traffic', 'routing'];

/** Сохранённый порядок → валидный: чужие и повторные id выкинуты, недостающие дописаны. */
export function readOrder(raw: string | null): OverviewCardId[] {
	let parsed: unknown = null;
	try {
		parsed = raw === null ? null : JSON.parse(raw);
	} catch {
		parsed = null;
	}
	const known = Array.isArray(parsed)
		? parsed.filter((id, i): id is OverviewCardId => DEFAULT_ORDER.includes(id) && parsed.indexOf(id) === i)
		: [];
	return [...known, ...DEFAULT_ORDER.filter((id) => !known.includes(id))];
}

const store = createPersistedStore<OverviewCardId[]>('awg-manager-overview-order', {
	defaultValue: DEFAULT_ORDER,
	deserialize: readOrder,
	serialize: (v) => JSON.stringify(v),
});

export const overviewOrder = {
	subscribe: store.subscribe,
	/** Сдвиг на одну позицию (меню карточки — замена перетаскиванию на телефоне и с клавиатуры). */
	move(id: OverviewCardId, delta: -1 | 1): void {
		store.update((order) => {
			const i = order.indexOf(id);
			const j = i + delta;
			if (i < 0 || j < 0 || j >= order.length) return order;
			const next = [...order];
			[next[i], next[j]] = [next[j], next[i]];
			return next;
		});
	},
	/** Поставить id перед beforeId (null — в конец). */
	place(id: OverviewCardId, beforeId: OverviewCardId | null): void {
		if (id === beforeId) return;
		const rest = get(store).filter((x) => x !== id);
		const at = beforeId === null ? rest.length : rest.indexOf(beforeId);
		rest.splice(at < 0 ? rest.length : at, 0, id);
		store.set(rest);
	},
	reset(): void {
		store.set([...DEFAULT_ORDER]);
	},
};
