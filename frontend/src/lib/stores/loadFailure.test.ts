// Снимки списков грузит общий клиент: «нет ответа» и «роутер ответил отказом»
// человек различает, а текст отказа не теряется.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { failure } from '$lib/utils/failure';
import { pingCheckStatus } from './pingcheck';
import {
	accessPoliciesStore,
	clientRoutesStore,
	policyDevicesStore,
	policyInterfacesStore,
	routingTunnelsStore,
} from './routing';
import { saveStatus } from './saveStatus';
import { servers } from './servers';
import { systemInfo } from './system';
import { tunnels } from './legacyTunnels';

const fetchMock = vi.fn();
vi.stubGlobal('fetch', fetchMock);
const json = (status: number, body: unknown) =>
	new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

afterEach(() => fetchMock.mockReset());

describe.each([
	['tunnels', tunnels],
	['servers', servers],
	['pingcheck', pingCheckStatus],
	['saveStatus', saveStatus],
	['systemInfo', systemInfo],
	['accessPolicies', accessPoliciesStore],
	['policyDevices', policyDevicesStore],
	['policyInterfaces', policyInterfacesStore],
	['clientRoutes', clientRoutesStore],
	['routingTunnels', routingTunnelsStore],
])('%s: список не загрузился', (_name, store) => {
	it('ответа не было — «панель не отвечает», а не «роутер вернул ошибку»', async () => {
		fetchMock.mockRejectedValue(new TypeError('Failed to fetch'));
		await store.refetch();
		expect(store.peek().status).toBe('error');
		expect(failure(store.peek().error).reason).toBe('панель не отвечает');
	});

	it('отказ с телом — причина из тела', async () => {
		fetchMock.mockImplementation(async () => json(500, { error: true, message: 'Роутер занят обновлением', code: 'BUSY' }));
		await store.refetch();
		expect(failure(store.peek().error).reason).toBe('Роутер занят обновлением');
	});

	it('внутренний текст отказа — под «Подробности»', async () => {
		fetchMock.mockImplementation(async () => json(500, { error: true, message: 'rci timeout', code: 'X' }));
		await store.refetch();
		expect(failure(store.peek().error)).toEqual({ reason: 'роутер вернул ошибку', details: 'rci timeout' });
	});
});

describe.each([
	['/api/pingcheck/status', pingCheckStatus, { enabled: true, tunnels: null }],
	['/api/routing/access-policies', accessPoliciesStore, null],
	['/api/routing/policy-devices', policyDevicesStore, null],
	['/api/routing/policy-interfaces', policyInterfacesStore, null],
	['/api/routing/client-routes', clientRoutesStore, null],
	['/api/routing/tunnels', routingTunnelsStore, null],
])('%s', (url, store, data) => {
	it('null вместо списка — пустой список, а не сбой', async () => {
		fetchMock.mockImplementation(async () => json(200, { success: true, data }));
		await store.refetch();
		expect(fetchMock.mock.calls.map(([u]) => u)).toEqual([url]);
		expect(store.peek()).toMatchObject({ status: 'fresh', data: [] });
	});
});
