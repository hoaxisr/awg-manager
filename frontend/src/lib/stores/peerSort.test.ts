// Сортировка клиентов серверов хранится в localStorage. Ключа 'online' больше
// нет (заголовка для него нет): сохранённое прежде значение не должно молча
// сортировать таблицу — оно сбрасывается на порядок по умолчанию.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

vi.mock('$app/environment', () => ({ browser: true }));

const KEY = 'awg-manager-peer-sort';

async function load(saved: unknown) {
	localStorage.setItem(KEY, JSON.stringify(saved));
	vi.resetModules();
	const { peerSort } = await import('./peerSort');
	return get(peerSort);
}

afterEach(() => localStorage.clear());

describe('peerSort: сохранённое значение', () => {
	it("устаревший 'online' — порядок по умолчанию", async () => {
		expect(await load({ sortBy: 'online', sortAsc: false })).toEqual({ sortBy: null, sortAsc: true });
	});

	it('действующий ключ сохраняется', async () => {
		expect(await load({ sortBy: 'ip', sortAsc: false })).toEqual({ sortBy: 'ip', sortAsc: false });
	});
});
