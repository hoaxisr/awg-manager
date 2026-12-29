// @vitest-environment node
import { afterEach, describe, expect, it, vi } from 'vitest';
import { getRouterTunnel, listRouterTunnels, putAsc } from './routerTunnels';
import { startSpeedtest } from './speedtest';
import { testConnectivity } from './tunnels';
import { expectCorePaths } from '$lib/test-utils/corePaths';
import { emptyAsc } from '$lib/utils/confAsc';

afterEach(() => vi.unstubAllGlobals());

describe('api туннелей роутера', () => {
	it('пути и тела — как у ядра', async () => {
		const asc = emptyAsc();
		const speed = { host: 's', port: 1 };
		await expectCorePaths([
			[() => listRouterTunnels(), 'GET', '/api/router-tunnels'],
			[() => getRouterTunnel('W/1'), 'GET', '/api/router-tunnels/W%2F1'],
			[() => putAsc('W1', asc), 'PUT', '/api/router-tunnels/W1/asc', asc],
			[() => testConnectivity('W1', 'router-tunnels'), 'POST', '/api/router-tunnels/W1/test/connectivity'],
			[() => startSpeedtest('W1', speed, 'upload', 'router-tunnels'), 'POST', '/api/router-tunnels/W1/test/speed', { ...speed, direction: 'upload' }],
		]);
		expect(Object.keys(asc)).toHaveLength(16);
	});
});
