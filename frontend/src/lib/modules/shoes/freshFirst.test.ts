import { describe, expect, it, vi } from 'vitest';
import { deferred } from '$lib/test-utils/deferred';
import { freshFirst } from './freshFirst';

describe('freshFirst', () => {
	// Мутации: событие не ждёт свежего; второй человек читает заново; после конца чтения остаются занятыми.
	it('holds the reads of events while a fresh one is on its way', async () => {
		const answer = deferred<void>();
		const read = vi.fn(async (fresh: boolean) => {
			if (fresh) await answer.promise;
		});
		const load = freshFirst(read);
		void load(true);
		void load(true);
		const after = load();
		expect(read.mock.calls).toEqual([[true]]);
		answer.resolve();
		await after;
		expect(read.mock.calls).toEqual([[true], [false]]);
		await load();
		expect(read.mock.calls).toEqual([[true], [false], [false]]);
		await load(true);
		expect(read.mock.calls.at(-1)).toEqual([true]);
		expect(read).toHaveBeenCalledTimes(4);
	});
});
