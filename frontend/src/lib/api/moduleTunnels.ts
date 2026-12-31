// Туннели компонентов — rust/crates/awgm-core/src/tunnel/guest/view.rs. Пустое ядро не пишет.
import type { ModuleState } from '$lib/api/coreModules';
import { coreFetch } from '$lib/api/core';
import type { CheckSettings, TunnelCheck } from '$lib/api/tunnels';

export type GuestState = 'stopped' | 'connecting' | 'running' | 'reconnecting' | 'error' | 'unknown';

export interface ModuleTunnel {
	/** «x-foo:de-1». */
	id: string;
	module: string;
	moduleState: ModuleState;
	name: string;
	kind: string;
	/** Нет, пока список не читался ни разу. */
	enabled?: boolean;
	state: GuestState;
	note?: string | { ru: string; en: string };
	/** Id NDMS интерфейса. */
	interface?: string;
	/** Страница подключения в компоненте; форму адреса проверяет ядро. */
	href?: string;
	rx?: number;
	tx?: number;
	check: TunnelCheck;
}

const one = (id: string, sub: string) => `/api/module-tunnels/${encodeURIComponent(id)}${sub}`;

export const listModuleTunnels = () => coreFetch<ModuleTunnel[]>('/api/module-tunnels');
/** Принято, а не «подключился»: итог придёт состоянием. */
export const setModuleTunnelEnabled = (id: string, enabled: boolean) =>
	coreFetch<void>(one(id, '/enabled'), { method: 'POST', body: { enabled } });
export const putModuleTunnelCheck = (id: string, check: Partial<CheckSettings>) =>
	coreFetch<void>(one(id, '/check'), { method: 'PUT', body: check });
