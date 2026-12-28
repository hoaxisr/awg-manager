// Журнал приложения: целиком — ручкой, дальше — потоком `log`.
import { getLogs, type Logs, type LogsEvent } from '$lib/api/logs';
import { Tailed } from './tailed.svelte';

/** Вкладка, открытая сутками, держит не больше: у ядра на все источники выходит меньше. */
const MAX = 5000;

export function merge(old: Logs, e: LogsEvent): Logs {
	// Уже в ответе ручки.
	if (e.rev <= old.rev) return old;
	const entries = e.cleared ? [] : [...old.entries];
	for (const entry of e.entries) {
		const at = entries.findIndex((x) => x.id === entry.id);
		if (at < 0) entries.unshift(entry);
		else entries[at] = entry;
	}
	return { rev: e.rev, entries: entries.slice(0, MAX) };
}

export const logs = new Tailed<Logs, LogsEvent>('log', getLogs, merge);
