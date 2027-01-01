// Запросы модуля awgserver — через общий транспорт ядра: 401 обрабатывает оболочка (MODULES.md §6).
import { apiFor } from '$lib/api/core';
import type { Applied, ForeignServer, NewPeer, NewServer, PeerOptions, PeerPatch, PeersEvent, ServerOptions, ServerRow, ServerSettings, ServerView } from './types';

const api = apiFor('awgserver');
const path = (id: string) => `/servers/${encodeURIComponent(id)}`;

/** `fresh` — человек открыл страницу: модуль читает интерфейсы роутера заново (B25). */
const query = (fresh: boolean) => (fresh ? '?fresh=true' : '');

export const getServers = (fresh: boolean) => api.get<ServerRow[]>(`/servers${query(fresh)}`);
export const getServer = (id: string, fresh: boolean) => api.get<ServerView>(path(id) + query(fresh));
export const setServerOn = (id: string, on: boolean) => api.post<void>(`${path(id)}/${on ? 'start' : 'stop'}`);
/** Подсказки формы: сегменты, политики, адрес для клиентов (B13). */
export const getOptions = () => api.get<ServerOptions>('/options');
export const editServer = (id: string, settings: ServerSettings) => api.put<void>(path(id), settings);
export const createServer = (server: NewServer) => api.post<{ id: string }>('/servers', server);
/** «Восстановить» и «Применить заново» — одна ручка (B26). */
export const applyServer = (id: string) => api.post<Applied>(`${path(id)}/apply`);
export const deleteServer = (id: string) => api.del<void>(path(id));
export const getForeign = () => api.get<ForeignServer[]>('/foreign');
export const adoptServer = (ndms: string) => api.post<{ id: string }>('/adopt', { ndms });
/** Принятый: запись — по тому, что стоит в Keenetic. */
export const takeServer = (id: string) => api.post<void>(`${path(id)}/take`);
/** Принятый: уходит из панели, на роутере остаётся. */
export const releaseServer = (id: string) => api.post<void>(`${path(id)}/release`);
/** Новые параметры маскировки того же режима — только ответом, без записи. */
export const generateAsc = (id: string) => api.post<ServerView['asc']>(`${path(id)}/asc/generate`);
const peerPath = (id: string, peer: string) => `${path(id)}/peers/${encodeURIComponent(peer)}`;
/** Подсказки окна клиента: свободный адрес и готовые `AllowedIPs`; `/32` DNS зависит от `dns`. */
export const getPeerOptions = (id: string, dns: string[]) =>
	api.get<PeerOptions>(`${path(id)}/peer-options${dns.length ? `?dns=${dns.map(encodeURIComponent).join(',')}` : ''}`);
export const addPeer = (id: string, peer: NewPeer) => api.post<{ id: string }>(`${path(id)}/peers`, peer);
export const editPeer = (id: string, peer: string, patch: PeerPatch) => api.put<void>(peerPath(id, peer), patch);
export const setPeerEnabled = (id: string, peer: string, enabled: boolean) => editPeer(id, peer, { enabled });
export const deletePeer = (id: string, peer: string) => api.del<void>(peerPath(id, peer));
/** Текст `.conf` с ключами (B20): показать, скопировать, скачать — и нигде не оставлять. */
export const getPeerConf = (id: string, peer: string) => api.text(`${peerPath(id, peer)}/conf`);
export const resetTraffic = (id: string, peer: string) => api.post<void>(`${peerPath(id, peer)}/traffic/reset`);

/**
 * Живые данные клиентов одного сервера: подписка называет его, и модуль читает только пока она открыта
 * (B44). На обрыве не переподключается — зовёт `onend`.
 */
export const watchPeers = (id: string, on: (event: PeersEvent) => void, onend: () => void) =>
	api.sse(`${path(id)}/live`, ['awgserver.peers'], (_, data) => on(data as PeersEvent), onend);
