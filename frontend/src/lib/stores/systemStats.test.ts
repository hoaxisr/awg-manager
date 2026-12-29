import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fakeStream } from './fakeStream';

const get = vi.fn();
vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getSystemStats: () => get() }));

import { systemStats, watchSystemStats } from './systemStats.svelte';

const body = (over = {}) => ({ cpuPercent: 7, coreUptimeSec: 1, modules: [], history: { cpu: Array(53).fill(1), memUsedKb: [], totalKb: [] }, ...over });
let stop: () => void;

beforeEach(() => {
	get.mockReset().mockResolvedValue(body());
});
afterEach(() => {
	stop();
	vi.useRealTimers();
});

describe('systemStats', () => {
	// Мутации: ждать первого события; опрос по таймеру.
	it('снимок сразу, дальше события', async () => {
		vi.useFakeTimers();
		stop = watchSystemStats();
		await vi.advanceTimersByTimeAsync(0);
		expect(systemStats.data?.history.cpu).toHaveLength(53);
		fakeStream.emit('system.stats', body({ coreUptimeSec: 4, cpuPercent: undefined }));
		expect(systemStats.data).toMatchObject({ coreUptimeSec: 4, cpuPercent: 7 });
		await vi.advanceTimersByTimeAsync(60_000);
		expect(get).toHaveBeenCalledTimes(1);
		fakeStream.emit('connected', {});
		expect(get).toHaveBeenCalledTimes(2);
	});

	// Мутация: ответ ручки кладётся поверх более свежего события.
	it('событие новее идущего чтения', async () => {
		let answer!: (v: unknown) => void;
		get.mockReturnValue(new Promise((r) => (answer = r)));
		stop = watchSystemStats();
		fakeStream.emit('system.stats', body({ coreUptimeSec: 9 }));
		answer(body({ coreUptimeSec: 2 }));
		await Promise.resolve();
		await Promise.resolve();
		expect(systemStats.data?.coreUptimeSec).toBe(9);
	});

	it('после отписки поток не слушается', () => {
		stop = watchSystemStats();
		stop();
		expect(fakeStream.size()).toBe(0);
	});
});
