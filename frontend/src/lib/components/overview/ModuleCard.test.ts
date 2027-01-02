import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import type { ModuleRow } from '$lib/api/coreModules';
import { invalidateAll, invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import ModuleCard from './ModuleCard.svelte';
import source from './ModuleCard.svelte?raw';

const fetchMock = vi.fn<typeof fetch>();
const card = (value: string, over: object = {}) => new Response(JSON.stringify({ rows: [{ label: 'Строка', value, ...over }] }));
const row = (over: Partial<ModuleRow> = {}): ModuleRow => ({
	name: 'freevpn',
	source: 'catalog',
	title: { ru: 'VPN', en: 'VPN' },
	description: { ru: '', en: '' },
	state: 'running',
	actions: [],
	menu: [],
	ui: { routes: [] },
	...over,
});
const cardCalls = () => fetchMock.mock.calls.filter(([url]) => String(url).endsWith('/card')).length;

beforeEach(() => {
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('ModuleCard: вывод', () => {
	// Мутация: вывод через `{@html}`.
	it('разметка из ответа — буквами', async () => {
		fetchMock.mockResolvedValue(card('<img src=x onerror=alert(1)>'));
		const { container } = render(ModuleCard, { row: row() });
		expect(await screen.findByText('<img src=x onerror=alert(1)>')).toBeTruthy();
		expect(container.querySelector('img')).toBeNull();
		expect(source).not.toContain('{@html');
	});

	it('строка со значком тона и ссылкой', async () => {
		fetchMock.mockResolvedValue(card('Работает', { tone: 'ok', href: '/free-vpn' }));
		const { container } = render(ModuleCard, { row: row() });
		expect((await screen.findByRole('link', { name: 'Строка' })).getAttribute('href')).toBe('/free-vpn');
		expect(container.querySelector('.badge.state-ok')?.textContent).toContain('Работает');
	});
});

describe('ModuleCard: состояния', () => {
	// Мутация: спрашивать неработающий.
	it('остановлен — не спрашивают, «Запустить» шлёт start один раз', async () => {
		fetchMock.mockImplementation(async () => new Response(null, { status: 202 }));
		render(ModuleCard, { row: row({ state: 'stopped', actions: ['start'] }) });
		expect(screen.getByText('Остановлен')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Запустить' }));
		const posts = fetchMock.mock.calls.filter(([url]) => url === '/api/modules/freevpn/start');
		expect(posts).toHaveLength(1);
		expect(posts[0][1]?.method).toBe('POST');
		expect(cardCalls()).toBe(0);
	});

	it('не запустился — причина видна', () => {
		render(ModuleCard, { row: row({ state: 'failed', reason: { code: 'refused', message: 'порт 443 занят' } }) });
		expect(screen.getByText('Компонент отказался запускаться. Обновите или переустановите его, причина — в «Журнале»')).toBeTruthy();
		expect(screen.getByText('Подробности').closest('details')!.textContent).toBe('Подробностипорт 443 занят');
		expect(screen.queryByRole('button', { name: 'Запустить' })).toBeNull();
	});

	// Мутация: спрашивать только при монтировании.
	it('запустился — читает', async () => {
		fetchMock.mockResolvedValue(card('готов'));
		const view = render(ModuleCard, { row: row({ state: 'starting' }) });
		expect(cardCalls()).toBe(0);
		await view.rerender({ row: row() });
		expect(await screen.findByText('готов')).toBeTruthy();
	});

	// Мутации: глотать отказ; негодное принимать за пустое.
	it.each([
		['отказ ядра', new Response('{"code":"unavailable","message":"компонент не работает"}', { status: 503 }), /компонент не работает/],
		['не та форма', new Response('{"rows":1}'), /негодный ответ/],
		['не JSON', new Response('<html>'), /негодный ответ/],
		['null', new Response('null'), /негодный ответ/],
		['длиннее 16 КиБ', new Response(`{"rows":[],"pad":"${'a'.repeat(17000)}"}`), /негодный ответ/],
	])('%s — текст в карточке', async (_, response, text) => {
		fetchMock.mockResolvedValue(response);
		render(ModuleCard, { row: row() });
		expect((await screen.findByRole('alert')).textContent).toMatch(text);
	});

	// Мутация: ждать без срока.
	it('молчит 5 с — «не ответил»', async () => {
		vi.useFakeTimers();
		fetchMock.mockImplementation(
			(_, init) => new Promise((_, reject) => init!.signal!.addEventListener('abort', () => reject(init!.signal!.reason))),
		);
		render(ModuleCard, { row: row() });
		await vi.advanceTimersByTimeAsync(4999);
		expect(screen.queryByRole('alert')).toBeNull();
		await vi.advanceTimersByTimeAsync(1);
		expect(screen.getByRole('alert').textContent).toMatch(/не ответил/);
	});
});

describe('ModuleCard: обновление без опроса', () => {
	// Мутации: таймер; показывать поздний ответ.
	it('инвалидация и переподключение — по запросу, поздний ответ отброшен', async () => {
		vi.useFakeTimers();
		let first!: (r: Response) => void;
		fetchMock.mockReturnValueOnce(new Promise((r) => (first = r)));
		fetchMock.mockImplementation(async () => card('новое'));
		render(ModuleCard, { row: row() });
		invalidateResource('freevpn.card');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(cardCalls()).toBe(2);
		first(card('старое'));
		await vi.advanceTimersByTimeAsync(60_000);
		expect(cardCalls()).toBe(2);
		expect(screen.getByText('новое')).toBeTruthy();
		expect(screen.queryByText('старое')).toBeNull();
		invalidateAll();
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(cardCalls()).toBe(3);
	});
});
