// Туннели ядра. Перечитываются только по подсказке `tunnels`: состояние, rx, tx и рукопожатие — из
// ответа, потока трафика нет.
import { list, type Tunnel } from '$lib/api/tunnels';
import { followChecks } from './checkStream';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const tunnels = createPollingStore<Tunnel[]>(list, { staleTime: 5_000 });

registerStore('tunnels', tunnels);
followChecks(tunnels);
