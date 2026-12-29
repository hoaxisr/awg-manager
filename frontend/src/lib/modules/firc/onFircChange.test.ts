// Что перечитывается по событию модуля.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateAll, invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { onFircChange } from './onFircChange';

const load = vi.fn();
const tunnels = vi.fn();
const both = vi.fn();
let stop: () => void;

/** Пачка событий `firc.data` и что по ней позвано: всё, туннели, группы с настройками. */
function calls(...reasons: (string | undefined)[]) {
	for (const reason of reasons) invalidateResource('firc.data', reason);
	return settled();
}
function settled() {
	vi.advanceTimersByTime(LISTENER_COALESCE_MS);
	const seen = [load, tunnels, both].map((fn) => fn.mock.calls.length);
	vi.clearAllMocks();
	return seen;
}

beforeEach(() => {
	vi.useFakeTimers();
	stop = onFircChange(load, { tunnels, groups: both, settings: both });
});
afterEach(() => {
	stop();
	vi.useRealTimers();
});

describe('onFircChange', () => {
	// Мутации: читать всё; по незаявленной части читать всё; звать общее чтение дважды.
	it('reads the named parts only', () => {
		expect(calls('tunnels')).toEqual([0, 1, 0]);
		expect(calls('journal')).toEqual([0, 0, 0]);
		expect(calls('tunnels', 'groups', 'settings', 'journal')).toEqual([0, 1, 1]);
	});

	// Мутации: незнакомую причину пропустить; событие без причины, `firc.status` или обрыв потока не считать.
	it('reads everything when no part is named', () => {
		expect(calls('all')).toEqual([1, 0, 0]);
		expect(calls('tunnels', 'v1')).toEqual([1, 0, 0]);
		expect(calls('tunnels', undefined)).toEqual([1, 0, 0]);
		invalidateResource('firc.status', 'enable');
		expect(settled()).toEqual([1, 0, 0]);
		invalidateAll();
		// Обе подписки: `firc.status` и `firc.data`.
		expect(settled()).toEqual([2, 0, 0]);
	});
});
