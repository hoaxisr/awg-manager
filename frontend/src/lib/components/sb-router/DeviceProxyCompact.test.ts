import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { GENERAL_RULES_OUTBOUND } from '$lib/types';
import type { DeviceProxyInstance, DeviceProxyRuntime } from '$lib/types';

const api = vi.hoisted(() => ({
	listDeviceProxyInstances: vi.fn(),
	getDeviceProxyInstanceRuntime: vi.fn(),
	getDeviceProxyListenChoices: vi.fn(async () => null),
	listDeviceProxyOutbounds: vi.fn(async () => []),
}));
vi.mock('$lib/api/client', () => ({ api }));

import DeviceProxyCompact from './DeviceProxyCompact.svelte';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { deviceProxyStates } from '$lib/stores/deviceProxyStates';

const kids: DeviceProxyInstance = {
	id: 'kids',
	name: 'Kids',
	enabled: true,
	listenAll: true,
	listenInterface: '',
	port: 1100,
	auth: { enabled: false, username: '', password: '' },
	selectedOutbound: 'agg-eu',
};

function backend(instance: Partial<DeviceProxyInstance>, runtime: Partial<DeviceProxyRuntime> = {}) {
	api.listDeviceProxyInstances.mockResolvedValue([{ ...kids, ...instance }]);
	api.getDeviceProxyInstanceRuntime.mockResolvedValue({
		alive: true,
		activeTag: 'agg-eu',
		defaultTag: 'agg-eu',
		...runtime,
	});
}

describe('DeviceProxyCompact обновляется по событиям', () => {
	beforeEach(async () => {
		backend({});
		await deviceProxyStates.refetch();
		render(DeviceProxyCompact, { props: { bare: true } });
		await screen.findByText('active');
	});

	it('выключенный из-за пропавшего выхода прокси показывает причину', async () => {
		backend({ enabled: false, selectedOutbound: '', missingOutbound: 'Европа' }, { alive: false });
		invalidateResource('deviceproxy.config');

		await screen.findByText('выход «Европа» пропал — прокси выключен, выберите другой');
		expect(screen.queryByText('active')).toBeNull();
	});

	it('«по общим правилам» без маршрутизации помечен как прямой', async () => {
		backend(
			{ selectedOutbound: GENERAL_RULES_OUTBOUND },
			{ activeTag: '', degradedOutbound: GENERAL_RULES_OUTBOUND, fallbackTag: 'direct' },
		);
		invalidateResource('deviceproxy.runtime');

		await screen.findByText('маршрутизация sing-box выключена — идёт напрямую');
		expect(screen.getByText('По общим правилам')).toBeTruthy();
	});
});
