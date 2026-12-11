import { afterEach, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import { api } from './client';
import { BandwidthBusyError } from './clientSingbox';

afterEach(() => vi.restoreAllMocks());

const check = (status: number) => {
	vi.spyOn(globalThis, 'fetch').mockResolvedValue(new Response(null, { status }));
	return api.singboxCheckBandwidth('member/1', new AbortController().signal);
};

it('reads 404 as an unknown server, not as an outdated engine', async () => {
	await expect(check(404)).rejects.toThrow(m.subscriptions_bandwidth_not_found());
	expect(vi.mocked(globalThis.fetch).mock.calls[0][0]).toMatch(/\/singbox\/clash\/proxies\/member%2F1\/bandwidth$/);
});

it('keeps 405 as an engine without the manual check', async () => {
	await expect(check(405)).rejects.toThrow(m.subscriptions_bandwidth_unsupported());
});

it('marks 429 as a busy engine and 503 as a failed sample', async () => {
	await expect(check(429)).rejects.toBeInstanceOf(BandwidthBusyError);
	await expect(check(503)).resolves.toBeNull();
});

it('recognizes a timeout only when the engine identifies it', async () => {
	vi.spyOn(globalThis, 'fetch')
		.mockResolvedValueOnce(Response.json({ reason: 'timeout' }, { status: 503 }))
		.mockResolvedValueOnce(Response.json({ message: 'Download check failed' }, { status: 503 }));
	const signal = new AbortController().signal;
	await expect(api.singboxCheckBandwidth('one', signal)).resolves.toBe('timeout');
	await expect(api.singboxCheckBandwidth('one', signal)).resolves.toBeNull();
});
