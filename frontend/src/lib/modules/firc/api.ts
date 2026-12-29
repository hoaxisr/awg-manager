// Запросы модуля firc и его типы (rust/crates/awgm-mod-firc/BEHAVIOR.md, «API и события»).
import { apiFor } from '$lib/api/core';

const api = apiFor('firc');

type SseRest = Parameters<typeof api.sse> extends [string, ...infer R] ? R : never;

/** Доменный API `fircd` за прокси модуля: пути — от `/v1`. */
export const v1 = {
	get: <T>(p: string) => api.get<T>(`/v1${p}`),
	post: <T>(p: string, body?: unknown) => api.post<T>(`/v1${p}`, body),
	put: <T>(p: string, body?: unknown) => api.put<T>(`/v1${p}`, body),
	patch: <T>(p: string, body?: unknown) => api.patch<T>(`/v1${p}`, body),
	del: <T>(p: string) => api.del<T>(`/v1${p}`),
	sse: (p: string, ...rest: SseRest) => api.sse(`/v1${p}`, ...rest),
};

export type OpAction = 'install' | 'upgrade' | 'uninstall' | 'enable' | 'disable' | 'restart' | 'adopt' | 'return';

export interface FircStatus {
	state: 'absent' | 'ready' | 'unsupported';
	version?: string;
	minVersion: string;
	reason?: string;
	/** `user` — отдельная служба: панель только читает. */
	owner: 'user' | 'awgm';
	running: boolean;
	lastError?: string;
	op: { busy: boolean; action?: OpAction; error?: string };
}

export const getStatus = () => api.get<FircStatus>('/status');
export const adopt = () => api.post<void>('/adopt');
export const giveBack = () => api.post<void>('/return');
export const enable = () => api.post<void>('/enable');
export const disable = () => api.post<void>('/disable');
export const restart = () => api.post<void>('/restart');
/** Ручек ещё нет (задача 2 плана): кнопки включает `HAS_PACKAGE_API` в PackagePlate. */
export const install = () => api.post<void>('/install');
export const upgrade = () => api.post<void>('/upgrade');
