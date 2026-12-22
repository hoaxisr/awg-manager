// Снимки списков грузит общий клиент: «нет ответа» и «роутер ответил отказом»
// человек различает, а текст отказа не теряется.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { failure } from '$lib/utils/failure';
import { servers } from './servers';
import { tunnels } from './tunnels';

const fetchMock = vi.fn();
vi.stubGlobal('fetch', fetchMock);
const json = (status: number, body: unknown) =>
	new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

afterEach(() => fetchMock.mockReset());

describe.each([
	['tunnels', tunnels],
	['servers', servers],
])('%s: список не загрузился', (_name, store) => {
	it('ответа не было — «панель не отвечает», а не «роутер вернул ошибку»', async () => {
		fetchMock.mockRejectedValue(new TypeError('Failed to fetch'));
		await store.refetch();
		expect(store.peek().status).toBe('error');
		expect(failure(store.peek().error).reason).toBe('панель не отвечает');
	});

	it('отказ с телом — причина из тела', async () => {
		fetchMock.mockImplementation(async () => json(500, { error: true, message: 'Роутер занят обновлением', code: 'BUSY' }));
		await store.refetch();
		expect(failure(store.peek().error).reason).toBe('Роутер занят обновлением');
	});

	it('внутренний текст отказа — под «Подробности»', async () => {
		fetchMock.mockImplementation(async () => json(500, { error: true, message: 'rci timeout', code: 'X' }));
		await store.refetch();
		expect(failure(store.peek().error)).toEqual({ reason: 'роутер вернул ошибку', details: 'rci timeout' });
	});
});
