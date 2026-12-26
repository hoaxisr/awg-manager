import { api } from '$lib/api/client';
import type { AutolistStatus } from '$lib/types';
import { createPollingStore, type PollingStore } from './polling';
import { registerStore } from './storeRegistry';

async function fetchAutolistStatus(): Promise<AutolistStatus> {
	return api.getAutolistStatus();
}

/** Operational статус сателлита awgmautolist. */
export const autolistStatus: PollingStore<AutolistStatus> = createPollingStore<AutolistStatus>(
	fetchAutolistStatus,
	{ staleTime: 30_000 },
);

const REGISTRY = {
	autolistStatus: 'routing.autolistStatus',
} as const;

// Ключа в union ResourceKey нет: публикатора SSE-ресурса для внешнего
// сателлита на бэкенде нет, стор обновляется refetch после мутаций.
// Регистрация в общем реестре всё равно нужна: invalidateAll() после
// восстановления бэкенда перечитывает и его.
registerStore(REGISTRY.autolistStatus as Parameters<typeof registerStore>[0], autolistStatus);
