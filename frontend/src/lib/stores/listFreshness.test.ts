import { describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { ApiNetworkError } from '$lib/api/clientCore';
import { createListFreshness } from './listFreshness';

/** Список, ответы которого отдаются вручную: порядок чтений под управлением теста. */
function manual() {
	const pending: { ok: (rows: string[]) => void; fail: (e: unknown) => void }[] = [];
	let shown: string[] = [];
	const list = createListFreshness(
		() =>
			new Promise<() => void>((resolve, reject) =>
				pending.push({ ok: (rows) => resolve(() => (shown = rows)), fail: reject }),
			),
	);
	return { list, pending, shown: () => shown };
}

describe('createListFreshness', () => {
	it('правка по номеру: пока идёт она или перечитывание, вторая не уходит', async () => {
		const { list, pending } = manual();
		const first = vi.fn(async () => {});
		const second = vi.fn(async () => {});
		const done = list.editRows(first);
		await expect(list.editRows(second)).rejects.toThrow('ещё обновляется');
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		await expect(list.editRows(second)).rejects.toThrow('ещё обновляется');
		pending[0].ok([]);
		await done;
		const third = list.editRows(second);
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		pending[1].ok([]);
		await third;
		expect(second).toHaveBeenCalledOnce();
	});

	it('перечитать не вышло — правки закрыты до удачного чтения, а не до начала повтора', async () => {
		const { list, pending } = manual();
		const reason = new Error('занято');
		const change = vi.fn(async () => {});
		const done = list.editRows(change);
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		pending[0].fail(reason);
		await done;
		expect(get(list.error)).toBe(reason);
		await expect(list.editRows(change)).rejects.toThrow('устарел');

		const retry = list.loadAll();
		expect(get(list.error)).toBe(reason);
		pending[1].ok(['a']);
		await retry;
		expect(get(list.error)).toBeNull();
		expect(change).toHaveBeenCalledOnce();
	});

	it('ответ прежнего чтения не снимает отказ нового и не возвращает старые строки', async () => {
		const { list, pending, shown } = manual();
		const before = list.loadAll();
		const after = list.loadAll();
		pending[1].fail(new Error('занято'));
		pending[0].ok(['старое']);
		await Promise.all([before, after]);
		expect(shown()).toEqual([]);
		expect(get(list.error)).toEqual(new Error('занято'));
		expect(get(list.loading)).toBe(false);
	});

	it('на правку не ответили — она могла пройти, список перечитывается; отказ сервера этого не требует', async () => {
		const { list, pending } = manual();
		await expect(list.editRows(() => Promise.reject(new Error('Конфиг занят')))).rejects.toThrow('Конфиг занят');
		expect(pending).toHaveLength(0);
		await expect(list.editRows(() => Promise.reject(new ApiNetworkError()))).rejects.toThrow(ApiNetworkError);
		expect(pending).toHaveLength(1);
	});
});
