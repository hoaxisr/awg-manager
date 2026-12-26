import { afterEach, expect, it, vi } from 'vitest';
import { invalidateResource } from './storeRegistry';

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
