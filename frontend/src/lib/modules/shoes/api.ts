// Запросы модуля shoes и его типы (rust/crates/awgm-mod-shoes/BEHAVIOR.md, «API and events»).
import { apiFor, coreFetch } from '$lib/api/core';
import type { Tunnel } from '$lib/api/tunnels';
import { memberKey } from './model';

const api = apiFor('shoes');

/** Участник группы; `iface` — подключение роутера, id его интерфейса (B89). */
export type Member = { tunnel: string } | { iface: string } | { proxy: string };

export type Target = 'direct' | 'block' | Member | { group: string };

export interface Rule {
	/** Название, которое дал пользователь; без него правило называется по содержимому. */
	title?: string;
	/** Условие по устройству: страница его не предлагает, но сохраняет. */
	sources: string[];
	/** Точные имена, без поддоменов. */
	domains: string[];
	domainSuffixes: string[];
	ipCidrs: string[];
	/** Теги `Model.ruleSets`. */
	ruleSets: string[];
	quic: boolean;
	target: Target;
}

export interface Group {
	tag: string;
	title?: string;
	/** Имя значка (`EntityIcon`); движок о нём не знает. */
	icon?: string;
	kind: 'selector' | 'urlTest' | 'fallback';
	members: Member[];
}

export interface RuleSet {
	tag: string;
	title?: string;
	url: string;
	format: 'srs' | 'json';
	updateInterval: string | null;
	/** Через что список скачивается: id туннеля или `iface:` и id подключения роутера; `null` — напрямую. */
	via: string | null;
}

/** Свой ответ DNS: `*.имя` — и само имя, и поддомены; действует первый подходящий. */
export interface Rewrite {
	pattern: string;
	addresses: string[];
}

export interface Model {
	rules: Rule[];
	groups: Group[];
	ruleSets: RuleSet[];
	rewrites: Rewrite[];
	dnsServers: string[];
	fakeIp: { enabled: boolean; ipv4Range: string; ipv6Range: string | null };
	suppressHttps: boolean;
	/** Где хранить копии списков; `null` — не хранить. */
	ruleCacheDir: string | null;
	/** Устройства политик доступа идут через движок целиком: чего нет в правилах — в `rest`. */
	policy: { enabled: boolean; rest: Target };
}

export interface Problem {
	code: string;
	message: string;
	/** Тег списка, если дело в одном списке. */
	list?: string | null;
}

export type UnroutedCode = 'defaultRoute' | 'private' | 'dnsServer' | 'directOverlap' | 'afterDirect' | 'source' | 'quic';

export interface Unrouted {
	/** Номер правила с нуля. */
	rule: number;
	ruleSet: string | null;
	ranges: string[];
	count: number;
	code: UnroutedCode;
	/** Правило «Напрямую», из-за которого маршрута нет: у `directOverlap` и `afterDirect`. */
	by?: number | null;
	reason: string;
}

export interface ShoesState {
	engine: { status: 'ready' | 'absent' | 'unsupported'; version: string | null; build: string | null; reason: string | null };
	missing: string[];
	/** `lock` — служба вне AWGM, занявшая маршруты; бывает и до включения. */
	right: { held: boolean; holder: string | null; lock: string | null; error: string | null };
	/** Выбор каждой группы «вручную»; есть и у выключенного движка. */
	choices: Record<string, Member>;
	listRouteLimit: number;
	running: boolean;
	/** Включение ещё идёт, даже если процесса пока нет; прежние версии модуля поля не дают. */
	starting?: boolean;
	ready: boolean;
	/** Другое — движок запустился или перечитал настройки, и прежние задержки стёрты; сравнивается только на равенство. */
	applied: number;
	interface: { id: string; kernel: string } | null;
	/** Есть и у выключенной маршрутизации. */
	clientDns: string;
	unavailableTunnels: string[];
	/** Отвечает ли Shoes на DNS самого роутера (B98); прежние версии модуля поля не дают. `reason` — см. `RedirectState`. */
	dnsRedirect?: { active: boolean; reason?: string; message?: string };
	/** `ruleList.url` — без имени, пароля и параметров запроса. */
	lastError: { code: string; message: string; ruleList: { tag: string; url: string; via: string | null } | null } | null;
	pendingRoutes: number;
	ruleLists: { tag: string; ranges: number; unrouted: number; omitted: number; routes: number; overLimit: boolean }[];
	listsOverLimit: { tag: string; routes: number }[];
	ruleListsError: Problem | null;
	/** Маршруты не такие, как нужно, и до следующего повода не пишутся; прежние версии модуля поля не дают. */
	routesError?: Problem | null;
	ruleCacheError: Problem | null;
	unrouted: Unrouted[];
	blocked: string[];
}

export interface Nodes {
	tunnels: { id: string; name: string | null; delayMs: number | null }[];
	/** Прокси с узлами, что сейчас у движка; `now` — ключ узла, по которому идёт трафик (B83). */
	proxies: { id: string; name: string; now: string | null; udpNow: string | null; nodes: { key: string; name: string; delayMs: number | null; udp: boolean; failed?: boolean }[] }[];
	groups: { tag: string; kind: Group['kind']; now: string | null; members: string[] }[];
}

export type DelayResult = { outcome: 'ok' | 'timeout' | 'failed'; delayMs?: number } | { members: Record<string, number> };

/** Туннель ядра или подключение роутера (`id` — ключ участника) — поля, нужные странице. */
export type CoreTunnel = Pick<Tunnel, 'id' | 'name' | 'enabled' | 'state' | 'reason'>;

export function getState(): Promise<ShoesState> {
	return api.get('/state');
}

export function getModel(): Promise<Model> {
	return api.get('/model');
}

/** Модель уходит как есть, вместе с ключами, которых страница не знает. Названия модуль обрезает: принятое — в `getModel`. */
export function putModel(model: Model): Promise<void> {
	return api.put('/model', model);
}

export function getNodes(): Promise<Nodes> {
	return api.get('/nodes');
}

export function enable(): Promise<void> {
	return api.post('/enable');
}

/** Прописан ли в роутере DNS shoes (B52). */
export function getRouterDns(): Promise<{ listed: boolean }> {
	return api.get('/router-dns');
}

export function disable(): Promise<void> {
	return api.post('/disable');
}

export function testDelay(target: Member | { group: string }): Promise<DelayResult> {
	return api.post('/delay', target);
}

/** Выбор в группе «вручную». */
export function select(group: string, member: Member): Promise<void> {
	return api.post('/select', { group, ...member });
}

/**
 * Во что можно направить: туннели ядра и подключения роутера, пригодные или уже выбранные (B90).
 * `fresh` — список роутера читается заново: интернет-признак и описание подключения он меняет молча.
 */
export async function listTunnels(fresh = false): Promise<CoreTunnel[]> {
	const [tunnels, ifaces] = await Promise.all([
		coreFetch<CoreTunnel[]>('/api/tunnels'),
		api.get<Pick<CoreTunnel, 'id' | 'name' | 'state'>[]>(fresh ? '/ifaces?fresh=true' : '/ifaces'),
	]);
	return [...tunnels, ...ifaces.map((x) => ({ ...x, id: memberKey({ iface: x.id }), enabled: true }))];
}
