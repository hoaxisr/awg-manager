// «Доступ из интернета»: порты на WAN и имена KeenDNS (docs/rust/behavior/firewall.md, publications.md).
import { coreFetch } from './core';
import type { OpError } from './coreModules';

export interface PortRow {
	proto: 'tcp' | 'udp';
	port: number;
	state: 'applied' | 'not_applied' | 'removed';
	reason?: OpError;
	module: string;
}

export interface PublicationRow {
	name: string;
	/** Нет, пока KeenDNS не настроен. */
	fqdn?: string;
	state: 'applied' | 'not_applied';
	reason?: OpError;
	/** Пусто — владельцев нет, а запись роутер не дал снять. */
	routes: { pathPrefix: string; module: string; running: boolean }[];
}

export interface Publications {
	keendns: { configured: boolean; name?: string };
	/** Имя, по которому открыта сама панель. */
	panel?: Omit<PublicationRow, 'routes'>;
	items: PublicationRow[];
	/** Записи роутера, заведённые не ядром; `public: false` — открываются только из домашней сети. */
	foreign: { name: string; upstream: string; public: boolean }[];
	/** Роутер не прочитан: `keendns` и `foreign` пусты поэтому. */
	error?: OpError;
}

export const listPorts = () => coreFetch<PortRow[]>('/api/ports');

export const closePort = (proto: PortRow['proto'], port: number) =>
	coreFetch<void>(`/api/ports/${proto}/${port}`, { method: 'DELETE' });

export const listPublications = () => coreFetch<Publications>('/api/publications');

/** Проверить все имена заново и поправить записи роутера. */
export const applyPublications = () => coreFetch<Publications>('/api/publications/apply', { method: 'POST' });

/** Открыть по имени саму панель. */
export const openPanel = (name: string) =>
	coreFetch<void>(`/api/publications/${encodeURIComponent(name)}`, { method: 'PUT' });

export const removePublication = (name: string) =>
	coreFetch<void>(`/api/publications/${encodeURIComponent(name)}`, { method: 'DELETE' });
