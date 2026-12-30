// Запросы модуля awgserver — через общий транспорт ядра: 401 обрабатывает оболочка (MODULES.md §6).
import { apiFor } from '$lib/api/core';
import type { ServerRow, ServerView } from './types';

const api = apiFor('awgserver');
const path = (id: string) => `/servers/${encodeURIComponent(id)}`;

export const getServers = () => api.get<ServerRow[]>('/servers');
export const getServer = (id: string) => api.get<ServerView>(path(id));
export const setServerOn = (id: string, on: boolean) => api.post<void>(`${path(id)}/${on ? 'start' : 'stop'}`);
export const setPeerEnabled = (id: string, peer: string, enabled: boolean) =>
	api.put<void>(`${path(id)}/peers/${encodeURIComponent(peer)}`, { enabled });
