import { afterEach, expect, it, vi } from 'vitest';
import { fakeStream } from './fakeStream';
import { invalidateResource } from './storeRegistry';

vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it('tunnels_store_refetches_on_hint_only', async () => {
	vi.useFakeTimers();
	const fetchMock = vi.fn(async () => new Response('[]', { status: 200 }));
	vi.stubGlobal('fetch', fetchMock);
	// Импорт после подмены часов: таймер, заведённый модулем, тоже должен быть виден.
	const { tunnels } = await import('./tunnels');
	const stop = tunnels.subscribe(() => {});
	await vi.advanceTimersByTimeAsync(3_600_000);
	expect(fetchMock).toHaveBeenCalledTimes(1);
	invalidateResource('tunnels', 'changed');
	await vi.advanceTimersByTimeAsync(0);
	expect(fetchMock).toHaveBeenCalledTimes(2);
	stop();
});

// Мутации: править все туннели; брать событие без пробы; считать правку чтением → красный.
it('tunnels_store_takes_checks_from_stream', async () => {
	const row = (id: string) => ({ id, check: { state: 'waiting' } });
	const fetchMock = vi.fn(async () => new Response(JSON.stringify([row('a'), row('b')]), { status: 200 }));
	vi.stubGlobal('fetch', fetchMock);
	const { tunnels } = await import('./tunnels');
	await tunnels.refetch();
	const read = tunnels.peek().lastFetchedAt;
	const states = () => tunnels.peek().data!.map((t) => t.check.state);
	fakeStream.emit('pingcheck', { entry: { id: 'a', threshold: 3 }, check: { state: 'ok' } });
	expect(states()).toEqual(['ok', 'waiting']);
	fakeStream.emit('pingcheck', { entry: { id: 'a', threshold: 0 }, check: { state: 'paused' } });
	expect(states()).toEqual(['ok', 'waiting']);
	expect(tunnels.peek().lastFetchedAt).toBe(read);
});
