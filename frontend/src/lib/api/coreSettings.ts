// Настройки ядра (system.md B12) и ключ API (api.md B8).
import { coreFetch } from './core';

export interface AuthSettings {
	sessionTtlHours: number;
	/** Ключ выпущен. Самого ключа ядро не отдаёт. */
	apiKey: boolean;
}

export interface ChecksSettings {
	/** Общий адрес проверки связи. */
	url: string;
}

export interface CoreSettings {
	auth: AuthSettings;
	checks: ChecksSettings;
}

export const getSettings = () => coreFetch<CoreSettings>('/api/settings');
/** Пустой адрес возвращает исходный. */
export const putChecks = (body: ChecksSettings) => coreFetch<ChecksSettings>('/api/settings/checks', { method: 'PUT', body });
export const putAuth = (body: { sessionTtlHours: number }) =>
	coreFetch<AuthSettings>('/api/settings/auth', { method: 'PUT', body });
export const issueKey = () => coreFetch<{ key: string }>('/api/auth/key', { method: 'POST' });
export const revokeKey = () => coreFetch<void>('/api/auth/key', { method: 'DELETE' });
