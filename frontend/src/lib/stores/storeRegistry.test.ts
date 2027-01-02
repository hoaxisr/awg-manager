import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MODULE_RESOURCE_KEYS } from '$lib/modules/resources';
import {
	CORE_RESOURCE_KEYS,
	LISTENER_COALESCE_MS,
	invalidateAll,
	invalidateResource,
	onResourceInvalidated,
} from './storeRegistry';

describe('onResourceInvalidated', () => {
	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	it('склеивает пачку подсказок в одно перечитывание со всеми причинами', () => {
		const fn = vi.fn();
		const unsub = onResourceInvalidated('tunnels', fn);
		invalidateResource('tunnels', 'a');
		invalidateResource('tunnels', 'b');
		invalidateResource('tunnels', 'c');
		expect(fn).not.toHaveBeenCalled();
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn).toHaveBeenCalledTimes(1);
		expect(fn).toHaveBeenCalledWith(new Set(['a', 'b', 'c']));

		invalidateResource('tunnels', 'd');
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn).toHaveBeenCalledTimes(2);
		expect(fn).toHaveBeenLastCalledWith(new Set(['d']));
		unsub();
	});

	// Мутация: причина затирает подсказку без причины (или наоборот — та теряется) → красный.
	it.each([[['a', undefined]], [[undefined, 'a']]])('подсказка без причины в пачке %j — измениться могло всё', (batch) => {
		const fn = vi.fn();
		const unsub = onResourceInvalidated('tunnels', fn);
		for (const reason of batch) invalidateResource('tunnels', reason);
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn.mock.calls).toEqual([[null]]);
		unsub();
	});

	it('не зовёт отписавшегося и чужой ключ', () => {
		const fn = vi.fn();
		const unsub = onResourceInvalidated('modules', fn);
		invalidateResource('tunnels', 'x');
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn).not.toHaveBeenCalled();
		unsub();
		invalidateResource('modules', 'y');
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn).not.toHaveBeenCalled();
	});

	it('invalidateAll доходит до подписчиков-функций', () => {
		const fn = vi.fn();
		const unsub = onResourceInvalidated('modules', fn);
		invalidateAll();
		vi.advanceTimersByTime(LISTENER_COALESCE_MS);
		expect(fn).toHaveBeenCalledTimes(1);
		unsub();
	});
});

describe('invalidateResource', () => {
	const warn = vi.spyOn(console, 'warn');
	beforeEach(() => warn.mockReset().mockImplementation(() => {}));
	afterAll(() => warn.mockRestore());

	it('registry_warns_on_unknown_key', () => {
		invalidateResource('tunels');
		expect(warn).toHaveBeenCalledTimes(1);
		expect(warn.mock.calls[0][0]).toContain('tunels');

		for (const key of [...CORE_RESOURCE_KEYS, ...MODULE_RESOURCE_KEYS]) invalidateResource(key);
		expect(warn).toHaveBeenCalledTimes(1);
	});

	// Компонент мог выйти позже панели.
	it('registry_silent_on_unknown_component_key', () => {
		for (const key of ['x-telegram.state', 'brandnew.state']) invalidateResource(key);
		expect(warn).not.toHaveBeenCalled();
	});
});
