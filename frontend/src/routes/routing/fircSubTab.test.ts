import { describe, expect, it } from 'vitest';
import { fircSubTab } from './fircSubTab';

describe('fircSubTab', () => {
	it.each([
		['tunnels', 'tunnels'],
		['groups', 'groups'],
		['logs', 'logs'],
		['settings', 'settings'],
		[null, 'groups'],
		['', 'groups'],
		['nope', 'groups'],
		['Tunnels', 'groups'],
	])('%s -> %s', (param, expected) => {
		expect(fircSubTab(param)).toBe(expected);
	});
});
