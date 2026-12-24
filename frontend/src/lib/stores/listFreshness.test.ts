import { describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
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
	// Мутации: не ждать предыдущую правку; не ждать чтение.
	it('вторая правка подряд ждёт первую и её перечитывание, потом уходит', async () => {
		const { list, pending } = manual();
		const second = vi.fn(async () => {});
		const done = list.editRows(async () => {});
		const next = list.editRows(second);
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		expect(second).not.toHaveBeenCalled();
		pending[0].ok([]);
		await done;
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		expect(second).toHaveBeenCalledOnce();
		pending[1].ok([]);
		await next;
	});

	it('список перечитывается по подсказке сервера — правка ждёт последнее чтение и уходит', async () => {
		const { list, pending } = manual();
		const change = vi.fn(async () => {});
		void list.loadAll();
		const done = list.editRows(change);
		void list.loadAll();
		pending[0].ok(['старое']);
		await new Promise((r) => setTimeout(r));
		expect(change).not.toHaveBeenCalled();
		pending[1].ok(['a']);
		await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
		pending[2].ok(['a']);
		await done;
	});

	// Мутации: выкладывать ответ под ждущей правкой; не выкладывать и первое чтение.
	it('ответ, пришедший под ждущей правкой, на экран не попадает; после правки — попадает', async () => {
		const { list, pending, shown } = manual();
		const first = list.loadAll();
		const early = list.editRows(async () => {});
		pending[0].ok(['a', 'b']);
		await first;
		expect(shown()).toEqual(['a', 'b']);
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		pending[1].ok(['a', 'b']);
		await early;

		void list.loadAll();
		const change = vi.fn(async () => {});
		const done = list.editRows(change);
		pending[2].ok(['до правки']);
		await vi.waitFor(() => expect(change).toHaveBeenCalledOnce());
		expect(shown()).toEqual(['a', 'b']);
		pending[3].ok(['b', 'a']);
		await done;
		expect(shown()).toEqual(['b', 'a']);
	});

	// Мутация: после отказа считать правку всё ещё ждущей.
	it('правке отказано — перечитанный список на экране', async () => {
		const { list, pending, shown } = manual();
		const first = list.loadAll();
		pending[0].ok(['a']);
		await first;
		await expect(list.editRows(() => Promise.reject(new Error('Конфиг занят')))).rejects.toThrow('Конфиг занят');
		pending[1].ok(['b']);
		await vi.waitFor(() => expect(shown()).toEqual(['b']));
	});

	// Мутация: отказ предыдущей правки передавать следующей.
	it('первой правке отказано — вторая уходит после перечитывания', async () => {
		const { list, pending } = manual();
		const second = vi.fn(async () => {});
		const first = list.editRows(() => Promise.reject(new Error('Конфиг занят')));
		const next = list.editRows(second);
		await expect(first).rejects.toThrow('Конфиг занят');
		expect(second).not.toHaveBeenCalled();
		pending[0].ok([]);
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		pending[1].ok([]);
		await next;
		expect(second).toHaveBeenCalledOnce();
	});

	it('перечитать не вышло — правка не уходит, а запускает чтение; после удачного уходит', async () => {
		const { list, pending } = manual();
		const reason = new Error('занято');
		const change = vi.fn(async () => {});
		const done = list.editRows(change);
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		pending[0].fail(reason);
		await done;
		expect(get(list.error)).toBe(reason);

		await expect(list.editRows(change)).rejects.toThrow('устарел');
		expect(pending).toHaveLength(2);
		expect(get(list.error)).toBe(reason);
		expect(change).toHaveBeenCalledOnce();

		pending[1].ok(['a']);
		await vi.waitFor(() => expect(get(list.error)).toBeNull());
		const again = list.editRows(change);
		await vi.waitFor(() => expect(pending).toHaveLength(3));
		pending[2].ok(['a']);
		await again;
		expect(change).toHaveBeenCalledTimes(2);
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

	it('правке отказано — часть её могла пройти, список перечитывается', async () => {
		const { list, pending } = manual();
		await expect(list.editRows(() => Promise.reject(new Error('Конфиг занят')))).rejects.toThrow('Конфиг занят');
		expect(pending).toHaveLength(1);
	});

	it('чтение после отказа правки о своём сбое не сообщает, обычное — сообщает', async () => {
		const { list, pending } = manual();
		const error = vi.spyOn(notifications, 'error');
		const first = list.loadAll();
		pending[0].ok([]);
		await first;

		await expect(list.editRows(() => Promise.reject(new Error('нет связи')))).rejects.toThrow('нет связи');
		pending[1].fail(new Error('нет связи'));
		await vi.waitFor(() => expect(get(list.error)).toEqual(new Error('нет связи')));
		await expect(list.editRows(async () => {})).rejects.toThrow('устарел');
		pending[2].fail(new Error('нет связи'));
		await vi.waitFor(() => expect(get(list.loading)).toBe(false));
		expect(error).not.toHaveBeenCalled();

		const again = list.loadAll();
		pending[3].fail(new Error('нет связи'));
		await again;
		expect(error).toHaveBeenCalledOnce();
	});
});
