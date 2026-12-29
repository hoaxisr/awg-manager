// Формы fircd (swagger, types.*): только то, что читают страницы.

export interface Rule {
	id: string;
	type: string;
	rule: string;
	enable: boolean;
	/** Добавлено поиском «Не открываются»: имя, для которого. */
	autolist?: string;
}

export interface GroupList {
	id: string;
	url: string;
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

export interface IfaceState {
	name: string;
	state: 'alive' | 'dead' | 'unknown';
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
