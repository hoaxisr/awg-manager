import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const goto = vi.hoisted(() => {
	// Стор темы читает matchMedia уже при импорте, jsdom его не знает.
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
	return vi.fn();
});
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router:2222/tunnels/awg10?tab=routing'), params: { id: 'awg10' } }) };
});
vi.mock('$app/navigation', () => ({ goto, beforeNavigate: () => {} }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { tunnels } from '$lib/stores/tunnels';
import type { AWGTunnel } from '$lib/types';
import { load } from './+page';
import Page from './+page.svelte';

const REASON = 'нет маршрута до eth3';
const tunnel = {
	id: 'awg10', name: 'NL', type: 'awg', status: '', enabled: true, defaultRoute: false, state: 'running', backend: 'nativewg',
	interface: { address: '10.0.0.2/32', mtu: 1280 },
	peer: { publicKey: 'pub', endpoint: '198.51.100.1:51820', allowedIPs: ['0.0.0.0/0'], persistentKeepalive: '25' },
} as unknown as AWGTunnel;

const spies = {
	warning: vi.spyOn(notifications, 'warning'),
	success: vi.spyOn(notifications, 'success'),
	error: vi.spyOn(notifications, 'error'),
};

async function open() {
	vi.spyOn(api, 'getTunnel').mockResolvedValue(structuredClone(tunnel));
	vi.spyOn(api, 'getSystemInfo').mockRejectedValue(new Error('нет'));
	vi.spyOn(api, 'listTunnels').mockResolvedValue([]);
	vi.spyOn(api, 'getWANInterfaces').mockResolvedValue([{ name: 'eth3', label: 'Резерв', state: 'up' }] as never);
	const data = (await load({} as never)) as never;
	render(Page, { props: { data } });
	await screen.findByRole('button', { name: m.tunnel_edit_header_save_restart() });
}

beforeEach(() => vi.clearAllMocks());

describe('страница туннеля: правка сохранена, а перезапуск не удался (F1082)', () => {
	async function pickWan(response: Partial<AWGTunnel>) {
		const update = vi.spyOn(api, 'updateTunnel').mockResolvedValue({ ...tunnel, ...response });
		await open();
		await fireEvent.click(await screen.findByText(m.tunnel_detail_isp_auto()));
		await fireEvent.click(await screen.findByText(/Резерв/));
		await waitFor(() => expect(update).toHaveBeenCalledWith('awg10', expect.objectContaining({ ispInterface: 'eth3' })));
		await new Promise((r) => setTimeout(r, 20));
	}

	it('смена подключения: причина показана, выбор остаётся', async () => {
		await pickWan({ startError: REASON });
		expect(spies.warning.mock.calls).toEqual([[m.tunnel_detail_saved_not_started({ reason: REASON })]]);
		expect(spies.error).not.toHaveBeenCalled();
		expect(screen.getByText(/Резерв/)).toBeTruthy();
	});

	it('смена подключения удалась — предупреждения нет', async () => {
		await pickWan({});
		expect(spies.warning).not.toHaveBeenCalled();
	});

	it('«Сохранить и перезапустить»: видно, что правка сохранена', async () => {
		vi.spyOn(tunnels, 'update').mockResolvedValue(tunnel);
		vi.spyOn(tunnels, 'restart').mockRejectedValue(new Error(REASON));
		await open();
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_header_save_restart() }));
		await waitFor(() => expect(spies.warning).toHaveBeenCalledWith(m.tunnel_detail_saved_not_started({ reason: REASON })));
		expect(spies.error).not.toHaveBeenCalled();
		expect(spies.success).not.toHaveBeenCalled();
	});

	it('«Сохранить и перезапустить»: предупреждения о правке показаны', async () => {
		vi.spyOn(tunnels, 'update').mockResolvedValue({ ...tunnel, warnings: ['адрес пересекается с nwg3'] });
		const restart = vi.spyOn(tunnels, 'restart').mockResolvedValue();
		await open();
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_header_save_restart() }));
		await waitFor(() => expect(spies.success).toHaveBeenCalledWith(m.tunnel_detail_saved_restarted()));
		expect(spies.warning.mock.calls).toEqual([['адрес пересекается с nwg3']]);
		expect(restart).toHaveBeenCalledWith('awg10');
	});

	it('отказ самой правки — ошибка, а не «сохранено»', async () => {
		vi.spyOn(tunnels, 'update').mockRejectedValue(new Error('занят'));
		await open();
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_header_save_restart() }));
		await waitFor(() => expect(spies.error).toHaveBeenCalled());
		expect(spies.warning).not.toHaveBeenCalled();
	});
});
