// Найденное подбором: по семействам, лучшее — первым.
import type { Find } from './desyncTypes';

export interface Family {
	family: number;
	/** Лучшее — первое. */
	rows: Find[];
}

export function familiesOf(found: Find[]): Family[] {
	const best = [...found].sort((a, b) => b.opened - a.opened || a.ms - b.ms);
	const families = new Map<number, Find[]>();
	for (const f of best) families.set(f.family, [...(families.get(f.family) ?? []), f]);
	return [...families].map(([family, rows]) => ({ family, rows }));
}

/** Отмечены сами лучшие из трёх семейств, которых ещё нет. */
export const picked = (families: Family[]): Set<string> =>
	new Set(
		families
			.map((f) => f.rows[0])
			.filter((f) => !f.same)
			.slice(0, 3)
			.map((f) => f.text),
	);
