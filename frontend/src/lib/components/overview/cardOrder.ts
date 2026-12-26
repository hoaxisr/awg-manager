// Порядок карточек «Обзора» — личное удобство браузера, хранится в localStorage:
// две колонки { left, right }, как их видно на компьютере (на телефоне — left, затем right).
// Список id открытый: модули приходят и уходят, место отсутствующего не теряется.
import { createPersistedStore } from '$lib/stores/persisted';

export type OverviewCardId = string;
export type OverviewColumn = 'left' | 'right';
export type OverviewColumns = Record<OverviewColumn, OverviewCardId[]>;

export const CORE_CARDS: readonly OverviewCardId[] = ['tunnels', 'traffic', 'system'];

export const DEFAULT_COLUMNS: OverviewColumns = { left: ['tunnels', 'traffic'], right: ['system'] };

/** Контекст сетки: список показанных карточек — ручке карточки для перестановки. */
export const GRID_IDS = Symbol('overview-grid');

const defaults = (): OverviewColumns => ({ left: [...DEFAULT_COLUMNS.left], right: [...DEFAULT_COLUMNS.right] });

/** Сохранённое → колонки. Прежний линейный порядок: чётные индексы влево, нечётные
 *  вправо (так он и выглядел). Не строки и повторы выкинуты, незнакомые id остаются. */
export function readOrder(raw: string | null): OverviewColumns {
	let parsed: unknown = null;
	try {
		parsed = raw === null ? null : JSON.parse(raw);
	} catch {
		parsed = null;
	}
	const seen = new Set<string>();
	const keep = (ids: unknown[]) =>
		ids.filter((id): id is string => {
			if (typeof id !== 'string' || seen.has(id)) return false;
			seen.add(id);
			return true;
		});
	if (Array.isArray(parsed)) {
		const linear = keep(parsed);
		return { left: linear.filter((_, i) => i % 2 === 0), right: linear.filter((_, i) => i % 2 === 1) };
	}
	if (parsed && typeof parsed === 'object' && 'left' in parsed && 'right' in parsed && Array.isArray(parsed.left) && Array.isArray(parsed.right)) {
		return { left: keep(parsed.left), right: keep(parsed.right) };
	}
	return defaults();
}

/** Колонки с новыми карточками: каждая — в ту, где показанных меньше, при равенстве в левую. */
function place(cols: OverviewColumns, present: readonly OverviewCardId[]): OverviewColumns {
	const next = { left: [...cols.left], right: [...cols.right] };
	const count = (ids: OverviewCardId[]) => ids.filter((id) => present.includes(id)).length;
	for (const id of present) {
		if (next.left.includes(id) || next.right.includes(id)) continue;
		next[count(next.left) <= count(next.right) ? 'left' : 'right'].push(id);
	}
	return next;
}

/** То, что видно: присутствующие карточки в сохранённом порядке, новые — по place. */
export function shown(cols: OverviewColumns, present: readonly OverviewCardId[]): OverviewColumns {
	const all = place(cols, present);
	const visible = (ids: OverviewCardId[]) => ids.filter((id) => present.includes(id));
	return { left: visible(all.left), right: visible(all.right) };
}

const store = createPersistedStore<OverviewColumns>('awg-manager-overview-order', {
	defaultValue: DEFAULT_COLUMNS,
	deserialize: readOrder,
	serialize: (v) => JSON.stringify(v),
});

function columnOf(cols: OverviewColumns, id: OverviewCardId): OverviewColumn {
	return cols.left.includes(id) ? 'left' : 'right';
}

/** Колонки без id (копии массивов). */
function without(cols: OverviewColumns, id: OverviewCardId): OverviewColumns {
	return { left: cols.left.filter((x) => x !== id), right: cols.right.filter((x) => x !== id) };
}

/** id — вплотную до или после карточки target в её колонке. */
function beside(cols: OverviewColumns, id: OverviewCardId, target: OverviewCardId, edge: 'before' | 'after'): OverviewColumns {
	const next = without(cols, id);
	const col = columnOf(next, target);
	next[col].splice(next[col].indexOf(target) + (edge === 'after' ? 1 : 0), 0, id);
	return next;
}

export const overviewOrder = {
	subscribe: store.subscribe,
	/** Клавиатура на ручке: ↑/↓ — внутри колонки, ←/→ — в соседнюю на ту же позицию или в конец.
	 *  linear (телефон, одна колонка: левая, затем правая) — ↑/↓ переходят стык колонок.
	 *  Позиции считаются по показанным карточкам, пишется полный список. */
	move(id: OverviewCardId, dir: 'up' | 'down' | 'left' | 'right', present: readonly OverviewCardId[], linear = false): void {
		store.update((cols) => {
			const all = place(cols, present);
			const view = shown(all, present);
			const from = columnOf(view, id);
			const i = view[from].indexOf(id);
			if (dir === 'up' || dir === 'down') {
				const neighbour = view[from][i + (dir === 'up' ? -1 : 1)];
				if (neighbour !== undefined) return beside(all, id, neighbour, dir === 'up' ? 'before' : 'after');
				const next = without(all, id);
				if (linear && from === 'left' && dir === 'down') next.right.unshift(id);
				else if (linear && from === 'right' && dir === 'up') next.left.push(id);
				else return cols;
				return next;
			}
			if (dir === from) return cols;
			const at = view[dir][i];
			if (at !== undefined) return beside(all, id, at, 'before');
			const next = without(all, id);
			next[dir].push(id);
			return next;
		});
	},
	/** Бросок: на карточку — до/после неё в её колонке; на колонку — в её конец. */
	drop(id: OverviewCardId, target: OverviewCardId | OverviewColumn, edge: 'before' | 'after', present: readonly OverviewCardId[]): void {
		if (id === target) return;
		store.update((cols) => {
			const all = place(cols, present);
			if (target !== 'left' && target !== 'right') return beside(all, id, target, edge);
			const next = without(all, id);
			next[target].push(id);
			return next;
		});
	},
	/** Умолчание ядра и модули по тому же правилу, в порядке present. */
	reset(present: readonly OverviewCardId[]): void {
		store.set(place(defaults(), present));
	},
};
