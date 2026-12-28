// @vitest-environment node
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as api from './tunnels';
import type { Tunnel } from './tunnels';

// Образец ядра: его же сверяет `tunnel_json_matches_contract_example` (awgm-proto).
const sample = readFileSync(new URL('../../../../rust/crates/awgm-proto/testdata/tunnel.json', import.meta.url), 'utf-8');

afterEach(() => vi.unstubAllGlobals());

describe('api/tunnels', () => {
	// Новое поле ядра роняет toEqual, поле без места в типе — `npm run check`.
	it('tunnel_types_cover_core_fields', () => {
		const want: Tunnel = {
			id: 't-7f3k2q',
			name: 'Work',
			enabled: true,
			backend: 'kernel',
			defaultRoute: false,
			wan: { iface: 'PPPoE0' },
			publicKey: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=',
			interface: {
				addresses: ['10.8.0.2/32'],
				mtu: 1280,
				dns: [],
				awg: { qlen: 0, jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, s3: 0, s4: 0, h1: '1', h2: '2', h3: '3', h4: '4', i1: '<b 0x01>' },
			},
			peer: {
				publicKey: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
				endpoint: 'vpn.example:51820',
				allowedIps: ['0.0.0.0/0'],
				persistentKeepalive: '25',
			},
			link: { ndms: 'OpkgTun3', kernel: 'opkgtun3' },
			state: 'running',
			activeWan: 'PPPoE0',
			endpoint: '203.0.113.5:51820',
			handshake: 1797800000,
			upSince: 1797700000,
			rx: 0,
			tx: 0,
			stale: false,
			check: {
				settings: { enabled: true, method: 'warp', target: '', intervalSec: 30, failThreshold: 3, excludeColos: ['DME'] },
				state: 'down',
				fails: 4,
				failingSince: 1797799910,
				target: 'http://cp.cloudflare.com/cdn-cgi/trace',
				last: { at: 1797800000, ok: false, latencyMs: 41, colo: 'DME', loc: 'RU', cause: 'skipped_place', error: 'выход в пропускаемом городе' },
			},
		};
		expect(JSON.parse(sample)).toEqual(want);
	});

	it('requests go to the core paths', async () => {
		const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => new Response('{}', { status: 200 }));
		vi.stubGlobal('fetch', fetchMock);
		const calls: [() => Promise<unknown>, string, string, unknown?][] = [
			[() => api.list(), 'GET', '/api/tunnels'],
			[() => api.get('t/1'), 'GET', '/api/tunnels/t%2F1'],
			[() => api.create({ name: 'n', backend: 'kernel', defaultRoute: false, wan: 'auto', conf: 'c' }), 'POST', '/api/tunnels', { name: 'n', backend: 'kernel', defaultRoute: false, wan: 'auto', conf: 'c' }],
			[() => api.edit('t1', { name: 'n' }), 'PUT', '/api/tunnels/t1', { name: 'n' }],
			[() => api.remove('t1'), 'DELETE', '/api/tunnels/t1'],
			[() => api.start('t1'), 'POST', '/api/tunnels/t1/start'],
			[() => api.stop('t1'), 'POST', '/api/tunnels/t1/stop'],
			[() => api.restart('t1'), 'POST', '/api/tunnels/t1/restart'],
			[() => api.exportConf('t1'), 'POST', '/api/tunnels/t1/conf'],
			[() => api.testConnectivity('t1'), 'POST', '/api/tunnels/t1/test/connectivity'],
			[() => api.checks(), 'GET', '/api/pingcheck'],
			[() => api.checkNow('t1'), 'POST', '/api/pingcheck/run', { id: 't1' }],
			[() => api.checkNow(), 'POST', '/api/pingcheck/run', {}],
			[() => api.kmod(), 'GET', '/api/kmod'],
			[() => api.wan(), 'GET', '/api/wan'],
			[() => api.system(), 'GET', '/api/system'],
		];
		for (const [call, method, url, body] of calls) {
			fetchMock.mockClear();
			await call();
			const [u, init] = fetchMock.mock.calls[0];
			expect([init?.method, u, init?.body && JSON.parse(init.body as string)]).toEqual([method, url, body]);
		}
	});
});
