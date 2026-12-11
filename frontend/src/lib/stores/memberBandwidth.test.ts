import { afterEach, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import {
	BUSY_ATTEMPTS,
	BUSY_RETRY_DELAY_MS,
	bandwidthCheck,
	bandwidthSamples,
	checkBandwidth,
	stopBandwidthChecks
} from './memberBandwidth.svelte';

const busy = () => new Response(null, { status: 429 });
const rate = (kbps: number) => new Response(JSON.stringify({ kbps }), { status: 200 });

afterEach(() => {
	bandwidthSamples.clear();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

it('keeps per-server results with their time and continues after an unreachable server', async () => {
	const probe = vi.spyOn(api, 'singboxCheckBandwidth')
		.mockResolvedValueOnce(null)
		.mockResolvedValueOnce('timeout')
		.mockResolvedValueOnce(450);
	const before = Date.now();
	await checkBandwidth(['slow', 'timed-out', 'fast']);
	expect(probe.mock.calls.map(([tag]) => tag)).toEqual(['slow', 'timed-out', 'fast']);
	expect(bandwidthSamples.get('slow')).toMatchObject({ error: 'failed' });
	expect(bandwidthSamples.get('timed-out')).toMatchObject({ error: 'timeout' });
	expect(bandwidthSamples.get('fast')).toMatchObject({ kbps: 450 });
	expect(bandwidthSamples.get('fast')!.at).toBeGreaterThanOrEqual(before);
});

it('waits while an automatic round holds the engine and retries the same server', async () => {
	vi.useFakeTimers();
	const notify = vi.spyOn(notifications, 'error');
	const request = vi.spyOn(globalThis, 'fetch')
		.mockResolvedValueOnce(busy())
		.mockResolvedValueOnce(rate(900))
		.mockResolvedValueOnce(rate(1200));
	const run = checkBandwidth(['first', 'second']);
	await vi.advanceTimersByTimeAsync(BUSY_RETRY_DELAY_MS);
	await run;
	expect(request).toHaveBeenCalledTimes(3);
	expect(bandwidthSamples.get('first')).toMatchObject({ kbps: 900 });
	expect(bandwidthSamples.get('second')).toMatchObject({ kbps: 1200 });
	expect(notify).not.toHaveBeenCalled();
});

it('skips a server that stays busy, keeps its last sample and measures the rest', async () => {
	vi.useFakeTimers();
	bandwidthSamples.set('first', { kbps: 450, at: 1 });
	const notify = vi.spyOn(notifications, 'error');
	const request = vi.spyOn(globalThis, 'fetch');
	for (let i = 0; i < BUSY_ATTEMPTS; i++) request.mockResolvedValueOnce(busy());
	request.mockResolvedValueOnce(rate(700));
	const run = checkBandwidth(['first', 'second']);
	await vi.advanceTimersByTimeAsync(BUSY_RETRY_DELAY_MS * BUSY_ATTEMPTS);
	await run;
	expect(request).toHaveBeenCalledTimes(BUSY_ATTEMPTS + 1);
	expect(bandwidthSamples.get('first')).toEqual({ kbps: 450, at: 1 });
	expect(bandwidthSamples.get('second')).toMatchObject({ kbps: 700 });
	expect(notify).toHaveBeenCalledOnce();
	expect(bandwidthCheck.tag).toBe('');
});

it('stops the current request and the remaining queue without a toast', async () => {
	const notify = vi.spyOn(notifications, 'error');
	const probe = vi.spyOn(api, 'singboxCheckBandwidth').mockImplementation((_, signal) =>
		new Promise((_, reject) => signal.addEventListener('abort', () => reject(new Error('aborted')), { once: true })));
	const run = checkBandwidth(['first', 'second']);
	expect(bandwidthCheck.tag).toBe('first');
	stopBandwidthChecks();
	await run;
	expect(probe).toHaveBeenCalledTimes(1);
	expect(bandwidthSamples.size).toBe(0);
	expect(bandwidthCheck.tag).toBe('');
	expect(notify).not.toHaveBeenCalled();
});

it('stops while waiting out a busy engine', async () => {
	vi.useFakeTimers();
	const notify = vi.spyOn(notifications, 'error');
	const request = vi.spyOn(globalThis, 'fetch').mockImplementation(async () => busy());
	const run = checkBandwidth(['first']);
	await vi.advanceTimersByTimeAsync(0);
	stopBandwidthChecks();
	await run;
	expect(request).toHaveBeenCalledOnce();
	expect(notify).not.toHaveBeenCalled();
});
