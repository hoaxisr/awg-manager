// Порядок узлов обоих движков: что именно уходит в запись при каждом способе переставить.
import { describe, expect, it, vi } from 'vitest';
import { nodeOrderOf } from './nodeOrder';

const KEYS = ['a', 'b', 'c', 'd', 'e'];

function order(pinned: string[] = [], busy = false) {
	const save = vi.fn(async () => {});
	return { save, ...nodeOrderOf(KEYS, pinned, busy, save) };
}

describe('порядок узлов', () => {
	// Мутации: закрепить один брошенный узел; терять закреплённых ниже места.
	it('a drop pins everything down to the place and keeps the pinned below', async () => {
		const o = order(['e', 'd']);
		await o.onmove('c', 'a', 'before');
		expect(o.save).toHaveBeenLastCalledWith(['c', 'e', 'd']);
		await o.onmove('a', 'b', 'after');
		expect(o.save).toHaveBeenLastCalledWith(['b', 'a', 'e', 'd']);
	});

	// Мутация: писать и тогда, когда ничего не сдвинулось.
	it('a drop where the row already is writes nothing', () => {
		const o = order();
		expect(o.onmove('a', 'b', 'before')).toBeNull();
		expect(o.save).not.toHaveBeenCalled();
	});

	// Мутации: «первым» оставляет повтор или закрепляет всё выше; «на место» убирает чужой; сброс шлёт не пустое.
	it('puts first, returns and resets', () => {
		const o = order(['b', 'd'], true);
		o.onfirst('d');
		expect(o.save).toHaveBeenLastCalledWith(['d', 'b']);
		o.onreturn('b');
		expect(o.save).toHaveBeenLastCalledWith(['d']);
		o.onreset();
		expect(o.save).toHaveBeenLastCalledWith([]);
		expect([...o.pinned]).toEqual(['b', 'd']);
		expect(o.busy).toBe(true);
	});
});
