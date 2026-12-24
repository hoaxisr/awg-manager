import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { ClientRoute } from '$lib/types';

const h = vi.hoisted(() => ({ api: { toggleClientRoute: vi.fn(async (_id: string, _enabled: boolean) => {}), listClientRoutes: vi.fn() } }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { clientRoutesStore } from '$lib/stores/routing';
import ClientRoutesTab from './ClientRoutesTab.svelte';

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

it('переключатель ждёт перечитанного списка: до него ни уведомления, ни прежнего положения без ожидания', async () => {
	const route = { id: 'r1', clientIp: '192.168.1.5', clientHostname: 'nas', tunnelId: 't1', fallback: 'drop', enabled: true } as ClientRoute;
	const success = vi.spyOn(notifications, 'success');
	h.api.listClientRoutes.mockResolvedValue([route]);
	const { container } = render(ClientRoutesTab, { props: { clientRoutes: [route], policyDevices: [], routingTunnels: [] } });
	await waitFor(() => expect(clientRoutesStore.peek().status).toBe('fresh'));

	let answer = (_rows: ClientRoute[]) => {};
	h.api.listClientRoutes.mockImplementation(() => new Promise<ClientRoute[]>((resolve) => (answer = resolve)));
	await fireEvent.click(screen.getByRole('checkbox'));
	await waitFor(() => expect(h.api.listClientRoutes).toHaveBeenCalledTimes(2));
	expect(h.api.toggleClientRoute).toHaveBeenCalledExactlyOnceWith('r1', false);
	expect(container.querySelector('.toggle-container.loading')).not.toBeNull();
	expect(success).not.toHaveBeenCalled();

	answer([{ ...route, enabled: false }]);
	await waitFor(() => expect(success).toHaveBeenCalledExactlyOnceWith(m.routing_client_vpn_off()));
	await waitFor(() => expect(container.querySelector('.toggle-container.loading')).toBeNull());
});

it('два клиента подряд: ответ по одному не снимает ожидание у другого', async () => {
	const routes = ['a', 'b'].map((id) => ({ id, clientIp: `192.168.1.${id === 'a' ? 5 : 6}`, clientHostname: id, tunnelId: 't1', fallback: 'drop', enabled: true })) as ClientRoute[];
	h.api.listClientRoutes.mockResolvedValue(routes);
	const answers = new Map<string, () => void>();
	h.api.toggleClientRoute.mockImplementation((id: string) => new Promise<void>((resolve) => answers.set(id, resolve)));
	const { container } = render(ClientRoutesTab, { props: { clientRoutes: routes, policyDevices: [], routingTunnels: [] } });
	const busy = () => [...container.querySelectorAll('.toggle-container')].map((t) => t.classList.contains('loading'));

	const [a, b] = screen.getAllByRole('checkbox');
	await fireEvent.click(a);
	await fireEvent.click(b);
	expect(busy()).toEqual([true, true]);
	answers.get('a')!();
	await waitFor(() => expect(busy()).toEqual([false, true]));
	answers.get('b')!();
	await waitFor(() => expect(busy()).toEqual([false, false]));
});

it('роутер отказал — переключатель показывает сохранённое', async () => {
	const route = { id: 'r1', clientIp: '192.168.1.5', clientHostname: 'nas', tunnelId: 't1', fallback: 'drop', enabled: true } as ClientRoute;
	h.api.listClientRoutes.mockResolvedValue([route]);
	h.api.toggleClientRoute.mockRejectedValue(new Error('занято'));
	const { container } = render(ClientRoutesTab, { props: { clientRoutes: [route], policyDevices: [], routingTunnels: [] } });
	await fireEvent.click(screen.getByRole<HTMLInputElement>('checkbox'));
	expect(h.api.toggleClientRoute).toHaveBeenCalledExactlyOnceWith('r1', false);
	await waitFor(() => expect(container.querySelector('.toggle-container.loading')).toBeNull());
	expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(true);
});
