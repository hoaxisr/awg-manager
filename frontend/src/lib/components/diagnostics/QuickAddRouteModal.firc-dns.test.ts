import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { FircGroup, FircPkgState } from '$lib/types/firc';

const { api } = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return {
		api: new Proxy(fns, {
			get: (t, key: string) => (t[key] ??= vi.fn(async () => [])),
		}),
	};
});
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), info: vi.fn(), error: vi.fn() } }));

import QuickAddRouteModal from './QuickAddRouteModal.svelte';

const vpn = (over: Partial<FircGroup> = {}): FircGroup => ({
	id: 'g1', name: 'VPN', interface: 'nwg0', enable: true, rules: [], resolve: { tunnel: true, server: '' }, ...over,
});

const pkg = (state: FircPkgState) => api.fircGetStatus.mockResolvedValue({ state });

const fircOption = (id: string) => document.querySelector(`#qa-dest-select option[value="firc:${id}"]`);

beforeEach(() => {
	vi.clearAllMocks();
	pkg('ready');
});
afterEach(() => cleanup());

describe('быстрое добавление маршрута: группы AWGM Route', () => {
	it('не предлагает DNS-группу назначением для подсети', async () => {
		const groups = [vpn(), vpn({ id: 'g2', name: 'DoH', interface: 'dns', resolve: { server: 'https://9.9.9.9/dns-query' } })];
		api.fircGetGroups.mockImplementation(async () => structuredClone(groups));
		const options = async (props: { ip?: string; domain?: string }) => {
			render(QuickAddRouteModal, { props: { open: true, onclose: vi.fn(), ...props } });
			await waitFor(() => expect(fircOption('g1')).toBeTruthy());
			const has = Boolean(fircOption('g2'));
			cleanup();
			return has;
		};
		expect(await options({ ip: '9.9.9.9' })).toBe(false);
		expect(await options({ domain: 'a.example' })).toBe(true);
	});

	it('не предлагает группу со своими ответами: правило без ответа firc отвергнет', async () => {
		api.fircGetGroups.mockResolvedValue([vpn(), vpn({ id: 'g3', name: 'Hosts', interface: 'hosts' })]);
		render(QuickAddRouteModal, { props: { open: true, onclose: vi.fn(), domain: 'a.example' } });
		await waitFor(() => expect(fircOption('g1')).toBeTruthy());
		expect(fircOption('g3')).toBeNull();
	});

	it('правило уходит одним POST в группу, а не перезаписью всех групп', async () => {
		api.fircGetGroups.mockResolvedValue([vpn()]);
		api.fircAddGroupRule.mockResolvedValue(undefined);
		const onclose = vi.fn();
		render(QuickAddRouteModal, { props: { open: true, onclose, ip: '9.9.9.9' } });
		await waitFor(() => expect(fircOption('g1')).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: m.ip_inspect_quick_add_submit() }));
		await waitFor(() => expect(api.fircAddGroupRule).toHaveBeenCalledWith('g1', { type: 'subnet', rule: '9.9.9.9/32', enable: true }));
		expect(api.fircSaveGroups).not.toHaveBeenCalled();
		expect(onclose).toHaveBeenCalled();
	});

	it('пакет firc не готов — групп AWGM Route в списке нет и демон не спрашивается', async () => {
		for (const state of ['absent', 'legacy', 'unsupported'] as const) {
			pkg(state);
			api.fircGetGroups.mockResolvedValue([vpn()]);
			api.listDnsRoutes.mockResolvedValue([{ id: 'd1', name: 'DNS' }]);
			render(QuickAddRouteModal, { props: { open: true, onclose: vi.fn(), domain: 'a.example' } });
			await waitFor(() => expect(document.querySelector('#qa-dest-select option[value="dns:d1"]')).toBeTruthy());
			expect(fircOption('g1')).toBeNull();
			expect(api.fircGetGroups).not.toHaveBeenCalled();
			cleanup();
		}
	});
});
