// Журнал `fircd` (swagger: types.EventsRes, DnsStatsRes, CaptureRes) за прокси модуля.
import { v1 } from './api';

export type DnsDecision =
	| 'issued'
	| 'not-covered'
	| 'no-match'
	| 'pool-refused'
	| 'passed'
	| 'blocked'
	| 'dns-only'
	| 'hosts'
	| 'https-cut';

export type DnsResolved =
	| 'upstream'
	| 'group'
	| 'fallback_unreachable'
	| 'fallback_timeout'
	| 'fallback_servfail'
	| 'fallback_refused'
	| 'fallback_sink'
	| 'health_skip'
	| 'cache'
	| 'local';

interface Numbered {
	seq: number;
	at: number;
}

export interface LogEvent extends Numbered {
	kind: 'log';
	level: 'debug' | 'info' | 'warn' | 'error';
	/** `fircd` или устройство туннеля. */
	source: string;
	message: string;
}

export interface DnsEvent extends Numbered {
	kind: 'dns';
	client?: string;
	name: string;
	qtype: string;
	rcode: string;
	decision: DnsDecision;
	resolver?: DnsResolved;
	group?: { id: string; name: string };
	/** С 0.11.0: `fakes[i]` ведёт на `reals[i]`; `more` — сколько не поместилось. */
	fakes?: string[];
	more?: number;
	/** До 0.11.0: один подменный на все настоящие. */
	fake?: string;
	reals?: string[];
}

export interface BypassEvent extends Numbered {
	kind: 'bypass';
	client?: string;
	dst: string;
	port?: number;
	proto: string;
	name?: string;
	group?: { id: string; name: string };
	repeats: number;
}

export type JournalEvent = LogEvent | DnsEvent | BypassEvent;

export interface EventsRes {
	events: JournalEvent[];
	next: number;
	/** Запуск `fircd`: после перезапуска номера идут заново. */
	boot: string;
}

export interface DnsStatsRow {
	name: string;
	queries: number;
	last: number;
	/** `null` — ни одна группа. */
	owner: { id: string; name: string; blocked: boolean } | null;
	clients: { address: string }[];
	clientsTotal: number;
}

export interface DnsStatsRes {
	enabled: boolean;
	window: number;
	now: number;
	since: number;
	queries: number;
	blocked: number;
	domains: number;
	matched: number;
	rows: DnsStatsRow[];
}

export interface CaptureRes {
	running: boolean;
	endsAt?: number;
	secondsLeft?: number;
	/** Только в ответе на запуск: без него проверку не остановить. */
	token?: string;
	last?: {
		startedAt: number;
		endedAt: number;
		ended: 'reached-end' | 'stopped' | 'failed';
		leaks: number;
		summary: string[];
	};
}

export const getEvents = (since: number) => v1.get<EventsRes>(`/system/events?since=${since}`);
export const getDnsStats = (query: { device: string[]; q: string; limit: number }) => {
	const params = new URLSearchParams({ limit: String(query.limit) });
	if (query.device.length) params.set('device', query.device.join(','));
	if (query.q) params.set('q', query.q);
	return v1.get<DnsStatsRes>(`/system/dnsstats?${params}`);
};
export const getCapture = () => v1.get<CaptureRes>('/system/capture');
export const startCapture = () => v1.post<CaptureRes>('/system/capture');
export const stopCapture = (token: string) => v1.del<CaptureRes>(`/system/capture?token=${encodeURIComponent(token)}`);
