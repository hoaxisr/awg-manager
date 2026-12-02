import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, waitFor } from '@testing-library/svelte';
import type { FircGroup } from '$lib/types/firc';

const { api } = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return {
		api: new Proxy(fns, {
			get: (t, key: string) => (t[key] ??= vi.fn(async () => [])),
		}),
	};
});
vi.mock('$lib/api/client', () => ({ api }));

import QuickAddRouteModal from './QuickAddRouteModal.svelte';

const vpn = (over: Partial<FircGroup> = {}): FircGroup => ({
	id: 'g1', name: 'VPN', interface: 'nwg0', enable: true, rules: [], resolve: { tunnel: true, server: '' }, ...over,
});

describe('быстрое добавление маршрута: DNS-группа AWGM Route', () => {
	afterEach(() => cleanup());

	it('не предлагает DNS-группу назначением для подсети', async () => {
		const groups = [vpn(), vpn({ id: 'g2', name: 'DoH', interface: 'dns', resolve: { server: 'https://9.9.9.9/dns-query' } })];
		api.fircGetGroups.mockImplementation(async () => structuredClone(groups));
		const options = async (props: { ip?: string; domain?: string }) => {
			render(QuickAddRouteModal, { props: { open: true, onclose: vi.fn(), ...props } });
			await waitFor(() => expect(document.querySelector('#qa-dest-select option[value="firc:g1"]')).toBeTruthy());
			const has = Boolean(document.querySelector('#qa-dest-select option[value="firc:g2"]'));
			cleanup();
			return has;
		};
		expect(await options({ ip: '9.9.9.9' })).toBe(false);
		expect(await options({ domain: 'a.example' })).toBe(true);
	});
});
