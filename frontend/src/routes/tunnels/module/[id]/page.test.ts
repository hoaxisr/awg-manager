// Карточка туннеля компонента: состояние, проверка связи (только изменённое, без `hold`), журнал.
import { beforeEach, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';

const h = vi.hoisted(() => ({ list: vi.fn(), put: vi.fn(), log: vi.fn(), success: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: h.list, putModuleTunnelCheck: h.put }));
vi.mock('$lib/api/tunnels', () => ({ getCheckLog: h.log, checkNow: vi.fn(), clearCheckLog: vi.fn() }));
vi.mock('$lib/api/system', () => ({ getTraffic: () => new Promise(() => {}) }));
vi.mock('$lib/api/coreModules', () => ({ listModules: async () => [], getCatalog: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));
vi.mock('$app/navigation', async () => (await import('$lib/test-utils/appMocks')).navigation);
vi.mock('$app/stores', async () => (await import('$lib/test-utils/appMocks')).pageStores('/tunnels/module/x-wdtt:de', 'x-wdtt:de'));

import Page from './+page.svelte';

beforeEach(() => {
	vi.resetAllMocks();
	h.list.mockResolvedValue([moduleTunnel()]);
	h.log.mockResolvedValue({ entries: [{ n: 1, id: 'x-wdtt:de', at: 1_798_450_000, ok: true, latencyMs: 57, threshold: 3 }], next: 2 });
	h.put.mockResolvedValue(undefined);
});

// Мутация: слать форму целиком с `hold: false` → красный.
it('сохранение шлёт только изменённое; «убирать из политик» нет; журнал — этого туннеля', async () => {
	render(Page);
	await screen.findByRole('heading', { level: 1, name: 'Германия' });
	expect(screen.queryByText(/Исключать из политик/)).toBeNull();
	expect(await screen.findByText('57 мс')).toBeTruthy();
	expect(h.log).toHaveBeenCalledWith('x-wdtt:de');
	await fireEvent.input(screen.getByLabelText('Проверять каждые, с'), { target: { value: '90' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
	await waitFor(() => expect(h.success).toHaveBeenCalled());
	expect(h.put.mock.calls).toEqual([['x-wdtt:de', { intervalSec: 90 }]]);
});

it('негодное значение не уходит в ядро', async () => {
	render(Page);
	await screen.findByRole('heading', { level: 1, name: 'Германия' });
	await fireEvent.input(screen.getByLabelText('Проверять каждые, с'), { target: { value: '1' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
	expect(h.put).not.toHaveBeenCalled();
});

it('туннеля нет — так и сказано', async () => {
	h.list.mockResolvedValue([]);
	render(Page);
	expect(await screen.findByText('Туннеля нет')).toBeTruthy();
});
