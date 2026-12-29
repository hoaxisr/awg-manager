// Формы обхода без сервера (swagger `fircd`, types.Desync*, types.Strategy*): только то, что читают страницы.
import type { StrategyRow } from './groupTypes';
import type { TunnelConfig } from './tunnelTypes';

export type StrategyProto = 'tcp' | 'quic';

export interface MemoryRow {
	key: string;
	proto: StrategyProto;
	/** Ведущий способ; без побед — тот, что пробовали чаще. */
	strategy?: string;
	wins: number;
	losses: number;
	/** Когда менялся, секунды Unix. */
	at: number;
	/** Только QUIC: идёт по TCP. */
	closed?: boolean;
	learning?: boolean;
	/** Только у обхода с запасным путём. */
	via?: 'desync' | 'fallback';
	/** Закреплён правилом группы; пусто — группы закрепили разное. */
	pinned?: string;
}

export interface MemoryRes {
	keys: MemoryRow[];
	/** Таблица из 32 строк заполнена: часть имён не показана. */
	full?: boolean;
}

export interface StrategyPart {
	kind: string;
	arg?: string;
}

export interface StrategyNote {
	code: string;
	arg?: string;
}

export interface Strategy extends StrategyRow {
	text?: string;
	parts?: StrategyPart[];
	notes?: StrategyNote[];
	groups?: string[];
	stats?: { won: number; tried: number; names: string[] };
}

/** Свои способы до и после встроенных. */
export interface StrategyOrder {
	above: string[];
	below: string[];
}

export interface StrategyFile {
	name: string;
	size: number;
	at: number;
	usedBy?: string[];
}

export interface Found {
	n: number;
	state: 'ok' | 'known' | 'file' | 'refused';
	proto: StrategyProto;
	name: string;
	text: string;
	parts?: StrategyPart[];
	notes?: StrategyNote[];
	/** С `known` и повтором внутри вставки. */
	same?: string;
	code?: string;
	arg?: string;
	error?: string;
}

export interface ParseRes {
	found: Found[];
	free: number;
	freeQuic: number;
}

export interface Cell {
	state: 'wait' | 'run' | 'end' | 'unsent' | 'noconn';
	opened: number;
	tried: number;
}

export interface Base {
	state: 'wait' | 'closed' | 'open' | 'silent' | 'unsent' | 'no_address' | 'no_dns';
	opened: number;
	tried: number;
}

export interface CheckSite {
	host: string;
	tcp?: Base;
	quic?: Base;
}

export interface CheckRes {
	id: number;
	state: 'idle' | 'running' | 'done' | 'stopped' | 'timeout' | 'failed' | 'uplink_changed';
	mode?: 'check' | 'find';
	done: number;
	total: number;
	leftS: number;
	/** Только у подбора: чем кончился. */
	end?: 'none' | 'enough' | 'turned' | 'silent' | 'unsent';
	found?: number;
	tunnel?: string;
	sites: CheckSite[];
	pick: number[];
	rows: { n: number; proto: StrategyProto; cells: Cell[] }[];
}

export type SearchSet = 'quick' | 'full' | 'quic';

export interface Find {
	family: number;
	ms: number;
	opened: number;
	tried: number;
	/** Пусто — такой способ уже есть. */
	name: string;
	same?: string;
	text: string;
	parts?: StrategyPart[];
}

export interface FindsRes {
	id: number;
	site: string;
	set: SearchSet | '';
	found: Find[];
}

/** Обход: `uplink` — откуда выходит его трафик. */
export type Bypass = TunnelConfig & { uplink?: { kind: 'auto' | 'iface' | 'tunnel'; ref: string } };
