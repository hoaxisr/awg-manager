// Строки журналов (панели и движков) и их отбор.

export type LogTone = 'ok' | 'warn' | 'err' | 'muted';

export interface LogRow {
	key: number;
	/** Секунды Unix. */
	at: number;
	tone: LogTone;
	/** Важность словами; у строк с точкой вместо значка не нужна. */
	levelLabel?: string;
	/** Важность числом: отбор «не ниже». */
	rank: number;
	source: string;
	sourceLabel: string;
	text: string;
	/** Приписка после текста, бледно. */
	note?: string;
	/** Что ещё находится поиском. */
	also?: string[];
}

export interface LogFilter {
	query: string;
	/** Пусто — все источники. */
	source: string;
	rank: number;
}

export function pickRows<T extends LogRow>(rows: T[], { query, source, rank }: LogFilter): T[] {
	const q = query.trim().toLowerCase();
	return rows.filter(
		(r) =>
			(!source || r.source === source) &&
			r.rank >= rank &&
			(!q || [r.text, r.sourceLabel, ...(r.also ?? [])].some((s) => s.toLowerCase().includes(q))),
	);
}
