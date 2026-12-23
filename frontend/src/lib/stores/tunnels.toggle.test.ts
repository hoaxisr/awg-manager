import { expect, it, vi } from 'vitest';

vi.mock('$lib/api/client', () => ({ api: { startTunnel: vi.fn(async () => {}), stopTunnel: vi.fn(async () => {}) } }));

import { tunnels } from './tunnels';

// Переключатель карточки показывает статус из списка: пока идёт «ожидание», он
// выключен. Снять ожидание раньше свежего списка — мелькнёт прежнее положение.
it.each(['start', 'stop'] as const)('%s завершается, когда список уже перечитан', async (op) => {
	let answer = () => {};
	const fetchMock = vi.fn(
		() =>
			new Promise<Response>((resolve) => {
				answer = () => resolve(Response.json({ data: { tunnels: [], external: [], system: [] } }));
			}),
	);
	vi.stubGlobal('fetch', fetchMock);
	try {
		let done = false;
		const run = tunnels[op]('awg1').then(() => (done = true));
		await vi.waitFor(() => expect(fetchMock).toHaveBeenCalled());
		await new Promise((r) => setTimeout(r));
		expect(done).toBe(false);
		answer();
		await run;
	} finally {
		vi.unstubAllGlobals();
	}
});

it('при открытом списке операция перечитывает его один раз', async () => {
	const fetchMock = vi.fn(async () => Response.json({ data: { tunnels: [], external: [], system: [] } }));
	vi.stubGlobal('fetch', fetchMock);
	const unsubscribe = tunnels.subscribe(() => {});
	try {
		await vi.waitFor(() => expect(tunnels.peek().status).toBe('fresh'));
		fetchMock.mockClear();
		await tunnels.start('awg1');
		expect(fetchMock).toHaveBeenCalledTimes(1);
	} finally {
		unsubscribe();
		vi.unstubAllGlobals();
	}
});
