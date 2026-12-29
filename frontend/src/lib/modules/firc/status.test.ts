// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { deferred } from '$lib/test-utils/deferred';
import type { FircStatus } from './api';
import { fircStatus } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), disable: vi.fn(), upgrade: vi.fn(), probe: vi.fn() }));
vi.mock('./api', async (orig) => ({
	...(await orig<typeof import('./api')>()),
	getStatus: h.getStatus,
	disable: h.disable,
	upgrade: h.upgrade,
	v1: { get: h.probe },
}));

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

	const going = fircStatus({ op: { busy: true, action: 'upgrade' } });

	// Мутация: считать обрыв отказом → красный. Второй запрос не отправляется: повторов нет.
	it.each([new TypeError('Failed to fetch'), new ApiError('bad_response', 'x', 504)])(
		'a lost answer of a running operation is not a refusal: %s',
		async (lost) => {
			const store = await started();
			h.upgrade.mockRejectedValue(lost);
			h.getStatus.mockResolvedValue(going);
			await store.act('upgrade');
			expect(store.actionError).toBeNull();
			expect(store.status?.op.busy).toBe(true);
			expect(h.upgrade).toHaveBeenCalledOnce();
		},
	);

	// Мутации: забывать обрыв, не глядя на операцию; забывать любой отказ → красный.
	it('keeps the error when nothing is running, and any refusal of the module', async () => {
		const store = await started();
		const lost = new TypeError('Failed to fetch');
		h.upgrade.mockRejectedValue(lost);
		await store.act('upgrade');
		expect(store.actionError).toBe(lost);

		const refusal = new ApiError('firc.busy', 'busy', 409);
		h.upgrade.mockRejectedValue(refusal);
		h.getStatus.mockResolvedValue(going);
		await store.act('upgrade');
		expect(store.actionError).toBe(refusal);
	});

	// Мутация: не сверяться при следующем чтении → красный.
	it('forgets the lost answer once the operation is seen running', async () => {
		const store = await started();
		h.upgrade.mockRejectedValue(new TypeError('Failed to fetch'));
		h.getStatus.mockRejectedValue(new TypeError('Failed to fetch'));
		await store.act('upgrade');
		expect(store.actionError).not.toBeNull();
		h.getStatus.mockResolvedValue(going);
		await store.load();
		expect(store.actionError).toBeNull();
	});

	// Мутация: верить состоянию пакета посреди установки → красный.
	it('is not installed until the installation ends', async () => {
		h.getStatus.mockResolvedValue(fircStatus({ owner: 'user', op: { busy: true, action: 'install' } }));
		expect((await started()).status?.state).toBe('absent');
		expect(h.probe).not.toHaveBeenCalled();
	});
});
