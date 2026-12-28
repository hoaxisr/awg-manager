// Записи журнала на языке пользователя: источник, текст, отбор, файл.
import type { LogEntry, LogLevel } from '$lib/api/logs';
import { m } from '$lib/i18n';

/** Источник записи: у строк ядра — чем они занимались, у модуля — `m:<имя>`. */
const AREAS = { tunnel: 'tunnels', ndms: 'router', module: 'components' } as const;
const CORE = { panel: m.logs_source_panel, tunnels: m.logs_source_tunnels, router: m.logs_source_router, components: m.logs_source_components };
const RANK: Record<LogLevel, number> = { I: 0, W: 1, E: 2 };

/** Имена туннелей по id и названия компонентов по имени. */
export interface Names {
	tunnels: Map<string, string>;
	modules: Map<string, string>;
}

export interface JournalRow {
	entry: LogEntry;
	source: string;
	sourceLabel: string;
	text: string;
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
	return { entry, source, sourceLabel: label, text: readable(entry.text, names) };
}

/** Источники, от которых есть записи: сначала ядро, потом компоненты по названию. */
export function sources(rows: JournalRow[]): { value: string; label: string }[] {
	const seen = new Map(rows.map((r) => [r.source, r.sourceLabel]));
	const core = Object.entries(CORE).filter(([k]) => seen.has(k));
	const modules = [...seen].filter(([k]) => !(k in CORE)).sort((a, b) => a[1].localeCompare(b[1]));
	return [...core.map(([value, label]) => ({ value, label: label() })), ...modules.map(([value, label]) => ({ value, label }))];
}

/** `level` — не ниже этой важности; `source` — пусто значит все. */
export function pick(rows: JournalRow[], { query, source, level }: { query: string; source: string; level: LogLevel }): JournalRow[] {
	const q = query.trim().toLowerCase();
	return rows.filter(
		(r) =>
			(!source || r.source === source) &&
			RANK[r.entry.level] >= RANK[level] &&
			// Id из файла или журнала роутера тоже находится.
			(!q || [r.text, r.entry.text, r.sourceLabel].some((s) => s.toLowerCase().includes(q)))
	);
}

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
