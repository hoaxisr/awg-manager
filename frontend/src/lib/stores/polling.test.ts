import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { get } from 'svelte/store';
import { createPollingStore } from './polling';

describe('createPollingStore', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('fetches once on first subscribe, reuses cache within staleTime', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 1000, pollInterval: 10_000 });

        const unsub1 = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);
        unsub1();

        const unsub2 = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1); // cached
        unsub2();
    });

    it('re-fetches after staleTime on new subscribe', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 100, pollInterval: 10_000 });

        const u1 = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        u1();

        vi.advanceTimersByTime(150);

        const u2 = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(2);
        u2();
    });

    it('polls at pollInterval while subscribed', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 0, pollInterval: 1000 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);

        await vi.advanceTimersByTimeAsync(1000);
        expect(fetcher).toHaveBeenCalledTimes(2);

        await vi.advanceTimersByTimeAsync(1000);
        expect(fetcher).toHaveBeenCalledTimes(3);

        u();
    });

    // pollInterval: 0 — стор без фонового таймера: обновляется только по
    // invalidate() (SSE) и по подписке. Так живут сторы, чей ресурс бэкенд
    // публикует сам.
    it('pollInterval 0 disables the background timer', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 0, pollInterval: 0 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);

        await vi.advanceTimersByTimeAsync(60_000);
        expect(fetcher).toHaveBeenCalledTimes(1);

        s.invalidate();
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(2);

        u();
    });

    it('stops polling when last subscriber unsubscribes', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 0, pollInterval: 1000 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        u();

        await vi.advanceTimersByTimeAsync(5000);
        expect(fetcher).toHaveBeenCalledTimes(1);
    });

    it('invalidate() triggers immediate refetch when subscribed', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 10_000, pollInterval: 10_000 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);

        s.invalidate();
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(2);

        u();
    });

    // F663: событие во время идущего запроса — ещё один запрос после него:
    // идущий стартовал до записи и несёт прежнее состояние. Несколько
    // событий за полёт дают ровно один повтор.
    it('invalidate() during an in-flight fetch refetches once after it', async () => {
        let resolveFirst!: (v: { v: number }) => void;
        const fetcher = vi
            .fn()
            .mockImplementationOnce(() => new Promise((r) => (resolveFirst = r)))
            .mockResolvedValue({ v: 2 });
        const s = createPollingStore<{ v: number }>(fetcher, { staleTime: 10_000, pollInterval: 0 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);

        s.invalidate();
        s.invalidate();
        expect(fetcher).toHaveBeenCalledTimes(1);

        resolveFirst({ v: 1 });
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(2);
        expect(s.peek().data).toEqual({ v: 2 });

        u();
    });

    // Вызывающий показывает состояние ПОСЛЕ своей операции: запрос, начатый до
    // неё, для этого не годится.
    it('refetch() during an in-flight fetch resolves with the one started after it', async () => {
        const answers: Array<(v: { v: number }) => void> = [];
        const fetcher = vi.fn(() => new Promise<{ v: number }>((r) => answers.push(r)));
        const s = createPollingStore<{ v: number }>(fetcher, { staleTime: 10_000, pollInterval: 0 });
        const u = s.subscribe(() => {});

        const seen: unknown[] = [];
        const one = s.refetch().then(() => seen.push(s.peek().data));
        const two = s.refetch().then(() => seen.push(s.peek().data));
        answers[0]({ v: 1 });
        await vi.advanceTimersByTimeAsync(0);
        expect(seen).toEqual([]);

        answers[1]({ v: 2 });
        await Promise.all([one, two]);
        expect(seen).toEqual([{ v: 2 }, { v: 2 }]);
        // Двоим хватает одного повторного запроса.
        expect(fetcher).toHaveBeenCalledTimes(2);

        u();
    });

    it('refetch() without an in-flight fetch makes one request', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore(fetcher, { staleTime: 10_000, pollInterval: 0 });
        await s.refetch();
        await vi.advanceTimersByTimeAsync(0);
        expect(fetcher).toHaveBeenCalledTimes(1);
    });

    it('invalidate() after the last unsubscribe during a fetch still refetches', async () => {
        let resolveFirst!: (v: { v: number }) => void;
        const fetcher = vi
            .fn()
            .mockImplementationOnce(() => new Promise((r) => (resolveFirst = r)))
            .mockResolvedValue({ v: 2 });
        const s = createPollingStore<{ v: number }>(fetcher, { staleTime: 10_000, pollInterval: 0 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        u();
        s.invalidate();
        resolveFirst({ v: 1 });
        await vi.advanceTimersByTimeAsync(0);

        expect(fetcher).toHaveBeenCalledTimes(2);
        expect(s.peek().data).toEqual({ v: 2 });
    });

    it('applyMutationResponse updates value without fetch', async () => {
        const fetcher = vi.fn().mockResolvedValue({ v: 1 });
        const s = createPollingStore<{ v: number }>(fetcher, { staleTime: 10_000, pollInterval: 10_000 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);

        s.applyMutationResponse({ v: 42 });
        expect(get(s).data).toEqual({ v: 42 });
        expect(fetcher).toHaveBeenCalledTimes(1);
        u();
    });

    it('error counter increments on failed fetch, enters stale-errored after threshold', async () => {
        const fetcher = vi.fn().mockRejectedValue(new Error('boom'));
        const s = createPollingStore(fetcher, { staleTime: 0, pollInterval: 1000 });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        expect(get(s).status).toBe('error'); // first fail is still errored (no prev data)

        await vi.advanceTimersByTimeAsync(1000);
        await vi.advanceTimersByTimeAsync(1000);

        expect(get(s).consecutiveFailures).toBeGreaterThanOrEqual(3);
        u();
    });

    it('preserves cached data as stale under threshold, flips to error at threshold', async () => {
        let callCount = 0;
        const fetcher = vi.fn().mockImplementation(() => {
            callCount++;
            if (callCount === 1) return Promise.resolve({ v: 'cached' });
            return Promise.reject(new Error('boom'));
        });
        const s = createPollingStore<{ v: string }>(fetcher, {
            staleTime: 0,
            pollInterval: 1000,
            errorThreshold: 3,
        });

        const u = s.subscribe(() => {});
        await vi.advanceTimersByTimeAsync(0);
        // Seeded successful fetch — data present, status fresh.
        expect(get(s).data).toEqual({ v: 'cached' });
        expect(get(s).status).toBe('fresh');
        expect(get(s).consecutiveFailures).toBe(0);

        // Fail 1: below threshold — status stale, data retained, no badge.
        await vi.advanceTimersByTimeAsync(1000);
        expect(get(s).status).toBe('stale');
        expect(get(s).data).toEqual({ v: 'cached' });
        expect(get(s).consecutiveFailures).toBe(1);

        // Fail 2: still below threshold — status stale.
        await vi.advanceTimersByTimeAsync(1000);
        expect(get(s).status).toBe('stale');
        expect(get(s).consecutiveFailures).toBe(2);

        // Fail 3: at threshold — status flips to error (Tier 2 badge visible).
        await vi.advanceTimersByTimeAsync(1000);
        expect(get(s).status).toBe('error');
        expect(get(s).consecutiveFailures).toBe(3);
        // Data still preserved.
        expect(get(s).data).toEqual({ v: 'cached' });

        u();
    });
});
