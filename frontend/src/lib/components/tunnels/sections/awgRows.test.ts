import { describe, expect, it } from 'vitest';
import type { Tunnel } from '$lib/api/tunnels';
import { awgRows } from './awgRows';

const tunnel = (backend: Tunnel['backend'], defaultRoute: boolean) =>
	({
		id: backend,
		name: 't',
		enabled: false,
		backend,
		defaultRoute,
		interface: { awg: { h1: '1', h2: '2', h3: '3', h4: '4' } },
		peer: { endpoint: '' },
		state: 'stopped',
		rx: 0,
		tx: 0,
	}) as unknown as Tunnel;

const marked = (t: Tunnel) =>
	awgRows([t], {} as never, { busy: {}, endpointVisible: {}, moduleTitle: (n: string) => n })[0].notDefaultRoute;

describe('пометка «Не для политик доступа»', () => {
	it('только у туннеля через модуль ядра без маршрута по умолчанию', () => {
		expect(marked(tunnel('nativewg', false))).toBe(false);
		expect(marked(tunnel('kernel', false))).toBe(true);
		expect(marked(tunnel('kernel', true))).toBe(false);
	});
});
