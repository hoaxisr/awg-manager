import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard'));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import { event } from '$lib/test-utils/coreStream';
import { row, router } from './pages.test-helper';
import ServersPage from './ServersPage.svelte';

const LIST = [
	row({ mode: '3.1', online: 2, endpoint: 'home.example.net:51820' }),
	row({ id: 's-2', name: 'Гости', address: '10.10.0.1', peers: 3, state: 'missing' }),
	row({ id: 's-3', name: 'Офис', address: '10.9.0.1', peers: 2, state: 'mismatch' }),
	row({ id: 's-4', name: 'Склад', address: '10.11.0.1', peers: 0, state: 'stopped' }),
];

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

async function open(list: unknown = LIST) {
	const server = router({ '/servers': list });
	render(ServersPage);
	await vi.advanceTimersByTimeAsync(0);
	return server;
}
const line = (name: string) => screen.getByRole('link', { name }).closest('tr')!;

describe('список серверов (B44)', () => {
	it('строки: адрес, состояние, клиенты и ссылка на сервер', async () => {
		await open();
		expect(screen.getByRole('link', { name: 'Дом' }).getAttribute('href')).toBe('/servers/wireguard/s-1');
		const home = line('Дом').textContent!.replace(/\s+/g, ' ');
		for (const text of ['10.8.0.1/24', 'AmneziaWG 3.1', 'Работает', 'на связи 2 из 4', 'home.example.net:51820'])
			expect(home).toContain(text);
		expect(line('Гости').textContent).toContain('Нет на роутере');
		expect(line('Гости').textContent).toContain('клиентов 3');
		// Восстанавливают на странице сервера: там виден итог.
		expect(within(line('Гости')).getByRole('link', { name: 'Восстановить' }).getAttribute('href')).toBe('/servers/wireguard/s-2');
		expect(within(line('Дом')).queryByRole('link', { name: 'Восстановить' })).toBeNull();
		expect(line('Офис').textContent).toContain('Не совпадает');
		expect(screen.getByText('Серверов: 4. Работает 1.')).toBeTruthy();
	});

	it('восстановить нечем — ссылки «Восстановить» нет', async () => {
		await open([row({ state: 'missing', restorable: false })]);
		expect(screen.queryByRole('link', { name: 'Восстановить' })).toBeNull();
	});

	it('без того, что модуль пока не отдаёт, колонки адреса нет', async () => {
		await open([row()]);
		expect(screen.queryByRole('columnheader', { name: 'Адрес для клиентов' })).toBeNull();
		expect(line('Дом').textContent).toContain('клиентов 4');
		expect(line('Дом').textContent).not.toContain('AmneziaWG');
	});

	it('выключатель строки шлёт stop и start своего сервера', async () => {
		const { sent } = await open();
		const toggle = (name: string) => within(line(name)).getByRole<HTMLInputElement>('checkbox');
		expect([toggle('Дом').checked, toggle('Офис').checked, toggle('Склад').checked, toggle('Гости').disabled]).toEqual([
			true,
			true,
			false,
			true,
		]);
		await fireEvent.input(toggle('Дом'), { target: { checked: false } });
		await vi.advanceTimersByTimeAsync(0);
		await fireEvent.input(toggle('Склад'), { target: { checked: true } });
		await vi.advanceTimersByTimeAsync(0);
		expect(sent).toEqual([
			['POST', '/servers/s-1/stop', undefined],
			['POST', '/servers/s-4/start', undefined],
		]);
	});

	it('инвалидация перечитывает список', async () => {
		const server = await open();
		server.gets['/servers'] = [row({ name: 'Дача' })];
		await event('awgserver.servers');
		expect(screen.getByRole('link', { name: 'Дача' })).toBeTruthy();
	});

	it('роутер не ответил — «Неизвестно» с причиной, переключатель заперт и не «выключен» (B25)', async () => {
		await open([row({ state: 'unknown', reason: { code: 'ndms_timeout', message: 'NDMS не ответил' } })]);
		expect(line('Дом').textContent).toContain('Неизвестно');
		expect(line('Дом').textContent).toContain('NDMS не ответил');
		const toggle = within(line('Дом')).getByRole<HTMLInputElement>('checkbox');
		expect([toggle.disabled, toggle.indeterminate]).toEqual([true, true]);
		expect(screen.getByText('Серверов: 1.')).toBeTruthy();
	});

	it('fresh — только при открытии', async () => {
		const server = await open();
		await event('awgserver.servers');
		expect(server.asked.filter((p) => p !== '/foreign')).toEqual(['/servers?fresh=true', '/servers']);
	});

	it('серверов нет — пустое состояние с кнопкой', async () => {
		await open([]);
		expect(screen.getByText('Серверов пока нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить сервер' })).toBeTruthy();
		expect(screen.queryByRole('table')).toBeNull();
	});
});
