// Верх карточки: связь словами и действия — только те, что ядро примет.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { Tunnel } from '$lib/api/tunnels';

const h = vi.hoisted(() => ({ remove: vi.fn(), restart: vi.fn(), error: vi.fn(), success: vi.fn() }));
vi.mock('$lib/api/tunnels', () => ({ remove: h.remove, restart: h.restart }));
vi.mock('$lib/stores/tunnels', () => ({ tunnels: {} }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/utils/setTunnelEnabled', () => ({ setTunnelEnabled: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error } }));

import TunnelStatusPanel from './TunnelStatusPanel.svelte';

const now = () => Math.floor(Date.now() / 1000);
const tunnel = (over: Partial<Tunnel> = {}) =>
	({
		id: 't1',
		name: 'WARP',
		enabled: true,
		backend: 'kernel',
		state: 'running',
		link: true,
		upSince: now() - 93_600,
		handshake: now() - 20,
		rx: 2048,
		tx: 1024,
		stale: false,
		check: { settings: { enabled: true }, state: 'ok', fails: 0, last: { at: now(), ok: true, latencyMs: 42 } },
		...over,
	}) as Tunnel;
const show = (over: Partial<Tunnel> = {}) => {
	const ondeleted = vi.fn();
	render(TunnelStatusPanel, { tunnel: tunnel(over), ondeleted });
	return ondeleted;
};
const value = (label: string) => screen.queryByText(label)?.nextElementSibling?.textContent ?? null;
const actions = () => screen.getAllByRole('button').map((b) => b.textContent!.trim());

beforeEach(() => vi.resetAllMocks());

describe('TunnelStatusPanel', () => {
	it('работает: время, связь, задержка, объём', () => {
		show();
		expect(value('На связи')).toMatch(/^1 .*02:00:0\d$/);
		expect(value('Задержка')).toContain('42');
		expect(value('Принято / передано')).toMatch(/^2.* \/ 1/);
		expect(actions()).toEqual(['Проверить связь', 'Найти неисправность', 'Измерить скорость', 'Скачать .conf с ключами', 'Перезапустить', 'Перевести на средства Keenetic', 'Удалить']);
	});

	it('выключен: ни времени, ни задержки, ни перезапуска', () => {
		show({ enabled: false, state: 'stopped', link: null });
		expect(value('На связи')).toBeNull();
		expect(value('Задержка')).toBeNull();
		expect(actions()).toEqual(['Найти неисправность', 'Скачать .conf с ключами', 'Перевести на средства Keenetic', 'Удалить']);
	});

	it('удержание — строкой под состоянием, вместе с «не применено»; нет удержания — нет строки', () => {
		const line = () => screen.queryByText(/^Исключён из/)?.textContent ?? null;
		show();
		expect(line()).toBeNull();
		cleanup();
		show({ stale: true, check: { ...tunnel().check, holds: ['Гости', 'Дети'] } });
		expect(line()).toBe('Исключён из политик «Гости», «Дети» до восстановления связи');
		expect(screen.getByText('Изменения не применены')).toBeTruthy();
	});

	it('удаление: после отказа карточка остаётся, после успеха — уходим', async () => {
		const ondeleted = show();
		const confirm = async () => {
			await fireEvent.click(screen.getByRole('button', { name: 'Удалить' }));
			const dialog = await screen.findByRole('dialog');
			await fireEvent.click([...dialog.querySelectorAll('button')].find((b) => b.textContent!.trim() === 'Удалить')!);
		};
		h.remove.mockRejectedValueOnce(new Error('роутер не отвечает'));
		await confirm();
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		expect(ondeleted).not.toHaveBeenCalled();
		h.remove.mockResolvedValue(undefined);
		await confirm();
		await waitFor(() => expect(ondeleted).toHaveBeenCalledOnce());
		expect(h.remove).toHaveBeenCalledWith('t1');
	});
});
