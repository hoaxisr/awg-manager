// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { deferred } from '$lib/test-utils/deferred';
import type { FircStatus } from './api';
import { fircStatus } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), disable: vi.fn(), probe: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), getStatus: h.getStatus, disable: h.disable, v1: { get: h.probe } }));

import { FircStatusStore } from './status.svelte';

let stop: (() => void) | undefined;
beforeEach(() => {
	vi.useFakeTimers();
	h.getStatus.mockResolvedValue(fircStatus());
});
afterEach(() => {
	stop?.();
	vi.useRealTimers();
	vi.resetAllMocks();
});

async function started() {
	const store = new FircStatusStore();
	stop = store.start();
	await vi.advanceTimersByTimeAsync(0);
	return store;
}

describe('FircStatusStore', () => {
	// Мутация: убрать подписку → красный.
	it('rereads on firc.status', async () => {
		const store = await started();
		h.getStatus.mockResolvedValue(fircStatus({ running: false }));
		invalidateResource('firc.status');
		await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
		expect(store.status?.running).toBe(false);
	});

	// Мутация: `latest` без сверки номера → красный.
	it('drops the late answer of an earlier read', async () => {
		const store = await started();
		const slow = deferred<FircStatus>();
		h.getStatus.mockReturnValueOnce(slow.promise).mockResolvedValue(fircStatus({ running: false }));
		void store.load();
		await store.load();
		slow.resolve(fircStatus({ running: true }));
		await vi.advanceTimersByTimeAsync(0);
		expect(store.status?.running).toBe(false);
	});

	// Мутации: спрашивать и своего владельца; любой отказ считать молчанием; любой — ответом.
	it('asks fircd only when it is a standalone service', async () => {
		h.probe.mockResolvedValue({});
		expect((await started()).daemonAnswers).toBeNull();
		expect(h.probe).not.toHaveBeenCalled();

		h.getStatus.mockResolvedValue(fircStatus({ owner: 'user' }));
		const store = new FircStatusStore();
		await store.load();
		expect(store.daemonAnswers).toBe(true);
		h.probe.mockRejectedValue(new ApiError('firc.upstream_unavailable', 'x', 502));
		await store.load();
		expect(store.daemonAnswers).toBe(false);
		h.probe.mockRejectedValue(new ApiError('firc.daemon', 'x', 500));
		await store.load();
		expect(store.daemonAnswers).toBe(true);
	});

	// Мутация: не перечитывать после действия или не хранить отказ → красный.
	it('rereads after its own action and keeps the refusal', async () => {
		const store = await started();
		const refusal = new ApiError('firc.busy', 'busy', 409);
		h.disable.mockRejectedValue(refusal);
		h.getStatus.mockResolvedValue(fircStatus({ running: false }));
		await store.act('disable');
		expect(store.status?.running).toBe(false);
		expect(store.actionError).toBe(refusal);
		expect(store.busy).toBeNull();
	});
});
