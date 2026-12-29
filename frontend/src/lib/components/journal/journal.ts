// Записи журнала на языке пользователя: источник, текст, отбор, файл.
import type { LogEntry, LogLevel } from '$lib/api/logs';
import { m } from '$lib/i18n';
import { formatLogTime } from '$lib/utils/format';
import { pickRows, type LogRow } from './logRows';

/** Источник записи: у строк ядра — чем они занимались, у модуля — `m:<имя>`. */
const AREAS = { tunnel: 'tunnels', ndms: 'router', module: 'components' } as const;
const CORE = { panel: m.logs_source_panel, tunnels: m.logs_source_tunnels, router: m.logs_source_router, components: m.logs_source_components };
const LEVELS = {
	I: { rank: 0, tone: 'ok', label: m.logs_info },
	W: { rank: 1, tone: 'warn', label: m.logs_warn },
	E: { rank: 2, tone: 'err', label: m.logs_error },
} as const;

/** Имена туннелей по id и названия компонентов по имени. */
export interface Names {
	tunnels: Map<string, string>;
	modules: Map<string, string>;
}

export interface JournalRow extends LogRow {
	entry: LogEntry;
}

function sourceOf({ source, area }: LogEntry): string {
	if (source !== 'core') return `m:${source}`;
	return AREAS[area as keyof typeof AREAS] ?? 'panel';
}

/** Начало записи «<что> <id>: » — имя туннеля или компонента: id роутеру и файлу, имя — человеку. */
const readable = (text: string, { tunnels, modules }: Names): string =>
	text.replace(/^\S+ ([\w-]+): /, (whole, id: string) => {
		const name = tunnels.get(id) ?? modules.get(id);
		return name === undefined ? whole : `${name}: `;
	});

export function toRow(entry: LogEntry, names: Names): JournalRow {
	const source = sourceOf(entry);
	const label = source in CORE ? CORE[source as keyof typeof CORE]() : (names.modules.get(entry.source) ?? entry.source);
	const level = LEVELS[entry.level];
	return {
		entry,
		key: entry.id,
		at: entry.at,
		tone: level.tone,
		levelLabel: level.label(),
		rank: level.rank,
		source,
		sourceLabel: label,
		text: readable(entry.text, names),
		note: entry.count > 1 ? m.logs_repeated({ count: entry.count - 1, time: formatLogTime(entry.lastAt) }) : undefined,
		// Id из файла или журнала роутера тоже находится.
		also: [entry.text],
	};
}

/** Источники, от которых есть записи: сначала ядро, потом компоненты по названию. */
export function sources(rows: JournalRow[]): { value: string; label: string }[] {
	const seen = new Map(rows.map((r) => [r.source, r.sourceLabel]));
	const core = Object.entries(CORE).filter(([k]) => seen.has(k));
	const modules = [...seen].filter(([k]) => !(k in CORE)).sort((a, b) => a[1].localeCompare(b[1]));
	return [...core.map(([value, label]) => ({ value, label: label() })), ...modules.map(([value, label]) => ({ value, label }))];
}

/** `level` — не ниже этой важности; `source` — пусто значит все. */
export const pick = (rows: JournalRow[], { query, source, level }: { query: string; source: string; level: LogLevel }): JournalRow[] =>
	pickRows(rows, { query, source, rank: LEVELS[level].rank });

/** «2026-12-28 16:08:41» по часам браузера: такой порядок сортируется. */
const stamp = (sec: number) => new Date(sec * 1000).toLocaleString('sv');

/** Файл: строки как их написало ядро, старые первыми. */
export function toFile(entries: LogEntry[]): string {
	return [...entries]
		.reverse()
		.map(({ at, lastAt, count, level, source, area, text }) => {
			const repeated = count > 1 ? ` (×${count}, ${stamp(lastAt)})` : '';
			return `${stamp(at)} ${level} ${area ? `${source}/${area}` : source}: ${text}${repeated}\n`;
		})
		.join('');
}
