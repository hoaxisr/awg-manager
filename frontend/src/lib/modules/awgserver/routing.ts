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

/** `routerDns` — LAN-адрес роутера; нет — вписанный DNS всегда чужой. */
export function routingOf(modules: ModuleRow[] | null, server: Pick<ServerView, 'dns' | 'peers'>, routerDns?: string): Routing {
	if (!modules) return { kind: 'unknown' };
	const engines = modules.filter((r) => r.exclusive?.group === 'routing');
	// Право на группу держит только включённый движок (MODULES.md §2).
	const running = engines.find((r) => r.state === 'running' && r.exclusive?.holder === r.name);
	if (!running) return { kind: 'off', href: rulesPage(engines[0]) ?? '/updates' };
	const href = rulesPage(running);
	// Пустой список DNS — роутер (B20), его вписанный адрес — тоже.
	const foreign = (dns: string[]) => dns.some((a) => a !== routerDns);
	const clients = server.peers.filter((p) => foreign(p.dns)).map((p) => p.name);
	const own = foreign(server.dns) ? server.dns : [];
	return own.length || clients.length ? { kind: 'bypass', href, server: own, clients } : { kind: 'rules', href };
}
