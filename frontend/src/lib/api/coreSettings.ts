// Настройки ядра (system.md B12) и ключ API (api.md B8).
import { coreFetch } from './core';

export interface AuthSettings {
	sessionTtlHours: number;
	/** Ключ выпущен. Самого ключа ядро не отдаёт. */
	apiKey: boolean;
}

export const getSettings = () => coreFetch<{ auth: AuthSettings }>('/api/settings');
export const putAuth = (body: { sessionTtlHours: number }) =>
	coreFetch<AuthSettings>('/api/settings/auth', { method: 'PUT', body });
export const issueKey = () => coreFetch<{ key: string }>('/api/auth/key', { method: 'POST' });
export const revokeKey = () => coreFetch<void>('/api/auth/key', { method: 'DELETE' });
