// Окно «Скорость»: без iperf3 — что поставить; замер — с выбранного сервера.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ ping: vi.fn(), get: vi.fn(), start: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/api/tunnels', () => ({ testConnectivity: h.ping }));
vi.mock('$lib/api/speedtest', () => ({ getSpeedtest: h.get, startSpeedtest: h.start, cancelSpeedtest: vi.fn() }));

import { share } from './SpeedGauge.svelte';
import { SERVERS, serverOptions } from './servers';
import TunnelSpeedModal from './TunnelSpeedModal.svelte';

const show = () => render(TunnelSpeedModal, { tunnel: { id: 't1', name: 'WARP' }, onclose: vi.fn() });
const button = (name: string) => screen.getByRole('button', { name });

beforeEach(() => {
	vi.resetAllMocks();
	h.ping.mockResolvedValue({ ok: true, latencyMs: 41 });
});

describe('TunnelSpeedModal', () => {
	it('нет iperf3: команда и повторная проверка', async () => {
		h.get.mockResolvedValue({ available: false });
		show();
		await waitFor(() => expect(screen.getByText(/opkg install iperf3/)).toBeTruthy());
		expect(screen.queryByRole('button', { name: 'Начать' })).toBeNull();
		h.get.mockResolvedValue({ available: true });
		await fireEvent.click(button('Проверить ещё раз'));
		await waitFor(() => expect(button('Начать')).toBeTruthy());
	});

	it('замер — с выбранного сервера; отказ виден, можно ещё раз', async () => {
		h.get.mockResolvedValue({ available: true });
		h.start.mockRejectedValue(new Error('замер скорости уже идёт'));
		show();
		await waitFor(() => button('Начать'));
		await fireEvent.click(screen.getByRole('button', { name: /Сервер замера/ }));
		await fireEvent.click(screen.getByRole('option', { name: 'Финляндия, Hostkey' }));
		await fireEvent.click(button('Начать'));
		await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('замер скорости уже идёт'));
		expect(h.start).toHaveBeenCalledWith('t1', { host: 'spd-fisrv.hostkey.com', port: 5201 }, 'download', 'tunnels');
		expect(button('Ещё раз')).toBeTruthy();
	});
});

describe('шкала и серверы', () => {
	it('деления через равные промежутки, между ними — пропорционально', () => {
		expect([0, 1, 1000, 5000].map(share)).toEqual([0, 1 / 7, 1, 1]);
		expect(share(75)).toBeCloseTo(4.5 / 7);
	});

	it('подписи серверов не повторяются', () => {
		const labels = serverOptions('ru').map((o) => o.label);
		expect(new Set(labels).size).toBe(SERVERS.length);
	});

	it('перебирают не больше десяти портов', () => {
		const ports = SERVERS.map((s) => s.last! - s.port + 1);
		expect([Math.min(...ports), Math.max(...ports)]).toEqual([1, 10]);
	});
});
