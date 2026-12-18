// Порядок карточек «Обзора» — личное удобство браузера, хранится в localStorage:
// две колонки { left, right }, как их видно на компьютере (на телефоне — left, затем right).
import { createPersistedStore } from '$lib/stores/persisted';

export type OverviewCardId = 'tunnels' | 'system' | 'traffic' | 'routing';
export type OverviewColumn = 'left' | 'right';
export type OverviewColumns = Record<OverviewColumn, OverviewCardId[]>;

const ALL: OverviewCardId[] = ['tunnels', 'system', 'traffic', 'routing'];

export const DEFAULT_COLUMNS: OverviewColumns = { left: ['tunnels', 'traffic'], right: ['system', 'routing'] };

const isCard = (v: unknown): v is OverviewCardId => ALL.includes(v as OverviewCardId);

/** Сохранённое → валидные колонки. Прежний линейный порядок: чётные индексы влево, нечётные
 *  вправо (так он и выглядел). Чужие и повторные id выкинуты, недостающие — в конец левой. */
export function readOrder(raw: string | null): OverviewColumns {
	let parsed: unknown = null;
	try {
		parsed = raw === null ? null : JSON.parse(raw);
	} catch {
		parsed = null;
	}
	let left: unknown[];
	let right: unknown[];
	if (Array.isArray(parsed)) {
		const linear = parsed.filter((id, i) => isCard(id) && parsed.indexOf(id) === i);
		left = linear.filter((_, i) => i % 2 === 0);
		right = linear.filter((_, i) => i % 2 === 1);
	} else if (parsed && typeof parsed === 'object' && 'left' in parsed && 'right' in parsed && Array.isArray(parsed.left) && Array.isArray(parsed.right)) {
		left = parsed.left;
		right = parsed.right;
	} else {
		return { left: [...DEFAULT_COLUMNS.left], right: [...DEFAULT_COLUMNS.right] };
	}
	const seen = new Set<OverviewCardId>();
	const keep = (ids: unknown[]) =>
		ids.filter((id): id is OverviewCardId => {
			if (!isCard(id) || seen.has(id)) return false;
			seen.add(id);
			return true;
		});
	const l = keep(left);
	const r = keep(right);
	return { left: [...l, ...ALL.filter((id) => !seen.has(id))], right: r };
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

export const overviewOrder = {
	subscribe: store.subscribe,
	/** Клавиатура на ручке: ↑/↓ — внутри колонки, ←/→ — в соседнюю на ту же позицию или в конец.
	 *  linear (телефон, одна колонка: левая, затем правая) — ↑/↓ переходят стык колонок. */
	move(id: OverviewCardId, dir: 'up' | 'down' | 'left' | 'right', linear = false): void {
		store.update((cols) => {
			const from = columnOf(cols, id);
			const i = cols[from].indexOf(id);
			if (dir === 'up' || dir === 'down') {
				const j = i + (dir === 'up' ? -1 : 1);
				if (linear && from === 'left' && j === cols.left.length) {
					const next = without(cols, id);
					next.right.unshift(id);
					return next;
				}
				if (linear && from === 'right' && j < 0) {
					const next = without(cols, id);
					next.left.push(id);
					return next;
				}
				if (j < 0 || j >= cols[from].length) return cols;
				const list = [...cols[from]];
				[list[i], list[j]] = [list[j], list[i]];
				return { ...cols, [from]: list };
			}
			if (dir === from) return cols;
			const next = without(cols, id);
			next[dir].splice(Math.min(i, next[dir].length), 0, id);
			return next;
		});
	},
	/** Бросок: на карточку — до/после неё в её колонке; на колонку — в её конец. */
	drop(id: OverviewCardId, target: OverviewCardId | OverviewColumn, edge: 'before' | 'after'): void {
		if (id === target) return;
		store.update((cols) => {
			const next = without(cols, id);
			if (target === 'left' || target === 'right') {
				next[target].push(id);
				return next;
			}
			const col = columnOf(next, target);
			next[col].splice(next[col].indexOf(target) + (edge === 'after' ? 1 : 0), 0, id);
			return next;
		});
	},
	reset(): void {
		store.set({ left: [...DEFAULT_COLUMNS.left], right: [...DEFAULT_COLUMNS.right] });
	},
};
