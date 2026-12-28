// Туннели ядра. Перечитываются только по подсказке `tunnels`: состояние, rx, tx и рукопожатие — из
// ответа, потока трафика нет. Каждую проверку приносит поток `pingcheck`.
import { onStream } from '$lib/api/events';
import { list, type CheckEvent, type Tunnel } from '$lib/api/tunnels';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const tunnels = createPollingStore<Tunnel[]>(list, { staleTime: 5_000 });

registerStore('tunnels', tunnels);

onStream('pingcheck', (data) => {
	const { entry, check } = data as CheckEvent;
	// Пробы не было — новое состояние туннеля несёт список; одна проверка без него разошлась бы с ним.
	if (entry.threshold > 0) tunnels.patch((all) => all.map((t) => (t.id === entry.id ? { ...t, check } : t)));
});
