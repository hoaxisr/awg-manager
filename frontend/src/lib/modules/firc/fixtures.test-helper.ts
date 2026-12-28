import type { FircStatus } from './api';

export function fircStatus(over: Partial<FircStatus> = {}): FircStatus {
	return { state: 'ready', version: '0.11.0-1', minVersion: '0.10.0', owner: 'awgm', running: true, op: { busy: false }, ...over };
}
