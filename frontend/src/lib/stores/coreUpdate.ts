// Обновление панели (`GET /api/update`): перечитывается по подсказкам `update` и `tunnels` (от туннеля
// зависит `viaDown`), опроса нет.
import { getUpdate, type CoreUpdate } from '$lib/api/coreUpdate';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const coreUpdate = createPollingStore<CoreUpdate>(getUpdate, { staleTime: 0 });
registerStore('update', coreUpdate);
registerStore('tunnels', coreUpdate);
