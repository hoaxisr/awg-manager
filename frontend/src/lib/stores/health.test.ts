import { describe, expect, it, vi } from 'vitest';
import { shouldReloadForInstanceSwitch } from './health';

describe('shouldReloadForInstanceSwitch', () => {
	it('returns false when previous is empty', () => {
		expect(shouldReloadForInstanceSwitch(undefined, 'b')).toBe(false);
	});

	it('returns false when next is empty', () => {
		expect(shouldReloadForInstanceSwitch('a', undefined)).toBe(false);
	});

	it('returns false when ids are equal', () => {
		expect(shouldReloadForInstanceSwitch('same', 'same')).toBe(false);
	});

	it('returns true when ids differ', () => {
		expect(shouldReloadForInstanceSwitch('a', 'b')).toBe(true);
	});
});


describe('healthMonitor cadence (F983)', () => {
	async function flush() {
		for (let i = 0; i < 5; i++) await Promise.resolve();
	}

	it('polls every 30 s while healthy, every 5 s while failing, and checks at once on demand', async () => {
		vi.useFakeTimers();
		let ok = true;
		const fetchMock = vi.fn(async () =>
			ok ? new Response(JSON.stringify({ data: {} }), { status: 200 }) : new Response('', { status: 503 })
		);
		vi.stubGlobal('fetch', fetchMock);
		vi.resetModules();
		const { healthMonitor } = await import('./health');
		try {
			healthMonitor.start();
			await flush();
			expect(fetchMock).toHaveBeenCalledTimes(1);

			await vi.advanceTimersByTimeAsync(29_000);
			expect(fetchMock).toHaveBeenCalledTimes(1);
			await vi.advanceTimersByTimeAsync(1_000);
			expect(fetchMock).toHaveBeenCalledTimes(2);

			ok = false;
			healthMonitor.check();
			await flush();
			expect(fetchMock).toHaveBeenCalledTimes(3);
			await vi.advanceTimersByTimeAsync(5_000);
			expect(fetchMock).toHaveBeenCalledTimes(4);
		} finally {
			healthMonitor.stop();
			vi.unstubAllGlobals();
			vi.useRealTimers();
		}
	});
});
