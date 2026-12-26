import { describe, it, expect, vi } from 'vitest';

vi.mock('$lib/api/client', () => ({ api: { getTunnelsAll: async () => (await (await fetch('/api/tunnels/all')).json()).data } }));

// F983: снимок туннелей живёт событиями; фонового опроса /api/tunnels/all нет.
describe('tunnels store', () => {
	it('fetches once on subscribe and does not poll', async () => {
		vi.useFakeTimers();
		const fetchMock = vi.fn(async (_url: string) =>
			new Response(JSON.stringify({ data: { tunnels: [], external: [], system: [] } }), { status: 200 })
		);
		vi.stubGlobal('fetch', fetchMock);
		try {
			const { tunnels } = await import('./legacyTunnels');
			const unsub = tunnels.subscribe(() => {});
			await vi.advanceTimersByTimeAsync(120_000);
			unsub();
			const calls = fetchMock.mock.calls.filter(([url]) => String(url).includes('/api/tunnels/all'));
			expect(calls).toHaveLength(1);
		} finally {
			vi.unstubAllGlobals();
			vi.useRealTimers();
		}
	});
});
