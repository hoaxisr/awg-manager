import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { TunnelListItem } from '$lib/types';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		connectivity: writable(new Map()),
		start: vi.fn(),
		stop: vi.fn(),
		remove: vi.fn(),
		updateConnectivity: vi.fn(),
		checkConnectivity: vi.fn(),
	};
});
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	return {
		tunnels: {
			connectivityMap: h.connectivity, unsettled: writable(new Set()), linkGeneration: () => 0,
			updateConnectivity: h.updateConnectivity, start: h.start, stop: h.stop, remove: h.remove,
		},
	};
});
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { checkConnectivity: h.checkConnectivity } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }));

import TunnelStatusPanel from './TunnelStatusPanel.svelte';

const row = (over: Partial<TunnelListItem> = {}): TunnelListItem => ({
	id: 't1', name: 'NL', type: 'awg', status: 'running', enabled: true, endpoint: '', address: '', backend: 'nativewg',
	lastHandshake: new Date().toISOString(),
	pingCheck: { status: 'disabled', restartCount: 0, failCount: 0, failThreshold: 3 },
	...over,
});
const show = (over: Partial<TunnelListItem> = {}, ondeleted = vi.fn()) => {
	render(TunnelStatusPanel, { props: { tunnel: row(over), ondeleted } });
	return ondeleted;
};
const toggle = () => screen.getByRole('checkbox', { name: 'NL' }) as HTMLInputElement;

beforeEach(() => {
	vi.clearAllMocks();
	h.connectivity.set(new Map([['t1', { connected: true, latency: 45 }]]));
	h.checkConnectivity.mockResolvedValue({ connected: true, latency: 12 });
	h.start.mockResolvedValue(undefined);
	h.stop.mockResolvedValue(undefined);
});

describe('TunnelStatusPanel', () => {
	it('работает: состояние, пинг; переключатель выключает', async () => {
		show();
		expect(screen.getByText('Работает').closest('.badge')!.classList.contains('state-ok')).toBe(true);
		expect(screen.getByRole('button', { name: /^Пинг NL: 45 мс/ })).toBeTruthy();
		await fireEvent.click(toggle());
		expect(h.stop).toHaveBeenCalledWith('t1');
	});

	it('адрес занят — стоящий туннель не включить', () => {
		show({ hasAddressConflict: true, status: 'stopped' });
		expect(toggle().disabled).toBe(true);
		expect(screen.getByText('адрес занят другим туннелем')).toBeTruthy();
	});

	it('адрес занят, но туннель поднят — выключается', async () => {
		show({ hasAddressConflict: true });
		expect(toggle().disabled).toBe(false);
		await fireEvent.click(toggle());
		expect(h.stop).toHaveBeenCalledWith('t1');
	});

	it('защищён: ни переключить, ни удалить, и сказано почему', () => {
		show({ locked: true });
		expect(toggle().disabled).toBe(true);
		expect((screen.getByRole('button', { name: 'Удалить' }) as HTMLButtonElement).disabled).toBe(true);
		expect(screen.getByText('Туннель защищён от изменений')).toBeTruthy();
	});

	it('связи нет — причина рядом; ручная проверка кладёт новый итог в стор', async () => {
		h.connectivity.set(new Map([['t1', { connected: false, latency: null }]]));
		show();
		expect(screen.getByText('проверка через туннель не прошла')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Проверить связь' }));
		await waitFor(() => expect(h.updateConnectivity).toHaveBeenCalledWith('t1', 0, true, 12));
	});

	it('удаление — после вопроса; на туннель ссылаются — остаёмся и показываем, кто', async () => {
		h.remove.mockRejectedValueOnce(
			Object.assign(new Error('tunnel_referenced'), { details: { deviceProxy: true, routerRules: [], routerOther: [] } }),
		);
		const ondeleted = show();
		await fireEvent.click(screen.getByRole('button', { name: 'Удалить' }));
		expect(h.remove).not.toHaveBeenCalled();
		const confirm = () => screen.getAllByRole('button', { name: 'Удалить' }).at(-1)!;
		await fireEvent.click(confirm());
		expect(await screen.findByText(/device-proxy/)).toBeTruthy();
		expect(h.remove).toHaveBeenCalledWith('t1');
		expect(ondeleted).not.toHaveBeenCalled();
	});

	it('удалён — карточка сообщает странице', async () => {
		h.remove.mockResolvedValueOnce({ success: true, verified: true });
		const ondeleted = show();
		await fireEvent.click(screen.getByRole('button', { name: 'Удалить' }));
		await fireEvent.click(screen.getAllByRole('button', { name: 'Удалить' }).at(-1)!);
		await waitFor(() => expect(ondeleted).toHaveBeenCalledOnce());
	});
});
