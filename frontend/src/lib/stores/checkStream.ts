// Каждую проверку приносит поток `pingcheck` — туннелей ядра и туннелей компонентов одним потоком.
import { onStream } from '$lib/api/events';
import type { CheckEvent, TunnelCheck } from '$lib/api/tunnels';
import type { PollingStore } from './polling';

export function followChecks<T extends { id: string; check: TunnelCheck }>(store: PollingStore<T[]>): void {
	onStream('pingcheck', (data) => {
		const { entry, check } = data as CheckEvent;
		// Пробы не было — новое состояние туннеля несёт список; одна проверка без него разошлась бы с ним.
		if (entry.threshold > 0) store.patch((all) => all.map((t) => (t.id === entry.id ? { ...t, check } : t)));
	});
}
