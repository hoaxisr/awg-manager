import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { AWGTunnel, TunnelListItem } from '$lib/types';

const h = vi.hoisted(() => ({
	api: { getWANInterfaces: vi.fn(), getAllInterfaces: vi.fn(), updateTunnel: vi.fn(), toggleDefaultRoute: vi.fn() },
	invalidate: vi.fn(),
	error: vi.fn(),
	warning: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/legacyTunnels', () => ({ tunnels: { invalidate: h.invalidate } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, warning: h.warning } }));

// jsdom не знает ResizeObserver, а он нужен раскрытому списку.
vi.stubGlobal('ResizeObserver', class {
	observe() {}
	unobserve() {}
	disconnect() {}
});

import TunnelRoutingForm from './TunnelRoutingForm.svelte';

const tunnel = { id: 't1', name: 'NL', defaultRoute: false, ispInterface: '' } as AWGTunnel;
const other = { id: 't2', name: 'DE' } as TunnelListItem;
/** Форма правит поля tunnel, поэтому он реактивный — как на странице карточки. */
function show(over: Record<string, unknown> = {}) {
	const live = $state({ ...tunnel });
	render(TunnelRoutingForm, { props: { tunnel: live, allTunnels: [{ ...other, id: 't1', name: 'NL' }, other], isOS5: true, locked: false, ...over } });
	return live;
}
const picker = () => document.querySelector<HTMLButtonElement>('[aria-haspopup="listbox"]')!;
const options = () => screen.getAllByRole('option').map((o) => o.textContent!.trim());
// Первый переключатель — все интерфейсы, второй — маршрут по умолчанию.
const toggles = () => screen.getAllByRole<HTMLInputElement>('checkbox');

beforeEach(() => {
	vi.resetAllMocks();
	h.api.getWANInterfaces.mockResolvedValue([{ name: 'ISP', label: 'Провайдер', state: 'up' }]);
	h.api.updateTunnel.mockResolvedValue({});
});

describe('TunnelRoutingForm', () => {
	it('подключения роутера и другие туннели; себя в списке нет, на OS4 туннелей нет', async () => {
		show();
		await waitFor(() => expect(h.api.getWANInterfaces).toHaveBeenCalled());
		await fireEvent.click(picker());
		await waitFor(() => expect(options()).toEqual(['Автоматически', 'Провайдер (ISP)', 'DE']));
	});

	it('на OS4 через туннель не ведём', async () => {
		show({ isOS5: false });
		await fireEvent.click(picker());
		await waitFor(() => expect(options()).toEqual(['Автоматически', 'Провайдер (ISP)']));
	});

	it('выбор сохраняется сразу; отказ — причина, прежний выбор на месте', async () => {
		show();
		await fireEvent.click(picker());
		await fireEvent.click(await screen.findByRole('option', { name: /Провайдер/ }));
		expect(h.api.updateTunnel).toHaveBeenCalledWith('t1', { ispInterface: 'ISP', ispInterfaceLabel: 'Провайдер' });
		await waitFor(() => expect(picker().textContent).toContain('Провайдер'));

		h.api.updateTunnel.mockRejectedValueOnce(new Error('Туннель занят'));
		await waitFor(() => expect(picker().disabled).toBe(false));
		await fireEvent.click(picker());
		await fireEvent.click(await screen.findByRole('option', { name: 'DE' }));
		await waitFor(() => expect(h.error.mock.calls[0]?.[0]).toMatch(/«NL»: Туннель занят$/));
		expect(picker().textContent).toContain('Провайдер');
	});

	it('сохранено, а перезапуск не удался — причина показана, новый выбор остаётся', async () => {
		h.api.updateTunnel.mockResolvedValueOnce({ startError: 'нет маршрута до ISP', warnings: ['адрес пересекается с nwg3'] });
		show();
		await fireEvent.click(picker());
		await fireEvent.click(await screen.findByRole('option', { name: /Провайдер/ }));
		await waitFor(() => expect(picker().textContent).toContain('Провайдер'));
		expect(h.warning.mock.calls).toEqual([[m.tunnel_detail_saved_not_started({ reason: 'нет маршрута до ISP' })], ['адрес пересекается с nwg3']]);
		expect(h.error).not.toHaveBeenCalled();
	});

	it('через туннель: в подписи — имя цели, без слова «Через»', async () => {
		show();
		await fireEvent.click(picker());
		await fireEvent.click(await screen.findByRole('option', { name: 'DE' }));
		expect(h.api.updateTunnel).toHaveBeenCalledWith('t1', { ispInterface: 'tunnel:t2', ispInterfaceLabel: 'DE' });
	});

	it('цель удалена — выбор виден по имени, а не «— выбрать —»', async () => {
		show({ tunnel: { ...tunnel, ispInterface: 'tunnel:t9', ispInterfaceLabel: 'FI' } });
		expect(picker().textContent).toContain('Через FI');
		await fireEvent.click(picker());
		await waitFor(() => expect(options()).toEqual(['Автоматически', 'Через FI', 'Провайдер (ISP)', 'DE']));
	});

	it('подключение по кругу — отказ словами панели, прежний выбор на месте', async () => {
		h.api.updateTunnel.mockRejectedValueOnce(Object.assign(new Error('tunnel chain cycle'), { body: { code: 'TUNNEL_CHAIN_CYCLE' } }));
		show();
		await fireEvent.click(picker());
		await fireEvent.click(await screen.findByRole('option', { name: 'DE' }));
		await waitFor(() => expect(h.error.mock.calls[0]?.[0]).toContain(m.tunnel_detail_isp_cycle()));
		expect(picker().textContent).toContain('Автоматически');
	});

	it('маршрут по умолчанию: показывает ответ роутера; отказ оставляет прежнее', async () => {
		h.api.toggleDefaultRoute.mockResolvedValueOnce({ defaultRoute: true });
		show();
		await fireEvent.click(toggles()[1]);
		await waitFor(() => expect(toggles()[1].checked).toBe(true));
		expect(h.invalidate).toHaveBeenCalled();
		h.api.toggleDefaultRoute.mockRejectedValueOnce(new Error('rci'));
		await fireEvent.click(toggles()[1]);
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		expect(toggles()[1].checked).toBe(true);
	});

	it('полный список не получен — сказано почему, переключатель вернулся', async () => {
		h.api.getAllInterfaces.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		show();
		await fireEvent.click(toggles()[0]);
		await waitFor(() => expect(h.error.mock.calls[0]?.[0]).toContain('панель не отвечает'));
		await waitFor(() => expect(toggles()[0].checked).toBe(false));
	});

	it('защищённый туннель — ничего не меняется', () => {
		show({ locked: true });
		expect(picker().disabled).toBe(true);
		expect(toggles()[1].disabled).toBe(true);
	});
});
