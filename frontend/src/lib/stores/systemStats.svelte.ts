// Замеры «Системы»: снимок ручкой при показе и после переподключения, дальше — событием целиком.
import { onStream } from '$lib/api/events';
import { getSystemStats, type SystemStats } from '$lib/api/system';
import { Loaded } from '$lib/utils/loaded.svelte';

export const systemStats = new Loaded<SystemStats | null>(getSystemStats);

/** Читать, пока карточка на экране. Возвращает отписку. */
export function watchSystemStats(): () => void {
	const offs = [
		onStream('system.stats', (data) => {
			const next = data as SystemStats;
			// Без CPU (нет разницы двух чтений) — прежнее число, чтобы не мигать «—».
			systemStats.set({ ...next, cpuPercent: next.cpuPercent ?? systemStats.data?.cpuPercent });
		}),
		onStream('connected', () => void systemStats.reload()),
	];
	void systemStats.reload();
	return () => offs.forEach((off) => off());
}
