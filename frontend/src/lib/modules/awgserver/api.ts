// Запросы модуля awgserver — через общий транспорт ядра: 401 обрабатывает оболочка (MODULES.md §6).
import { apiFor } from '$lib/api/core';
import type { PeersEvent, ServerRow, ServerView } from './types';

const api = apiFor('awgserver');
const path = (id: string) => `/servers/${encodeURIComponent(id)}`;

/** `fresh` — человек открыл страницу: модуль читает интерфейсы роутера заново (B25). */
const query = (fresh: boolean) => (fresh ? '?fresh=true' : '');

export const getServers = (fresh: boolean) => api.get<ServerRow[]>(`/servers${query(fresh)}`);
export const getServer = (id: string, fresh: boolean) => api.get<ServerView>(path(id) + query(fresh));
export const setServerOn = (id: string, on: boolean) => api.post<void>(`${path(id)}/${on ? 'start' : 'stop'}`);
export const setPeerEnabled = (id: string, peer: string, enabled: boolean) =>
	api.put<void>(`${path(id)}/peers/${encodeURIComponent(peer)}`, { enabled });

/**
 * Живые данные клиентов одного сервера: подписка называет его, и модуль читает только пока она открыта
 * (B44). На обрыве не переподключается — зовёт `onend`.
 */
export const watchPeers = (id: string, on: (event: PeersEvent) => void, onend: () => void) =>
	api.sse(`${path(id)}/live`, ['awgserver.peers'], (_, data) => on(data as PeersEvent), onend);
