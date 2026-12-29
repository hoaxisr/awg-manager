import type { FircStatus } from './api';
import type { Group } from './groupTypes';

export function fircStatus(over: Partial<FircStatus> = {}): FircStatus {
	return { state: 'ready', version: '0.11.0-1', minVersion: '0.10.0', owner: 'awgm', running: true, op: { busy: false }, ...over };
}

export function group(id: string, over: Partial<Group> = {}): Group {
	return { id, name: id, interface: 'nwg0', enable: true, live: true, ...over };
}
