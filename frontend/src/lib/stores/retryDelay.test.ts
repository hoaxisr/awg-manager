import { expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { updateProgress as u, singboxInstallProgress as progress } from './singboxInstall';

it('retains a scheduled retry and cancels its expiry on completion', () => {
	vi.useFakeTimers();
	try {
		progress.ingest({ op: 'update', phase: 'retry', total: 6, downloaded: 3, retryDelayMs: 300000 });
		vi.advanceTimersByTime(299000);
		expect(get(progress)?.downloaded).toBe(3);
		progress.ingest({ op: 'update', phase: 'done', total: 0, downloaded: 0 });
		vi.advanceTimersByTime(2001);
		expect(get(progress)).toBeNull();
		progress.ingest({ op: 'update', phase: 'retry', total: 0, downloaded: 0 });
		vi.advanceTimersByTime(150001);
		expect(get(progress)).toBeNull();
	} finally {
		progress.clear();
		vi.useRealTimers();
	}
});

it('reconciles retries with the server and ignores stale replies', async () => {
	vi.useFakeTimers();
	try {
		const retry = { op: 'update', phase: 'retry', total: 6, downloaded: 3 } as const;
		progress.ingest(retry);
		progress.onConnect(async () => true);
		await vi.advanceTimersByTimeAsync(150001);
		expect(get(progress)).toEqual(retry);
		progress.onConnect(async () => false);
		progress.ingest({ ...retry, downloaded: 4 });
		await vi.advanceTimersByTimeAsync(1);
		expect(get(progress)?.downloaded).toBe(4);
		progress.onConnect(async () => false);
		await vi.advanceTimersByTimeAsync(1);
		expect(get(progress)).toBeNull();
	} finally {
		progress.clear();
		vi.useRealTimers();
	}
});

it('replaces silent operations and ignores a late terminal event', async () => {
	vi.useFakeTimers();
	try {
		const prior = {
			op: 'install',
			operationId: 'old',
			sequence: 2,
			phase: 'download',
			downloaded: 1,
			total: 4,
		} as const;
		const next = { ...prior, operationId: 'next', downloaded: 3 };
		progress.onConnect(async () => ({ installBusy: true, progress: next }));
		progress.ingest(prior);
		await vi.advanceTimersByTimeAsync(150001);
		progress.ingest({ ...prior, sequence: 4, phase: 'done' });
		progress.ingest({ ...next, sequence: 1, downloaded: 0 });
		expect(get(progress)).toEqual(next);
	} finally {
		progress.clear();
		vi.useRealTimers();
	}
});

it('offline expiry then server reconnect', async () => {
	vi.useFakeTimers();
	const f = { operationId: 'A', sequence: 1, op: 'install', phase: 'download', downloaded: 1, total: 8 } as const;
	progress.ingest(f);
	progress.onConnect(async () => {
		throw Error('offline');
	});
	await vi.advanceTimersByTimeAsync(211000);
	expect(get(progress)).toBeNull();
	progress.onConnect(async () => ({ installBusy: true, progress: { ...f, sequence: 2 } }));
	await vi.advanceTimersByTimeAsync(1);
	expect(get(progress)?.sequence).toBe(2);
	expect(progress.ingest({ ...f, sequence: 3 })).toBe(true);
	progress.clear();
	vi.useRealTimers();
});
it('late GET on connect overtakes first SSE', () => {
	const f = { operationId: 'B', sequence: 1, phase: 'download', downloaded: 1, total: 8 } as const;
	const late = u.begin();
	u.ingest(f);
	expect(late({ progress: { ...f, operationId: 'A', sequence: 5 } })).toBe(false);
	expect(u.set({ ...f, sequence: 2 })).toBe(true);
	expect(get(u)?.operationId).toBe('B');
	u.set(null);
});

it('ignores reordered snapshots, delayed terminal events and replies after disconnect', async () => {
	const frame = { operationId: 'latest', sequence: 2, phase: 'download', downloaded: 2, total: 8 } as const;
	const old = u.begin();
	const fresh = u.begin();
	expect(fresh({ progress: frame })).toBe(true);
	expect(old({})).toBe(false);
	expect(u.begin()({ progress: { ...frame, sequence: 1 } })).toBe(false);
	expect(get(u)).toEqual(frame);
	const before = u.begin();
	u.connect('one', async () => ({ progress: frame }));
	await Promise.resolve();
	expect(before({})).toBe(false);
	u.ingest({ ...frame, operationId: 'late', phase: 'error' });
	await Promise.resolve();
	expect(get(u)).toEqual(frame);
	const next = { ...frame, operationId: 'other', sequence: 1 };
	u.connect('two', async () => ({ progress: next }));
	await Promise.resolve();
	expect(get(u)).toEqual(next);
	const final = u.begin();
	u.disconnect();
	expect(final({ progress: frame })).toBe(false);
	expect(get(u)).toBeNull();
	u.set(null);
});
it('restores a hidden sing-box frame at the same sequence but never after idle', async () => {
	vi.useFakeTimers();
	try {
		const f = {
			operationId: 'offline-same',
			sequence: 1,
			op: 'install',
			phase: 'download',
			downloaded: 2,
			total: 3,
		} as const;
		progress.ingest(f);
		progress.onConnect(async () => undefined);
		await vi.advanceTimersByTimeAsync(211000);
		expect(get(progress)).toBeNull();
		progress.onConnect(async () => ({ installBusy: true, progress: f }));
		await vi.advanceTimersByTimeAsync(1);
		expect(get(progress)).toEqual(f);
		progress.onConnect(async () => false);
		await vi.advanceTimersByTimeAsync(1);
		expect(progress.ingest({ ...f, sequence: 2 })).toBe(false);
		expect(get(progress)).toBeNull();
	} finally {
		progress.clear();
		vi.useRealTimers();
	}
});

it('validates a different operation and keeps its newest counter', async () => {
	const b = {
		operationId: 'confirmed',
		sequence: 1,
		op: 'install',
		phase: 'download',
		downloaded: 1,
		total: 8,
	} as const;
	let snapshot: Omit<typeof b, 'operationId'> & { operationId: string } = b;
	const c = { ...b, operationId: 'candidate' };
	progress.onConnect(async () => ({ installBusy: true, progress: snapshot }));
	await Promise.resolve();
	progress.ingest({ ...b, operationId: 'old-end', phase: 'done' });
	await Promise.resolve();
	expect(get(progress)).toEqual(b);
	snapshot = c;
	progress.ingest({ ...c, sequence: 2, downloaded: 4 });
	await vi.waitFor(() => expect(get(progress)?.downloaded).toBe(4));
	progress.clear();
});
it('keeps a detached update busy until the server confirms idle', async () => {
	u.set(null);
	u.connect('e11', async () => ({ upgrading: true }));
	await Promise.resolve();
	expect(get(u.busy)).toBe(true);
	expect(get(u)).toBeNull();
	u.begin()({ upgrading: false });
	expect(get(u.busy)).toBe(false);
	u.disconnect();
	u.set(null);
});

it('requires a fresh snapshot after a detached upgrade receives an old error', async () => {
	let upgrading = true;
	u.connect('detached', async () => ({ upgrading }));
	await Promise.resolve();
	for (const conflict of [false, true]) {
		if (conflict) u.conflict();
		u.ingest({ operationId: 'stale', phase: 'error', sequence: 4, downloaded: 0, total: 0 });
		expect(get(u.busy)).toBe(true);
		await Promise.resolve();
		expect(get(u)).toBeNull();
		expect(get(u.busy)).toBe(true);
	}
	upgrading = false;
	await u.refresh();
	expect(get(u.busy)).toBe(false);
	u.disconnect();
	u.set(null);
});

it('keeps the incoming snapshot when the previous terminal frame expires', async () => {
	vi.useFakeTimers();
	try {
		const next = { operationId: 'slow-next', op: 'install', phase: 'download', sequence: 1, total: 8, downloaded: 1 } as const;
		let first = true;
		progress.onConnect(async () => {
			if (first) {
				first = false;
				return false;
			}
			await new Promise(resolve => setTimeout(resolve, 2500));
			return { installBusy: true, progress: next };
		}, 'slow');
		await vi.advanceTimersByTimeAsync(1);
		progress.ingest({ ...next, operationId: 'previous' });
		progress.ingest({ ...next, operationId: 'previous', phase: 'done', sequence: 2 });
		progress.ingest(next);
		await vi.advanceTimersByTimeAsync(3000);
		expect(get(progress)).toEqual(next);
		await vi.advanceTimersByTimeAsync(180000);
		expect(get(progress)).toEqual(next);
	} finally {
		progress.clear();
		vi.useRealTimers();
	}
});
