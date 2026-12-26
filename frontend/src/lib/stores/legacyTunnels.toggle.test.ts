import { beforeEach, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({
	api: { getTunnelsAll: vi.fn(), startTunnel: vi.fn(async () => {}), stopTunnel: vi.fn(async () => {}) },
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));

import { tunnels } from './legacyTunnels';

const EMPTY = { tunnels: [], external: [], system: [] };
beforeEach(() => h.api.getTunnelsAll.mockReset());

// Переключатель туннеля показывает статус из списка: пока идёт «ожидание», он
// занят. Снять ожидание раньше свежего списка — мелькнёт прежнее положение.
it.each(['start', 'stop'] as const)('%s завершается, когда список уже перечитан', async (op) => {
	let answer = () => {};
	h.api.getTunnelsAll.mockReturnValue(new Promise((resolve) => (answer = () => resolve(EMPTY))));
	let done = false;
	const run = tunnels[op]('awg1').then(() => (done = true));
	await vi.waitFor(() => expect(h.api.getTunnelsAll).toHaveBeenCalled());
	await new Promise((r) => setTimeout(r));
	expect(done).toBe(false);
	answer();
	await run;
});

it('при открытом списке операция перечитывает его один раз', async () => {
	h.api.getTunnelsAll.mockResolvedValue(EMPTY);
	const unsubscribe = tunnels.subscribe(() => {});
	try {
		await vi.waitFor(() => expect(tunnels.peek().status).toBe('fresh'));
		h.api.getTunnelsAll.mockClear();
		await tunnels.start('awg1');
		expect(h.api.getTunnelsAll).toHaveBeenCalledTimes(1);
	} finally {
		unsubscribe();
	}
});
