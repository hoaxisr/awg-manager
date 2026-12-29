import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { tunnel } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), del: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

import { NodeSpeedRun } from './nodeSpeedRun.svelte';

const T = tunnel('t');
let state: { iperf3: boolean; running?: { tunnel: string; key: string; phase: 'download' } };

beforeEach(() => {
	vi.useFakeTimers();
	state = { iperf3: true };
	h.del.mockResolvedValue({});
	h.get.mockImplementation(async () => state);
	h.post.mockImplementation(async (path: string) =>
		path === '/tunnels/preview' ? { nodes: [{ key: 'k', name: 'k', speed: { down: 7, up: 3 } }] } : { iperf3: true },
	);
});
afterEach(() => {
	vi.useRealTimers();
	vi.resetAllMocks();
});

const reads = () => h.get.mock.calls.length;
/** `fircd` назвал часть `speedtest`. */
const told = async () => {
	invalidateResource('firc.data', 'speedtest');
	await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
};

describe('замер скорости узла', () => {
	// Мутации: читать без замера или по таймеру; читать после окончания; не взять итог; брать чужой замер за свой.
	it('reads the state only while its test runs and takes the result from the preview', async () => {
		const run = new NodeSpeedRun(T);
		const close = run.watch();
		await told();
		await vi.advanceTimersByTimeAsync(5000);
		expect(reads()).toBe(1);
		state.running = { tunnel: 't', key: 'k', phase: 'download' };
		await run.start('k');
		expect(h.post).toHaveBeenCalledWith('/tunnels/speedtest', { id: 't', key: 'k' });
		await vi.advanceTimersByTimeAsync(5000);
		expect(reads()).toBe(1);
		await told();
		expect(run.phase).toBe('download');
		state.running = { tunnel: 'other', key: 'k', phase: 'download' };
		await told();
		expect(run.phase).toBeNull();
		expect(run.result).toEqual({ down: 7, up: 3 });
		const after = reads();
		await told();
		expect(reads()).toBe(after);
		close();
	});

	// Мутации: не отменять при закрытии; отменять, когда замера нет.
	it('cancels the running test with the window', async () => {
		const run = new NodeSpeedRun(T);
		run.watch()();
		expect(h.del).not.toHaveBeenCalled();
		state.running = { tunnel: 't', key: 'k', phase: 'download' };
		const close = run.watch();
		await run.start('k');
		close();
		expect(h.del).toHaveBeenCalledExactlyOnceWith('/tunnels/speedtest');
		await told();
		expect(run.phase).toBeNull();
	});

	// Мутация: проглотить отказ запуска.
	it('keeps the refusal of the start', async () => {
		h.post.mockRejectedValueOnce(new Error('busy'));
		const run = new NodeSpeedRun(T);
		await run.start('k');
		expect(run.error).toEqual(new Error('busy'));
		expect(run.phase).toBeNull();
		state.running = undefined;
		await run.stop();
		expect(h.del).toHaveBeenCalled();
	});
});
