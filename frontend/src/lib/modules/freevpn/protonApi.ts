// Запросы раздела ProtonVPN. Поля — по rust/crates/awgm-mod-freevpn/src/proton.rs.
import { apiFor } from '$lib/api/core';
import type { WanRef } from '$lib/api/tunnels';
import type { ApplyResult, FetchRoute, TargetMode } from './api';

const api = apiFor('freevpn');

export interface ProtonServer {
	name: string;
	/** ISO 3166-1. */
	country: string;
	/** Английское название. */
	city?: string;
	/** Процентов. */
	load: number;
	/** Из последнего замера; нет — не ответил либо не мерили. */
	pingMs?: number;
	endpoint: string;
}

export interface ProtonAccount {
	/** `free` — гостевой вход, `custom` — из файлов `.conf`. */
	source: 'free' | 'custom';
	/** Секунды Unix; 0 — срок неизвестен (`custom`). */
	certExpiresUnix: number;
	expired: boolean;
	/** После замера быстрые — первыми. */
	servers: ProtonServer[];
	serversAtUnix: number;
	/** Без сессии список и ключ не обновить. */
	hasSession: boolean;
	/** Есть подключения на прежнем ключе. */
	oldKeys?: boolean;
	/** Proton ключ больше не принимает. */
	needKey?: boolean;
}

/** Вход и новый ключ — один запрос. Путь `null` — основное подключение, нет — сохранённый; новый модуль запишет вместе с аккаунтом. */
export const connectProton = (protonApiRoute?: FetchRoute | null): Promise<ProtonAccount> => api.post('/proton/connect', { protonApiRoute });
export const importProton = (confs: string[]): Promise<ProtonAccount> => api.post('/proton/import', { confs });
export const refreshProton = (): Promise<ProtonAccount> => api.post('/proton/refresh', {});
export const pingProton = (wan: WanRef): Promise<ProtonAccount> => api.post('/proton/ping', { wan });
export const deleteProton = (): Promise<void> => api.post('/proton/delete', {});

export interface ProtonCreate {
	endpoint: string;
	colo?: string;
	mode: TargetMode;
	wan: WanRef;
	/** Менять ли сервер самому, когда связь пропала. */
	autoswap: boolean;
}

export const createProton = (req: ProtonCreate): Promise<ApplyResult> =>
	api.post('/apply', { action: 'create', provider: 'proton', ...req });

export const swapProton = (req: { targetId: string; mode: TargetMode; endpoint: string; colo?: string }): Promise<ApplyResult> =>
	api.post('/apply', { action: 'swap', provider: 'proton', ...req });
