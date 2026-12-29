// Поиск сайтов, которые не открываются (`fircd`, swagger: types.AutolistRes) и его настройки.
import { v1 } from './api';
import * as fircd from './settingsApi';

export interface Candidate {
	/** Что будет добавлено. */
	domain: string;
	/** Что именно не открылось. */
	host: string;
	why: 'no-answer' | 'reset' | 'freeze' | 'no-connect';
	/** 0 — зависание, которое ещё не проверено. */
	fails: number;
	clients: string[];
	lastAt: number;
	state: 'candidate' | 'checking' | 'added' | 'off';
}

/** Адрес, до которого устройство не дошло, не спросив имя у роутера. */
export interface Address {
	address: string;
	outcome: 'failed' | 'bypass';
	proto: 'tcp' | 'udp';
	port: number;
	ptr: string;
	name: string;
	fails: number;
	clients: string[];
	lastAt: number;
	/** Группы, в которые его можно добавить; выбранная для поиска — первой. */
	groups: string[];
}

export interface AutolistState {
	enabled: boolean;
	running: boolean;
	whyOff?: string;
	wanWarning?: string;
	failuresDay: number;
	addedHour: number;
	/** Идёт перепроверка добавленных. */
	checking: boolean;
	candidates: Candidate[];
	addresses: Address[];
	probes: { usedHour: number; results: { host: string; verdict: string }[] };
}

export interface AutolistSettings {
	enabled: boolean;
	mode: 'candidates' | 'add';
	/** Пусто — не выбрана. */
	group: string;
	exclude: string[];
}

export const getAutolist = () => v1.get<AutolistState>('/system/autolist');

export async function getSettings(): Promise<AutolistSettings> {
	const { settings } = await fircd.getSettings();
	return {
		enabled: settings['app.autolist.enabled'] === true,
		mode: settings['app.autolist.mode'] === 'add' ? 'add' : 'candidates',
		group: String(settings['app.autolist.group'] ?? ''),
		exclude: (settings['app.autolist.exclude'] as string[] | undefined) ?? [],
	};
}

export const putSetting = <K extends keyof AutolistSettings>(key: K, value: AutolistSettings[K]) =>
	fircd.putSettings({ [`app.autolist.${key}`]: value });

const candidate = (domain: string) => `/system/autolist/candidates/${encodeURIComponent(domain)}`;
export const addCandidate = (domain: string) => v1.post<unknown>(`${candidate(domain)}/add`);
export const dismissCandidate = (domain: string) => v1.post<unknown>(`${candidate(domain)}/dismiss`);
export const probeHost = (host: string) => v1.post<unknown>('/system/autolist/probe', { host });
export const recheckAdded = () => v1.post<unknown>('/system/autolist/check');
export const dismissAddress = ({ address, proto, port }: Address) =>
	v1.post<unknown>(`/system/autolist/addresses/${encodeURIComponent(address)}/dismiss`, { proto, port });

export const deleteRule = (group: string, rule: string) => v1.del<unknown>(`/groups/${group}/rules/${rule}?save=true`);

/** Правило на один адрес. */
export const cidrOf = (address: string) => `${address}/${address.includes(':') ? 128 : 32}`;

export const addRule = (group: string, rule: { type: string; rule: string; proto?: string; ports?: string; comment?: string }) =>
	v1.post<unknown>(`/groups/${group}/rules?save=true`, { ...rule, enable: true });

/** Правило на один адрес и порт. */
export const addAddressRule = (group: string, a: Pick<Address, 'address' | 'proto' | 'port' | 'name' | 'ptr'>) =>
	addRule(group, {
		type: a.address.includes(':') ? 'subnet6' : 'subnet',
		rule: cidrOf(a.address),
		proto: a.proto,
		ports: String(a.port),
		comment: a.name || a.ptr,
	});
