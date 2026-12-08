import { afterEach, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import { bandwidthCheck, bandwidthSamples, checkBandwidth, stopBandwidthChecks } from './memberBandwidth.svelte';

afterEach(() => {
	bandwidthSamples.clear();
	vi.restoreAllMocks();
});

it('keeps per-server results and continues after an unreachable server', async () => {
	const probe = vi.spyOn(api, 'singboxCheckBandwidth')
		.mockResolvedValueOnce(null)
		.mockResolvedValueOnce(450);
	await checkBandwidth(['slow', 'fast']);
	expect(probe.mock.calls.map(([tag]) => tag)).toEqual(['slow', 'fast']);
	expect(bandwidthSamples.get('slow')).toEqual({ error: true });
	expect(bandwidthSamples.get('fast')).toEqual({ kbps: 450 });
});

it('preserves the last sample and stops the batch when the engine is busy', async () => {
	bandwidthSamples.set('first', { kbps: 450 });
	const notify = vi.spyOn(notifications, 'error');
	const request = vi.spyOn(globalThis, 'fetch').mockResolvedValue(new Response(null, { status: 429 }));
	await checkBandwidth(['first', 'second']);
	expect(request).toHaveBeenCalledTimes(1);
	expect(notify).toHaveBeenCalledOnce();
	expect(bandwidthSamples.get('first')).toEqual({ kbps: 450 });
	expect(bandwidthSamples.has('second')).toBe(false);
	expect(bandwidthCheck.tag).toBe('');
});

it('stops the current request and the remaining queue', async () => {
	const probe = vi.spyOn(api, 'singboxCheckBandwidth').mockImplementation((_, signal) =>
		new Promise((_, reject) => signal.addEventListener('abort', () => reject(new Error('aborted')), { once: true })));
	const run = checkBandwidth(['first', 'second']);
	expect(bandwidthCheck.tag).toBe('first');
	stopBandwidthChecks();
	await run;
	expect(probe).toHaveBeenCalledTimes(1);
	expect(bandwidthSamples.size).toBe(0);
	expect(bandwidthCheck.tag).toBe('');
});
