// Формы fircd (swagger, types.*): только то, что читают страницы.

export type RuleType = 'domain' | 'namespace' | 'wildcard' | 'regex' | 'subnet' | 'subnet6' | 'dscp';

/** Способ обхода, закреплённый за правилом; без протокола — подбирает сам. */
export interface RuleStrategy {
	tcp?: string;
	quic?: string;
}

export interface Rule {
	id: string;
	type: RuleType;
	rule: string;
	enable: boolean;
	comment?: string;
	/** Только у подсетей. */
	proto?: 'tcp' | 'udp';
	ports?: string;
	/** Чем отвечать на имя: адрес или другое имя. */
	answer?: string;
	strategy?: RuleStrategy;
	/** Почему закреплённый способ сейчас не играет — словами `fircd`. */
	strategyError?: string;
	/** Добавлено поиском «Не открываются»: имя, для которого. */
	autolist?: string;
}

export interface ListSync {
	state: 'idle' | 'queued' | 'fetching' | 'error';
	error?: string;
	progress?: { stage: 'fetch'; bytes: number; total: number } | { stage: 'parse'; lines: number } | { stage: 'apply' } | null;
}

export interface GroupList {
	id: string;
	url: string;
	/** Секунд между проверками; 0 — только вручную. */
	interval?: number;
	/** `wan`, `group`, туннель FIRC или `iface:<имя>`. */
	fetchVia?: string;
	/** Когда список менялся, секунды Unix; 0 — ещё ни разу. */
	lastUpdate?: number;
	rulesTotal?: number;
	/** У группы своих ответов: правил без ответа. */
	unanswered?: number;
	sync?: ListSync;
}

/** Правило готового списка: меняются только вид и выключатель. */
export type ListRule = Pick<Rule, 'id' | 'type' | 'rule' | 'enable' | 'answer'>;

export interface ListRulesPage {
	total: number;
	matched: number;
	rules: ListRule[];
}

export interface DeviceSelector {
	allow?: string[];
	deny?: string[];
}

export interface GroupResolve {
	tunnel?: boolean;
	server?: string;
	fallback?: boolean;
}

export interface GroupResolver {
	source: 'group' | 'firmware' | 'desync-default' | 'none' | 'off';
	servers: string[];
	health?: { resting: boolean; since: number; fallbacks: number; total: number; window: number };
}

export interface IfaceState {
	name: string;
	state: 'alive' | 'dead' | 'unknown';
	/** С какого времени, секунды Unix; 0 — за интерфейсом не следят. */
	since?: number;
	error?: string;
	/** Открывается ли через него адрес проверки группы. */
	check?: 'opens' | 'blocked' | 'unknown' | 'unchecked';
}

export interface Group {
	id: string;
	name: string;
	/** Имя или список по предпочтению, до четырёх; `block`, `hosts`, `dns`, `blackhole` — только по одному. */
	interface: string | string[];
	enable: boolean;
	icon?: string;
	block?: 'null' | 'nxdomain' | 'refused';
	devices?: DeviceSelector;
	resolve?: GroupResolve;
	resolver?: GroupResolver;
	/** Страница, по которой видно, что сервис открывается. */
	check?: string;
	/** Один адрес Cloudflare на всю группу. */
	cloudflare?: boolean;
	/** Без `with_rules` их нет. */
	rules?: Rule[];
	lists?: GroupList[];
	/** Что выбрано сейчас. */
	active?: string;
	interfaces?: IfaceState[];
	live?: boolean;
	liveReason?: 'disabled' | 'not-enabled' | 'dns-down' | 'no-interface' | 'tunnel-down' | 'not-written';
}

export interface Iface {
	id: string;
	/** Описание туннеля или интерфейса. */
	name?: string;
	ndmsName?: string;
	role?: 'tunnel' | 'wan' | 'lan' | 'other';
}

export interface Tunnel {
	id: string;
	device: string;
	description: string;
	/** Обход без сервера. */
	desync?: boolean;
}

export interface TunnelState {
	id: string;
	/** Узлы, по которым идёт трафик. */
	active?: string[];
	nodes?: unknown[];
}

export interface Host {
	name: string;
	ip: string;
	ip6?: string[];
	mac: string;
	active: boolean;
}

export interface Hosts {
	hosts: Host[];
	/** Клиенты WireGuard с именем. */
	peers?: Pick<Host, 'name' | 'ip' | 'ip6'>[];
}

export interface Policy {
	name: string;
	description?: string;
	devices: number;
}

/** Способ обхода; без `id` — файл, который не удалось прочесть. */
export interface StrategyRow {
	id: string;
	kind: 'none' | 'golden' | 'silver' | 'quic' | 'user';
	name: string;
	proto?: 'tcp' | 'quic';
	error?: string;
	code?: string;
	/** К чему относится `code`. */
	arg?: string;
}

/** Каталог готовых списков: `url` — с `{}` на месте имени набора. */
export interface Catalog {
	sources: { id: string; url: string; names: string[] }[];
}
