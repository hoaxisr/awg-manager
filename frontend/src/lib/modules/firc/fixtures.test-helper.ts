import type { FircStatus } from './api';
import type { AutolistState, Candidate } from './autolistApi';
import type { Group } from './groupTypes';

export function fircStatus(over: Partial<FircStatus> = {}): FircStatus {
	return { state: 'ready', version: '0.11.0-1', minVersion: '0.10.0', owner: 'awgm', running: true, op: { busy: false }, ...over };
}

export function group(id: string, over: Partial<Group> = {}): Group {
	return { id, name: id, interface: 'nwg0', enable: true, live: true, ...over };
}

export function candidate(domain: string, over: Partial<Candidate> = {}): Candidate {
	return { domain, host: domain, why: 'reset', fails: 3, clients: ['10.0.0.2'], lastAt: 1_793_000_000, state: 'candidate', ...over };
}

export function autolistState(over: Partial<AutolistState> = {}): AutolistState {
	return {
		enabled: true,
		running: true,
		failuresDay: 0,
		addedHour: 0,
		checking: false,
		candidates: [],
		addresses: [],
		probes: { usedHour: 0, results: [] },
		...over,
	};
}
