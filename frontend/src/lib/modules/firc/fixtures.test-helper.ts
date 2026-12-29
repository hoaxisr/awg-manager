import type { FircStatus } from './api';
import type { Group, GroupList, Rule } from './groupTypes';

export function fircStatus(over: Partial<FircStatus> = {}): FircStatus {
	return { state: 'ready', version: '0.11.0-1', minVersion: '0.10.0', owner: 'awgm', running: true, op: { busy: false }, ...over };
}

export function group(id: string, over: Partial<Group> = {}): Group {
	return { id, name: id, interface: 'nwg0', enable: true, live: true, ...over };
}

export const rule = (text: string, over: Partial<Rule> = {}): Rule => ({ id: text, type: 'namespace', rule: text, enable: true, ...over });

export const list = (id: string, over: Partial<GroupList> = {}): GroupList => ({
	id,
	url: `https://lists.example/${id}.srs`,
	interval: 86400,
	fetchVia: 'wan',
	lastUpdate: 0,
	rulesTotal: 0,
	sync: { state: 'idle' },
	...over,
});
