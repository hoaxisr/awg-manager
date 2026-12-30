// Идут ли клиенты сервера по правилам маршрутизации (Т1) — из списка компонентов и записи сервера.
import type { ModuleRow } from '$lib/api/coreModules';
import type { ServerView } from './types';

export type Routing =
	/** Список компонентов не прочитан. */
	| { kind: 'unknown' }
	/** Движка нет или он не работает; `href` — где его включить или поставить. */
	| { kind: 'off'; href: string }
	/** Под правилами по адресам, но не по доменам: DNS не роутер. */
	| { kind: 'bypass'; href?: string; server: string[]; clients: string[] }
	| { kind: 'rules'; href?: string };

const rulesPage = (row: ModuleRow | undefined) => row?.menu.find((i) => i.section === 'rules')?.href;

export function routingOf(modules: ModuleRow[] | null, server: Pick<ServerView, 'dns' | 'peers'>): Routing {
	if (!modules) return { kind: 'unknown' };
	const engines = modules.filter((r) => r.exclusive?.group === 'routing');
	const running = engines.find((r) => r.state === 'running');
	if (!running) return { kind: 'off', href: rulesPage(engines[0]) ?? '/updates' };
	const href = rulesPage(running);
	// Пустой список DNS — роутер (B20). Свой адрес роутера, вписанный руками, модуль не отличает:
	// LAN-адреса в API нет.
	const clients = server.peers.filter((p) => p.dns.length > 0).map((p) => p.name);
	return server.dns.length || clients.length ? { kind: 'bypass', href, server: server.dns, clients } : { kind: 'rules', href };
}
