// Сохранение конфигурации роутера: тело — rust/crates/awgm-core/src/http/router_save.rs, оно же поток `router.save`.
import { coreFetch } from '$lib/api/core';

export interface RouterSave {
	state: 'idle' | 'pending' | 'saving' | 'failed';
	/** Только у `failed`. */
	error?: string;
}

export const getRouterSave = () => coreFetch<RouterSave>('/api/router/save');
/** Ответ приходит сразу, итог — потоком. */
export const saveRouter = () => coreFetch<void>('/api/router/save', { method: 'POST' });
